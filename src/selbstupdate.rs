//! Llama Control aktualisiert sich selbst: das neueste Release von GitHub laden (mit Pruefsumme), die laufende exe
//! ersetzen und neu starten. Was dabei lief, startet die neue Version wieder.

use crate::kern::{Art, Befehl, Geteilt, Steuerung};
use crate::pakete::{self, Paket, Release};
use crate::vorgang::Vorgang;
use crate::{comfy, konfig, litellm, system, threads};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const PROJEKT: &str = "viktoschi/llama-control";

/// Version dieses Stands (siehe build.rs); leer, wenn sie sich beim Bauen nicht feststellen liess
pub fn version() -> String {
    // zum Testen des Updates
    #[cfg(debug_assertions)]
    if let Ok(v) = std::env::var("LLAMA_TEST_VERSION") {
        return v;
    }
    env!("LLAMA_CONTROL_VERSION").into()
}

/// Ein neueres Release
#[derive(Debug, Clone)]
pub struct Neu {
    pub version: String,
    paket: Paket,
    /// Release-Seite zum Nachlesen
    pub seite: String,
}

/// Das neueste Release, wenn es neuer ist als dieser Stand
pub fn pruefen() -> Result<Option<Neu>, String> {
    let release = pakete::neuestes_release(PROJEKT).map_err(|e| format!("GitHub nicht erreichbar: {e}"))?;
    Ok(neuer(&release, &version()))
}

fn neuer(r: &Release, hier: &str) -> Option<Neu> {
    let version = r.tag.strip_prefix('v')?;
    if hier.is_empty() || !pakete::ist_neuer(version, hier) {
        return None;
    }
    let paket = r.paket(&format!("LlamaControl-v{version}-windows-x64.zip"))?.clone();
    Some(Neu { version: version.into(), paket, seite: r.seite.clone() })
}

/// Laedt, prueft und entpackt das Release und setzt seine exe an die Stelle der laufenden; gibt ihren Pfad zurueck
pub fn einspielen(neu: &Neu, v: &Vorgang) -> Result<PathBuf, String> {
    let zip = pakete::holen(&neu.paket, v)?;
    let ordner = pakete::ablage().join("llama-control");
    let _ = std::fs::remove_dir_all(&ordner);
    pakete::zip_entpacken(&zip, &ordner)?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let ersetzt = ersetzen(&ordner.join("LlamaControl.exe"), &exe);
    let _ = std::fs::remove_dir_all(&ordner);
    let _ = std::fs::remove_file(zip);
    ersetzt.map(|()| exe)
}

/// Eine laufende exe laesst sich nicht ueberschreiben, aber umbenennen (wie in bauen.cmd)
fn ersetzen(neu: &Path, ziel: &Path) -> Result<(), String> {
    if !neu.is_file() {
        return Err("Im Paket fehlt LlamaControl.exe.".into());
    }
    let name = ziel.file_stem().unwrap_or_default().to_string_lossy();
    let alt = ziel.with_file_name(format!("{name}.{}.alt", system::zufall_hex(4)));
    std::fs::rename(ziel, &alt).map_err(|e| format!("{} lässt sich nicht ersetzen: {e}", ziel.display()))?;
    std::fs::copy(neu, ziel).map(drop).map_err(|e| {
        let _ = std::fs::rename(&alt, ziel);
        format!("Die neue Version ließ sich nicht an ihren Platz kopieren: {e}")
    })
}

/// Beiseitegelegte exes frueherer Updates loeschen; noch laufende bleiben stehen
pub fn aufraeumen() {
    let Ok(exe) = std::env::current_exe() else { return };
    let (Some(ordner), Some(name)) = (exe.parent(), exe.file_stem()) else { return };
    let anfang = format!("{}.", name.to_string_lossy().to_lowercase());
    let alt =
        system::dateien_in(ordner).filter(|p| system::name_klein(p).starts_with(&anfang) && p.extension().is_some_and(|e| e == "alt"));
    for p in alt {
        let _ = std::fs::remove_file(p);
    }
}

// ---------------------------------------------------------------- Neustart

/// Was die neue Version nach ihrem Start wieder tun soll
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Wieder {
    /// Modell und Profil
    pub modell: Option<(String, String)>,
    pub comfy: bool,
    pub litellm: bool,
}

impl Wieder {
    /// Aufruf der neuen Version; `pid` ist die alte, auf deren Ende sie wartet
    fn argumente(&self, pid: u32) -> Vec<String> {
        let mut a = vec!["--nach-update".to_string(), pid.to_string()];
        if let Some((modell, profil)) = &self.modell {
            a.extend(["--modell".into(), modell.clone(), "--profil".into(), profil.clone()]);
        }
        a.extend(self.comfy.then(|| "--comfy".into()));
        a.extend(self.litellm.then(|| "--litellm".into()));
        a
    }

    /// None, wenn es kein Start nach einem Update ist
    pub fn lesen(argv: &[String]) -> Option<(u32, Wieder)> {
        let nach = |name: &str| argv.iter().position(|a| a == name).and_then(|i| argv.get(i + 1));
        let pid = nach("--nach-update")?.parse().ok()?;
        let hat = |name: &str| argv.iter().any(|a| a == name);
        let modell = nach("--modell").cloned().zip(nach("--profil").cloned());
        Some((pid, Wieder { modell, comfy: hat("--comfy"), litellm: hat("--litellm") }))
    }

    /// Modell, LiteLLM und ComfyUI wieder starten
    pub fn ausfuehren(self, z: &Geteilt, kern: &Steuerung) {
        z.log(format!("Llama Control ist auf v{} aktualisiert", version()), Art::Ok);
        if let Some((modell, profil)) = self.modell {
            match konfig::modell_finden(&modell) {
                Ok(m) => kern.senden(Befehl::Start { modell, profil: Some(konfig::profil_laden(&m, &profil)) }),
                Err(e) => z.log(e, Art::Warn),
            }
        }
        if self.litellm {
            let z = z.clone();
            threads::im_hintergrund(move || litellm::neu_starten(&z));
        }
        if self.comfy {
            let z = z.clone();
            threads::im_hintergrund(move || {
                if let Err(e) = comfy::sicherstellen(&comfy::einstellungen_laden(), &z) {
                    z.log(e, Art::Warn);
                }
            });
        }
    }
}

/// Die neue Version starten; sie wartet, bis diese hier beendet ist
pub fn neu_starten(exe: &Path, wieder: &Wieder) -> Result<(), String> {
    let mut befehl = Command::new(exe);
    befehl.args(wieder.argumente(std::process::id())).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    // beim Testen soll kein Fenster aufgehen
    #[cfg(debug_assertions)]
    if std::env::var_os("LLAMA_TEST_VERSTECKT").is_some() {
        befehl.arg("--versteckt");
    }
    befehl.spawn().map(drop).map_err(|e| format!("Neustart fehlgeschlagen: {e}"))
}

/// Wartet hoechstens eine Minute, bis die alte Steuerung beendet ist
pub fn warten_auf(pid: u32) {
    let beginn = Instant::now();
    while system::programm_pfad(pid).is_some() && beginn.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nur_neuere_releases_mit_passendem_paket() {
        let paket = |name: &str| Paket { name: name.into(), ..Default::default() };
        let r = Release { tag: "v0.1.30".into(), pakete: vec![paket("LlamaControl-v0.1.30-windows-x64.zip")], ..Default::default() };
        assert_eq!(neuer(&r, "0.1.29").unwrap().version, "0.1.30");
        assert!(neuer(&r, "0.1.30").is_none() && neuer(&r, "0.2.0").is_none());
        assert!(neuer(&r, "").is_none(), "ohne eigene Version wird nichts angeboten");
        let ohne = Release { pakete: vec![paket("anderes.zip")], ..r };
        assert!(neuer(&ohne, "0.1.29").is_none());
    }

    #[test]
    fn exe_ersetzen() {
        let ordner = std::env::temp_dir().join(format!("llama_control_selbst_{}", std::process::id()));
        std::fs::create_dir_all(&ordner).unwrap();
        let (ziel, neu) = (ordner.join("app.exe"), ordner.join("neu.bin"));
        std::fs::write(&ziel, "alt").unwrap();
        assert!(ersetzen(&neu, &ziel).is_err(), "ohne neue Datei bleibt alles, wie es war");
        assert_eq!(std::fs::read_to_string(&ziel).unwrap(), "alt");
        std::fs::write(&neu, "neu").unwrap();
        ersetzen(&neu, &ziel).unwrap();
        assert_eq!(std::fs::read_to_string(&ziel).unwrap(), "neu");
        let weg = system::dateien_in(&ordner).find(|p| p.extension().is_some_and(|e| e == "alt")).unwrap();
        assert_eq!(std::fs::read_to_string(weg).unwrap(), "alt");
        std::fs::remove_dir_all(&ordner).unwrap();
    }

    #[test]
    fn argumente_hin_und_zurueck() {
        let w = Wieder { modell: Some(("qwen".into(), "Mein Profil".into())), comfy: true, litellm: false };
        let mut argv = vec!["LlamaControl.exe".to_string()];
        argv.extend(w.argumente(42));
        assert_eq!(Wieder::lesen(&argv), Some((42, w)));
        assert_eq!(Wieder::lesen(&argv[..1]), None);
    }
}
