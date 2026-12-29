//! Das Protokoll: eine Zeile je Ereignis, mit Datum und Uhrzeit. Das Fenster zeigt die letzten, alle stehen in
//! logs\llama-control.log und ueberstehen so auch einen Neustart oder Absturz.

use crate::{konfig, prozess, threads, zeit};
use std::collections::VecDeque;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// So viele Zeilen haelt das Fenster vor
pub const ZEILEN: usize = 400;

/// Bedeutung einer Zeile
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Art {
    Info,
    Ok,
    Warn,
    Fehler,
}

impl Art {
    const ALLE: [Art; 4] = [Art::Info, Art::Ok, Art::Warn, Art::Fehler];

    /// So steht sie in der Datei
    fn name(self) -> &'static str {
        match self {
            Art::Info => "Info",
            Art::Ok => "Ok",
            Art::Warn => "Warnung",
            Art::Fehler => "Fehler",
        }
    }
}

/// „2026-12-28 20:31:05  Text“ in einem Stueck, weil der ganze Zustand oft kopiert wird
#[derive(Debug, Clone, PartialEq)]
pub struct Zeile {
    ganz: String,
    pub art: Art,
}

impl Zeile {
    pub fn neu(text: &str, art: Art) -> Zeile {
        let text = text.trim_end().replace(['\r', '\n'], " ");
        Zeile { ganz: format!("{}  {text}", zeit::jetzt()), art }
    }

    /// Datum, Uhrzeit und Text
    pub fn ganz(&self) -> &str {
        &self.ganz
    }

    /// Uhrzeit und Text
    pub fn ohne_tag(&self) -> &str {
        &self.ganz[11..]
    }

    /// JJJJ-MM-TT
    pub fn tag(&self) -> &str {
        &self.ganz[..10]
    }

    /// In der Datei steht die Bedeutung dazwischen: „2026-12-28 20:31:05  Warnung  Text“
    fn fuer_datei(&self) -> String {
        format!("{}  {:<7}  {}\n", &self.ganz[..19], self.art.name(), &self.ganz[21..])
    }

    /// None fuer alles, was nicht so aussieht, etwa die Nullen, die ein Stromausfall hinterlaesst
    fn aus_datei(zeile: &str) -> Option<Zeile> {
        let (zeit, art, text) = (zeile.get(..19)?, zeile.get(21..28)?, zeile.get(30..)?);
        let art = Art::ALLE.into_iter().find(|a| a.name() == art.trim_end())?;
        let passt = |(i, zeichen): (usize, u8)| match i {
            4 | 7 => zeichen == b'-',
            10 => zeichen == b' ',
            13 | 16 => zeichen == b':',
            _ => zeichen.is_ascii_digit(),
        };
        zeit.bytes().enumerate().all(passt).then(|| Zeile { ganz: format!("{zeit}  {text}"), art })
    }
}

// ---------------------------------------------------------------- Datei

/// Gesetzt, sobald die Steuerung laeuft. Tests und Aufrufe ohne Fenster schreiben nichts hinein.
static DATEI: OnceLock<PathBuf> = OnceLock::new();

pub fn pfad() -> PathBuf {
    konfig::log_pfad("llama-control.log")
}

/// Ab jetzt steht jede Zeile auch in der Datei; zurueck kommen die letzten von frueher
pub fn fortsetzen() -> VecDeque<Zeile> {
    let pfad = DATEI.get_or_init(pfad);
    zeilen_lesen(pfad)
}

/// Haengt die Zeile an die Datei an
pub fn schreiben(zeile: &Zeile) {
    if let Some(pfad) = DATEI.get() {
        let _ = anhaengen(pfad, zeile);
    }
}

fn zeilen_lesen(pfad: &Path) -> VecDeque<Zeile> {
    // brach die letzte Zeile mittendrin ab, soll die naechste nicht an ihr kleben
    if std::fs::read(pfad).is_ok_and(|inhalt| inhalt.last().is_some_and(|z| *z != b'\n')) {
        let _ = File::options().append(true).open(pfad).and_then(|mut d| d.write_all(b"\n"));
    }
    let zeilen = prozess::letzte_zeilen(pfad, ZEILEN, |z| Zeile::aus_datei(z).is_some());
    zeilen.iter().filter_map(|z| Zeile::aus_datei(z)).collect()
}

/// Die Zeile steht danach wirklich auf der Platte, auch wenn der PC im naechsten Moment abstuerzt.
/// Eine grosse Datei wird vorher zu llama-control.1.log; aelteres faellt weg.
fn anhaengen(pfad: &Path, zeile: &Zeile) -> std::io::Result<()> {
    const HOECHSTENS: u64 = 1024 * 1024;
    static SCHREIBEN: Mutex<()> = Mutex::new(());
    let _sperre = threads::sperren(&SCHREIBEN);
    if std::fs::metadata(pfad).is_ok_and(|m| m.len() > HOECHSTENS) {
        let _ = std::fs::rename(pfad, pfad.with_extension("1.log"));
    }
    if let Some(ordner) = pfad.parent() {
        std::fs::create_dir_all(ordner)?;
    }
    let mut datei = File::options().create(true).append(true).open(pfad)?;
    datei.write_all(zeile.fuer_datei().as_bytes())?;
    datei.sync_data()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protokoll_uebersteht_einen_neustart() {
        let ordner = std::env::temp_dir().join(format!("llama_control_protokoll_{}", std::process::id()));
        let pfad = ordner.join("p.log");
        let alle = [
            Zeile::neu("Starte Qwen (Profil „Ä“)", Art::Ok),
            Zeile::neu("  zwei\r\nZeilen\n", Art::Fehler),
            Zeile::neu("", Art::Info),
            Zeile::neu("Port belegt", Art::Warn),
        ];
        alle.iter().for_each(|z| anhaengen(&pfad, z).unwrap());
        assert_eq!(zeilen_lesen(&pfad), alle);
        assert!(alle[1].ohne_tag().ends_with("    zwei  Zeilen"), "{:?}", alle[1]);
        assert_eq!(alle[0].tag(), zeit::heute());

        // der PC ging mitten im Schreiben aus: Nullen am Ende, danach geht es ganz normal weiter
        File::options().append(true).open(&pfad).unwrap().write_all(&[0; 40]).unwrap();
        assert_eq!(zeilen_lesen(&pfad).len(), 4);
        anhaengen(&pfad, &Zeile::neu("wieder da", Art::Info)).unwrap();
        assert!(zeilen_lesen(&pfad).back().unwrap().ganz().ends_with("  wieder da"));

        // zu gross: neue Datei, die alte bleibt daneben liegen
        File::options().append(true).open(&pfad).unwrap().write_all(&vec![b'x'; 1024 * 1024]).unwrap();
        anhaengen(&pfad, &Zeile::neu("neue Datei", Art::Info)).unwrap();
        assert_eq!(zeilen_lesen(&pfad).len(), 1);
        assert!(ordner.join("p.1.log").exists());
        std::fs::remove_dir_all(&ordner).unwrap();
    }
}
