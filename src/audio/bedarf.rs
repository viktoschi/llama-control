//! Wie viel Grafikspeicher audio.cpp fuer ein Modell braucht. Beim ersten Mal ist das geschaetzt. Waehrend es rechnet, sieht
//! Llama Control nach, wie viel es wirklich ist, und rechnet beim naechsten Mal damit.

use super::dienst::{self, fragen};
use super::{installation, modelle};
use crate::grafikkarte::Speicheranzeige;
use crate::speicher::MIB;
use crate::threads::sperren;
use crate::{felder, konfig, platz, system};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, UNIX_EPOCH};

/// So viel bleibt neben dem gemessenen Bedarf frei (MiB), damit Fenster noch Platz haben
const LUFT: f64 = 256.0;

/// Modell, dessen Bedarf gerade gemessen wird; leer, solange audio.cpp wechselt
static GELADEN: Mutex<String> = Mutex::new(String::new());

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Messwerte {
    /// Zeitstempel von audio.cpp: Eine andere Fassung braucht vielleicht anders viel, dann faengt es von vorn an
    programm: u64,
    /// je Modell und Betriebsart das meiste, was der Prozess beim Rechnen belegt hat (MiB)
    belegt: BTreeMap<String, f64>,
}

impl Messwerte {
    fn laden() -> Messwerte {
        let zeit = installation::server_finden().and_then(|p| p.metadata().ok()?.modified().ok());
        let programm = zeit.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
        let alte = konfig::json_laden::<Messwerte>(&datei()).filter(|m| m.programm == programm);
        alte.unwrap_or(Messwerte { programm, ..Default::default() })
    }

    /// true, wenn es mehr ist als bisher
    fn merken(&mut self, modell: &str, mib: f64) -> bool {
        let bisher = self.belegt.entry(modell.into()).or_default();
        let mehr = mib.ceil() > *bisher;
        *bisher = bisher.max(mib.ceil());
        mehr
    }
}

fn datei() -> PathBuf {
    konfig::daten_pfad("messwerte_ton.json")
}

/// Im Fluss braucht ein Modell anders viel als am Stueck
fn schluessel(id: &str, betriebsart: &str) -> String {
    format!("{id} {betriebsart}")
}

/// Ab jetzt zaehlt, was dieses Modell braucht
pub(super) fn geladen(id: &str, betriebsart: &str) {
    *sperren(&GELADEN) = schluessel(id, betriebsart);
}

/// Sieht zu, solange audio.cpp laeuft. Hinterher nachzusehen reicht nicht: Chatterbox braucht beim Rechnen kurz
/// anderthalbmal so viel wie danach.
pub(super) fn zusehen(pid: u32) {
    let anzeige = Speicheranzeige::fuer(pid);
    let (mut modell, mut werte) = (String::new(), Messwerte::default());
    while dienst::pid() == Some(pid) {
        if !platz::ton_erwarten(Duration::from_secs(1)) {
            continue;
        }
        // erst messen, dann fragen, wem es gehoert: Beginnt dazwischen ein Wechsel, ist der Name schon leer
        let belegt = anzeige.mib();
        let jetzt = sperren(&GELADEN).clone();
        if jetzt != modell {
            (modell, werte) = (jetzt, Messwerte::laden());
        }
        if !modell.is_empty() && werte.merken(&modell, belegt) {
            let _ = konfig::json_speichern(&datei(), &werte);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Grafikspeicher (MiB), der noch frei sein muss, bevor das Modell rechnen kann; 0, wenn es schon geladen ist. `wert` ist die
/// Anfrage; beim Laden stehen Pfad und Betriebsart darin.
pub(super) fn fehlt(name: &str, wert: &Value) -> f64 {
    let liste = dienst::port().and_then(|port| fragen(port, "/v1/models").ok()).unwrap_or_default();
    let eintrag = felder::liste(&liste, "data").iter().find(|m| felder::text(m, "id") == name).unwrap_or(wert);
    let betriebsart = betriebsart(wert).or(betriebsart(eintrag)).unwrap_or("offline");
    if felder::ja(eintrag, "loaded") && felder::text(eintrag, "mode") == betriebsart {
        return 0.0;
    }
    sperren(&GELADEN).clear();
    let gemessen = Messwerte::laden().belegt.get(&schluessel(name, betriebsart)).copied();
    let gewichte = || {
        let paket = modelle::alle().iter().find(|m| m.id == name).map(|m| m.groesse);
        paket.unwrap_or_else(|| groesse(Path::new(felder::text(eintrag, "path")))) as f64 / MIB
    };
    // es behaelt nur ein Modell: Was es fuer ein anderes belegt, wird vorher frei
    let belegt = dienst::pid().map_or(0.0, |pid| Speicheranzeige::fuer(pid).mib());
    (gesamt(gemessen, gewichte) - belegt).max(0.0)
}

fn betriebsart(v: &Value) -> Option<&str> {
    Some(felder::text(v, "mode")).filter(|art| ["offline", "streaming"].contains(art))
}

/// Was audio.cpp mit diesem Modell insgesamt braucht. Geschaetzt sind es die Gewichte, ein Viertel dazu und 1,5 GB zum Rechnen.
fn gesamt(gemessen: Option<f64>, gewichte: impl FnOnce() -> f64) -> f64 {
    match gemessen {
        Some(mib) => mib + LUFT,
        None => match gewichte() {
            0.0 => 4_000.0,
            mib => mib * 1.25 + 1_500.0,
        },
    }
}

/// Bytes einer Datei oder aller Dateien eines Ordners
fn groesse(pfad: &Path) -> u64 {
    let bytes = |p: &Path| p.metadata().map_or(0, |m| m.len());
    if pfad.is_dir() { system::dateien_unter(pfad).iter().map(|p| bytes(p)).sum() } else { bytes(pfad) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn gemessenes_gilt_vor_geschaetztem() {
        assert_eq!((gesamt(None, || 1000.0), gesamt(None, || 0.0)), (2750.0, 4000.0));
        assert_eq!(gesamt(Some(1412.0), || unreachable!()), 1412.0 + LUFT);
        let mut werte = Messwerte::default();
        let gemerkt = [900.2, 3998.0, 2326.0].map(|mib| werte.merken("chatterbox offline", mib));
        assert_eq!((gemerkt, werte.belegt["chatterbox offline"]), ([true, true, false], 3998.0), "der hoechste Wert bleibt");
        assert!(werte.merken("chatterbox streaming", 1.0));
    }

    #[test]
    fn beim_laden_steht_der_pfad_in_der_anfrage() {
        let datei = std::env::temp_dir().join(format!("llama_control_ton_{}", std::process::id()));
        std::fs::write(&datei, vec![0u8; 1_048_576]).unwrap();
        assert_eq!(fehlt("neu", &json!({"id": "neu", "path": datei.to_string_lossy()})), 1501.25);
        std::fs::remove_file(&datei).unwrap();
        assert_eq!(fehlt("gibtsnicht", &Value::Null), 4000.0);
        assert_eq!((betriebsart(&json!({"mode": "streaming"})), betriebsart(&json!({"mode": "clone"}))), (Some("streaming"), None));
    }
}
