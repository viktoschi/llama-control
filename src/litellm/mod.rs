//! LiteLLM als gemeinsamer Eingang fuer OpenCode & Co. Hier: seine Dateien, die Schluessel und der Dienst selbst.
//! Daneben `anbieter` (Cloud-Anbieter und Modellnamen), `konfiguration` (die erzeugte config.yaml),
//! `installation` (Python, Version, Update) und `bedarf` (erst mit der ersten Anfrage starten).

mod anbieter;
pub mod bedarf;
mod installation;
mod konfiguration;

pub use anbieter::*;
pub use installation::*;
pub use konfiguration::konfiguration;

use crate::kern::{Art, Geteilt};
use crate::prozess::{Anlauf, Dienstprozess};
use crate::{konfig, netz, system, threads, weiche};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

static PROZESS: Dienstprozess = Dienstprozess::neu();
/// nur ein Start oder eine Installation zur selben Zeit
static STARTET: Mutex<()> = Mutex::new(());
/// von Hand gestoppt: Neu einlesen startet LiteLLM dann nicht wieder
static MANUELL_AUS: AtomicBool = AtomicBool::new(false);
/// Port des laufenden LiteLLM; der eingestellte, ausser es startet erst bei Bedarf
static PORT: AtomicU16 = AtomicU16::new(0);
/// Name des Schluessels, mit dem sich Programme bei LiteLLM anmelden
pub const MASTER_KEY: &str = "LITELLM_MASTER_KEY";

// ---------------------------------------------------------------- Dateien

/// Ordner von LiteLLM (venv, config.yaml, anbieter.json, .env)
pub fn ordner() -> PathBuf {
    konfig::litellm_ordner()
}

pub fn config_pfad() -> PathBuf {
    ordner().join("config.yaml")
}

pub fn env_pfad() -> PathBuf {
    ordner().join(".env")
}

pub fn log_pfad() -> PathBuf {
    konfig::log_pfad("litellm.log")
}

/// Schluessel fuer LiteLLM: KEY=WERT-Zeilen aus .env, darueber die aktuellen Windows-Benutzervariablen
/// (aus der Registry gelesen, damit ein neu eingetragener Schluessel ohne Neuanmeldung gilt)
pub fn umgebung() -> BTreeMap<String, String> {
    let mut env = env_datei();
    let namen = anbieter_laden().anbieter.into_iter().map(|a| a.schluessel_env);
    for n in namen.chain([MASTER_KEY.to_string()]) {
        if let Some(w) = system::benutzer_variable(&n) {
            env.insert(n, w);
        }
    }
    env
}

/// nur die .env-Datei
pub fn env_datei() -> BTreeMap<String, String> {
    std::fs::read_to_string(env_pfad())
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|z| !z.is_empty() && !z.starts_with('#'))
        .filter_map(|z| z.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim().trim_matches('"').to_string()))
        .collect()
}

// ---------------------------------------------------------------- Dienst

/// PID des laufenden LiteLLM
pub fn pid() -> Option<u32> {
    PROZESS.pid()
}

/// Konfiguration schreiben und LiteLLM (neu) starten, wenn sie sich geaendert hat oder es nicht laeuft
pub fn aktualisieren(z: &Geteilt) {
    starten(z, false);
}

/// Wie `aktualisieren`, ohne darauf zu warten
pub fn aktualisieren_im_hintergrund(z: &Geteilt) {
    let z = z.clone();
    threads::im_hintergrund(move || aktualisieren(&z));
}

/// Von Hand starten oder neu starten (auch ohne Aenderung)
pub fn neu_starten(z: &Geteilt) {
    MANUELL_AUS.store(false, Ordering::Relaxed);
    starten(z, true);
}

/// Von Hand anhalten: bleibt aus, bis jemand startet
pub fn anhalten(z: &Geteilt) {
    MANUELL_AUS.store(true, Ordering::Relaxed);
    let _ = bedarf::einrichten(None, z);
    stoppen();
    z.log("LiteLLM angehalten", Art::Info);
}

/// Umstellen, ob LiteLLM erst mit der ersten Anfrage startet. Lief oder wartete es, gilt das sofort.
pub fn bei_bedarf_setzen(an: bool, z: &Geteilt) {
    let _sperre = sperre();
    let bereit = pid().is_some() || bedarf::wartet();
    konfig::einstellungen_aendern(|e| e.litellm_bei_bedarf = an);
    if !bereit {
        return;
    }
    // beide wollen denselben Port
    stoppen();
    let _ = bedarf::einrichten(None, z);
    if let Some(s) = starten_gesperrt(z, !an) {
        let z = z.clone();
        threads::im_hintergrund(move || abwarten(&z, &s));
    }
}

pub fn stoppen() {
    PROZESS.beenden();
}

/// Haelt andere Starts auf, solange jemand an der Installation arbeitet
fn sperre() -> MutexGuard<'static, ()> {
    threads::sperren(&STARTET)
}

/// Ein eben gestartetes LiteLLM, bei dem noch offen ist, ob es laeuft
struct Start {
    pid: u32,
    port: u16,
    modelle: usize,
}

fn starten(z: &Geteilt, erzwingen: bool) {
    let _sperre = sperre();
    if let Some(s) = starten_gesperrt(z, erzwingen) {
        let z = z.clone();
        threads::im_hintergrund(move || abwarten(&z, &s));
    }
}

/// Fuer eine wartende Anfrage: LiteLLM starten, falls es nicht laeuft, und den Port nennen, auf dem es antwortet
fn starten_und_abwarten(z: &Geteilt) -> Option<u16> {
    if pid().is_none() {
        if MANUELL_AUS.load(Ordering::Relaxed) {
            return None;
        }
        z.log("LiteLLM startet für eine Anfrage …", Art::Info);
        let start = starten_gesperrt(z, true)?;
        if !matches!(abwarten(z, &start), Anlauf::Bereit) {
            return None;
        }
    }
    Some(PORT.load(Ordering::Relaxed))
}

/// None, wenn nichts zu starten war oder es nicht ging (dann steht der Grund im Protokoll)
fn starten_gesperrt(z: &Geteilt, erzwingen: bool) -> Option<Start> {
    let e = konfig::einstellungen_laden();
    if !erzwingen && !e.litellm && pid().is_none() && !bedarf::wartet() {
        return None;
    }
    let nicht = |text: String, art| {
        z.log(text, art);
        None
    };
    if !eingerichtet() {
        return nicht(format!("LiteLLM fehlt in {}", ordner().display()), Art::Warn);
    }
    let (konf, hinweise) = konfiguration(e.weiche_port);
    for h in hinweise {
        z.log(format!("LiteLLM: {h}"), Art::Warn);
    }
    let neu = format!("{konf:#}");
    let geaendert = std::fs::read_to_string(config_pfad()).unwrap_or_default() != neu;
    if geaendert && let Err(f) = konfig::text_speichern(&config_pfad(), &neu) {
        return nicht(format!("LiteLLM-Konfiguration nicht geschrieben: {f}"), Art::Fehler);
    }
    let von_hand_aus = MANUELL_AUS.load(Ordering::Relaxed);
    if e.litellm_bei_bedarf && !von_hand_aus {
        // Der Port gehoert dem Eingang; LiteLLM selbst startet erst mit einer Anfrage
        let wartete = bedarf::wartet();
        if let Err(f) = bedarf::einrichten(Some(e.litellm_port), z) {
            return nicht(f, Art::Fehler);
        }
        if !erzwingen && pid().is_none() {
            if !wartete {
                z.log(format!("LiteLLM wartet auf Port {} und startet mit der ersten Anfrage", e.litellm_port), Art::Info);
            }
            return None;
        }
    }
    let soll_laufen = !von_hand_aus && (geaendert || pid().is_none());
    if !erzwingen && !soll_laufen {
        return None;
    }
    stoppen();
    let port = if e.litellm_bei_bedarf { netz::freier_port() } else { e.litellm_port };
    if let Some(wer) = port_belegt(port) {
        return nicht(format!("LiteLLM startet nicht: Port {port} ist von {wer} belegt."), Art::Fehler);
    }
    bedarf::benutzt();
    PORT.store(port, Ordering::Relaxed);
    let mut befehl = programm();
    befehl
        .arg("--config")
        .arg(config_pfad())
        .args(["--host", "127.0.0.1", "--port", &port.to_string()])
        .current_dir(ordner())
        .env("LITELLM_LOG", "WARNING")
        .env("GENERIC_LOGGER_ENDPOINT", format!("http://127.0.0.1:{}/nutzung", e.weiche_port))
        .env("GENERIC_LOGGER_HEADERS", format!("{}={}", weiche::MELDE_KOPF, *weiche::MELDE_SCHLUESSEL))
        .envs(umgebung());
    match PROZESS.starten(&mut befehl, &log_pfad(), "LiteLLM-Start") {
        Ok(pid) => Some(Start { pid, port, modelle: konf["model_list"].as_array().map_or(0, Vec::len) }),
        Err(f) => nicht(format!("LiteLLM startet nicht: {f}"), Art::Fehler),
    }
}

/// Wartet, bis feststeht, ob der Start geklappt hat, und sagt es im Protokoll
fn abwarten(z: &Geteilt, s: &Start) -> Anlauf {
    let port = s.port;
    let anlauf = PROZESS.abwarten(s.pid, Duration::from_secs(120), || system::port_pid(port).is_some());
    let meldung = match &anlauf {
        Anlauf::Bereit => Some((format!("LiteLLM läuft auf Port {port} ({} Modelle)", s.modelle), Art::Info)),
        Anlauf::Beendet(ende) => {
            let code = ende.code().unwrap_or(-1);
            Some((format!("LiteLLM hat sich beim Start beendet (Code {code}). Grund siehe Reiter LiteLLM, „Protokoll“."), Art::Fehler))
        }
        Anlauf::Zeitablauf => Some((format!("LiteLLM antwortet nach zwei Minuten noch nicht auf Port {port}."), Art::Warn)),
        Anlauf::Ueberholt => None,
    };
    if let Some((text, art)) = meldung {
        z.log(text, art);
    }
    anlauf
}

/// Irgendein Port, auf dem gerade niemand lauscht; 0, wenn Windows keinen hergibt
/// Wer den Port nach kurzer Wartezeit noch belegt (ein eben beendetes LiteLLM braucht einen Moment)
fn port_belegt(port: u16) -> Option<String> {
    for _ in 0..6 {
        system::port_pid(port)?;
        std::thread::sleep(Duration::from_millis(500));
    }
    let pid = system::port_pid(port)?;
    Some(format!("{} (PID {pid})", system::prozess_name(pid).unwrap_or_else(|| "einem anderen Programm".into())))
}
