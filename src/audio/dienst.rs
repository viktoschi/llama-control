//! audio.cpp starten und beenden. Es lauscht auf einem freien Port; Browser und Programme kommen durch `tor` herein.

use super::installation::server_finden;
use super::{bedarf, modelle, umweg};
use crate::kern::{Art, Geteilt};
use crate::prozess::{Anlauf, Dienstprozess};
use crate::threads::sperren;
use crate::vorgang::{Ergebnis, Vorgang};
use crate::{felder, konfig, litellm, netz, platz, system, threads};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::time::Duration;

static PROZESS: Dienstprozess = Dienstprozess::neu();
/// Port, sobald es antwortet; 0 = noch nicht bereit
static PORT: AtomicU16 = AtomicU16::new(0);
/// der laufende Download eines Modells soll enden
static LADEN_ABBRECHEN: AtomicBool = AtomicBool::new(false);

pub fn log_pfad() -> PathBuf {
    konfig::log_pfad("audio.log")
}

pub fn pid() -> Option<u32> {
    PROZESS.pid()
}

/// Port des laufenden audio.cpp, wenn es schon antwortet
pub fn port() -> Option<u16> {
    pid()?;
    Some(PORT.load(Ordering::Relaxed)).filter(|p| *p > 0)
}

pub fn beenden() {
    PORT.store(0, Ordering::Relaxed);
    PROZESS.beenden();
}

/// Adresse fuer den Browser
pub fn adresse() -> String {
    format!("http://127.0.0.1:{}", konfig::einstellungen_laden().audio_port)
}

/// Startet audio.cpp, falls es nicht schon laeuft, und wartet, bis es antwortet; gibt seinen Port zurueck
pub fn sicherstellen(z: &Geteilt) -> Result<u16, String> {
    /// nur ein Start zur selben Zeit; weitere Anfragen warten so lange
    static START: Mutex<()> = Mutex::new(());
    let _start = sperren(&START);
    if let Some(port) = port() {
        return Ok(port);
    }
    let server = server_finden().ok_or("audio.cpp ist nicht installiert (Reiter „audio.cpp“).")?;
    let ordner = server.parent().unwrap_or(Path::new("."));
    let ziel = konfig::audio_modelle();
    std::fs::create_dir_all(&ziel).map_err(|e| format!("Der Modellordner {} fehlt: {e}", ziel.display()))?;
    let port = netz::freier_port();
    let e = konfig::einstellungen_laden();
    let rechenwerk = rechenwerk(ordner, e.audio_cpu);
    let mut befehl = system::befehl(&server);
    befehl.args(argumente(port, rechenwerk, &ziel, e.comfy_entladen_nach_min)).current_dir(ordner).envs(umweg::umgebung());
    if rechenwerk == "cpu" {
        // sonst oeffnet es die Grafikkarte trotzdem und braucht dafuer Speicher
        befehl.env("CUDA_VISIBLE_DEVICES", "-1");
    }
    PORT.store(0, Ordering::Relaxed);
    let pid = PROZESS.starten(&mut befehl, &log_pfad(), "audio.cpp-Start").map_err(|e| format!("audio.cpp startet nicht: {e}"))?;
    match PROZESS.abwarten(pid, Duration::from_secs(120), || fragen(port, "/health").is_ok()) {
        Anlauf::Bereit => {
            PORT.store(port, Ordering::Relaxed);
            z.log(format!("audio.cpp gestartet (PID {pid})"), Art::Info);
            let z = z.clone();
            threads::im_hintergrund(move || ende_melden(pid, &z));
            if rechenwerk != "cpu" {
                threads::im_hintergrund(move || bedarf::zusehen(pid));
            }
            Ok(port)
        }
        Anlauf::Beendet(ende) => Err(format!("audio.cpp hat sich beendet ({ende}), siehe {}", log_pfad().display())),
        Anlauf::Ueberholt => Err("audio.cpp wurde beim Starten angehalten.".into()),
        Anlauf::Zeitablauf => Err("audio.cpp wurde in 2 Minuten nicht bereit.".into()),
    }
}

/// Wartet, bis audio.cpp endet. Wollte Llama Control das nicht, steht es im Protokoll; die naechste Anfrage startet es wieder.
fn ende_melden(pid: u32, z: &Geteilt) {
    let Anlauf::Beendet(ende) = PROZESS.abwarten(pid, Duration::MAX, || false) else { return };
    platz::AUDIO.beendet();
    z.log(format!("audio.cpp hat sich unerwartet beendet ({ende}), siehe {}", log_pfad().display()), Art::Fehler);
    uebernehmen(z);
}

/// Womit audio.cpp rechnet: Was sein Ordner kann, sagt die Bibliothek darin
fn rechenwerk(ordner: &Path, nur_cpu: bool) -> &'static str {
    let kann = |name: &str| ordner.join(format!("ggml-{name}.dll")).exists();
    ["cuda", "vulkan"].into_iter().find(|name| !nur_cpu && kann(name)).unwrap_or("cpu")
}

/// Es behaelt immer nur ein Modell im Speicher. Wann es die Grafikkarte freigibt, entscheidet `platz`; den Arbeitsspeicher
/// gibt es nach der Pause selbst frei.
fn argumente(port: u16, rechenwerk: &str, modelle: &Path, pause_min: u32) -> Vec<String> {
    let (port, modelle) = (port.to_string(), modelle.to_string_lossy().into_owned());
    let mut a: Vec<String> = ["--ui", "--ui-management", "--host", "127.0.0.1", "--port", &port]
        .into_iter()
        .chain(["--backend", rechenwerk, "--models-root", &modelle, "--max-loaded-models", "1"])
        // ein langes Lied darf dauern
        .chain(["--busy-timeout-ms", "1800000"])
        .map(String::from)
        .collect();
    if rechenwerk == "cpu" && pause_min > 0 {
        a.extend(["--idle-unload-ms".into(), (pause_min as u64 * 60_000).to_string()]);
    }
    a
}

// ---------------------------------------------------------------- Fragen an audio.cpp

fn antwort_lesen(antwort: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Result<Value, String> {
    let fehler = antwort.as_ref().is_ok_and(|a| a.status().as_u16() >= 400);
    let wert = netz::json(antwort)?;
    if !fehler {
        return Ok(wert);
    }
    let text = felder::text(&wert["error"], "message");
    Err(if text.is_empty() { "audio.cpp meldet einen Fehler.".into() } else { format!("audio.cpp: {text}") })
}

/// Auskunft holen
pub(super) fn fragen(port: u16, pfad: &str) -> Result<Value, String> {
    fragen_in(port, pfad, Duration::from_secs(10))
}

/// Auskunft holen, solange die Frist reicht
pub(super) fn fragen_in(port: u16, pfad: &str, frist: Duration) -> Result<Value, String> {
    antwort_lesen(netz::agent_lokal(frist).get(&format!("http://127.0.0.1:{port}{pfad}")).call())
}

/// Auftrag geben; Laden kann dauern
pub(super) fn auftrag(port: u16, pfad: &str, rumpf: &Value) -> Result<Value, String> {
    let anfrage = netz::agent_geduldig().post(&format!("http://127.0.0.1:{port}{pfad}")).header("Content-Type", "application/json");
    antwort_lesen(anfrage.send(rumpf.to_string()))
}

/// Wie `auftrag`, die Antwort ist aber eine Tondatei
pub(super) fn ton_holen(port: u16, pfad: &str, rumpf: Vec<u8>) -> Result<Vec<u8>, String> {
    let anfrage = netz::agent_geduldig().post(&format!("http://127.0.0.1:{port}{pfad}")).header("Content-Type", "application/json");
    match anfrage.send(rumpf) {
        Ok(antwort) if antwort.status().is_success() => antwort.into_body().read_to_vec().map_err(|e| e.to_string()),
        antwort => Err(antwort_lesen(antwort).err().unwrap_or_default()),
    }
}

/// Alle Modelle aus dem Speicher werfen; laeuft audio.cpp nicht, passiert nichts
pub fn freigeben() {
    if let Some(port) = port() {
        let _ = auftrag(port, "/v1/tasks/unload_all_models", &json!({}));
    }
}

/// id des Modells im Speicher
pub(super) fn im_speicher() -> Option<String> {
    let liste = fragen(port()?, "/v1/models").ok()?;
    let m = felder::liste(&liste, "data").iter().find(|m| felder::ja(m, "loaded"))?;
    Some(modelle::gemeint(&modelle::alle(), felder::text(m, "id"), Path::new(felder::text(m, "path"))))
}

// ---------------------------------------------------------------- Modelle herunterladen

/// Laedt ein Modell mit dem Downloader von audio.cpp herunter; der prueft auch, ob es vollstaendig ist
pub fn modell_holen(id: &str, name: &str, v: &Vorgang, z: &Geteilt) -> Ergebnis {
    LADEN_ABBRECHEN.store(false, Ordering::Relaxed);
    v.schritt("audio.cpp startet …");
    let port = sicherstellen(z)?;
    auftrag(port, "/v1/ui/models/install", &json!({"id": id}))?;
    v.schritt(format!("{name} wird heruntergeladen …"));
    loop {
        std::thread::sleep(Duration::from_secs(1));
        if LADEN_ABBRECHEN.swap(false, Ordering::Relaxed) {
            auftrag(port, "/v1/ui/models/install/stop", &json!({"id": id}))?;
        }
        let stand = match fragen(port, &format!("/v1/ui/models/install-status?id={id}")) {
            Err(_) if pid().is_none() => {
                // seine Begleitdatei schreibt es erst, wenn alles da ist
                modelle::neu_lesen();
                if modelle::alle().iter().any(|m| m.id == id) {
                    break;
                }
                return Err(format!("audio.cpp hat sich beim Herunterladen beendet, siehe {}", log_pfad().display()));
            }
            stand => stand?,
        };
        match felder::text(&stand, "state") {
            "complete" => break,
            "failed" => return Err(format!("{name} ließ sich nicht herunterladen: {}", felder::text(&stand, "message"))),
            "cancelled" | "idle" => return Ok(format!("{name}: Download abgebrochen.")),
            _ => {
                let bytes = |feld: &str| felder::zahl(&stand, feld).unwrap_or(0);
                if bytes("total_bytes") > 0 {
                    v.fortschritt(bytes("downloaded_bytes"), bytes("total_bytes"));
                }
            }
        }
    }
    modelle::neu_lesen();
    z.log(format!("{name} für audio.cpp heruntergeladen"), Art::Ok);
    Ok(format!("{name} ist heruntergeladen."))
}

/// Im Browser laedt oder loescht jemand Modelle oder waehlt einen Ordner dafuer: warten, bis das erledigt ist, dann gilt
/// der neue Stand ueberall
pub(super) fn aenderungen_abwarten(z: &Geteilt) {
    static WACHE: Mutex<()> = Mutex::new(());
    let _wache = sperren(&WACHE);
    let laeuft = |auftrag: &Value| ["queued", "running", "cancelling"].contains(&felder::text(auftrag, "state"));
    let beschaeftigt = || {
        let stand = port().and_then(|p| fragen(p, "/v1/ui/models/install-status").ok()).unwrap_or_default();
        felder::liste(&stand, "data").iter().any(laeuft)
    };
    while beschaeftigt() {
        std::thread::sleep(Duration::from_secs(3));
    }
    let ordner = port().and_then(|p| fragen(p, "/v1/ui/models-root").ok()).unwrap_or_default();
    let ordner = felder::text(&ordner, "models_root");
    if !ordner.is_empty() && Path::new(ordner) != konfig::audio_modelle() {
        z.log(format!("audio.cpp: Modelle liegen jetzt in {ordner}"), Art::Info);
        konfig::ordner_setzen(|e| e.audio_modelle = ordner.into());
    }
    uebernehmen(z);
}

/// Was sich im Modellordner geaendert hat, erfahren alle
pub fn uebernehmen(z: &Geteilt) {
    if modelle::neu_lesen() {
        z.log("audio.cpp: Modelle geändert", Art::Info);
        litellm::aktualisieren(z);
    }
}

pub fn download_abbrechen() {
    LADEN_ABBRECHEN.store(true, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startargumente() {
        let ordner = std::env::temp_dir().join(format!("llama_control_audio_{}", std::process::id()));
        std::fs::create_dir_all(&ordner).unwrap();
        assert_eq!(rechenwerk(&ordner, false), "cpu");
        std::fs::write(ordner.join("ggml-cuda.dll"), "").unwrap();
        assert_eq!((rechenwerk(&ordner, false), rechenwerk(&ordner, true)), ("cuda", "cpu"));
        std::fs::remove_dir_all(&ordner).unwrap();

        let a = argumente(7, "cuda", Path::new(r"D:\modelle"), 30).join(" ");
        assert!(a.contains(r"--port 7 --backend cuda --models-root D:\modelle --max-loaded-models 1"), "{a}");
        assert!(a.ends_with("--busy-timeout-ms 1800000"), "die Grafikkarte raeumt `platz`: {a}");
        assert!(argumente(7, "cpu", Path::new("m"), 30).join(" ").ends_with("--idle-unload-ms 1800000"));
        assert!(!argumente(7, "cpu", Path::new("m"), 0).join(" ").contains("--idle-unload-ms"), "nie entladen");
    }
}
