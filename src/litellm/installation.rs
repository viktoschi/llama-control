//! LiteLLM installieren und aktualisieren: eigenes Python (uv), venv, Versionen von PyPI und die Pruefung danach.

use super::{MANUELL_AUS, MASTER_KEY, abwarten, env_pfad, log_pfad, ordner, pid, sperre, starten_gesperrt, stoppen, umgebung};
use crate::kern::{Art, Geteilt};
use crate::pakete::{ist_neuer, zahlen};
use crate::prozess::Anlauf;
use crate::vorgang::{Ergebnis, Vorgang};
use crate::{felder, konfig, netz, pakete, prozess, system, zeit};
use serde_json::Value;
use std::cmp::Reverse;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::Ordering;
use std::time::Duration;

// ---------------------------------------------------------------- Python

/// Ruft LiteLLM ueber das Python des venv auf. litellm.exe geht nicht: darin steht der Pfad von der
/// Installation fest, nach dem Verschieben des Ordners startet sie nicht mehr.
const STARTER: &str = "import sys; from importlib.metadata import entry_points; sys.argv[0] = 'litellm'; \
     sys.exit(next(iter(entry_points(group='console_scripts', name='litellm'))).load()())";

/// LiteLLM selbst; es fehlen nur noch seine Argumente
pub(super) fn programm() -> Command {
    let mut b = venv_python(&ordner());
    b.args(["-s", "-P", "-c", STARTER]);
    b
}

/// Python des venv, abgeschottet von Benutzerpaketen und Umgebungsvariablen
fn python(argumente: &[&str]) -> Command {
    let mut b = venv_python(&ordner());
    b.arg("-I").args(argumente);
    b
}

/// Python des venv. Hat Llama Control es installiert, liegt das eigentliche Python mit im LiteLLM-Ordner, und
/// Scripts\python.exe kennt nur dessen alten Pfad. Deshalb wird es direkt aufgerufen; welches venv gilt,
/// sagt ihm `__PYVENV_LAUNCHER__`, wie es auch der Starter macht.
fn venv_python(ordner: &Path) -> Command {
    let starter = ordner.join("venv").join("Scripts").join("python.exe");
    let Some(mitgeliefert) = mitgeliefertes_python(ordner) else { return system::befehl(starter) };
    let mut b = system::befehl(mitgeliefert.join("python.exe"));
    b.env("__PYVENV_LAUNCHER__", starter);
    b
}

/// Ordner des Pythons, auf dem das venv beruht, wenn es unterhalb von LiteLLM liegt.
/// Ist er nach einem Umzug woanders, wird die Angabe im venv berichtigt.
fn mitgeliefertes_python(ordner: &Path) -> Option<PathBuf> {
    let hat_python = |p: &Path| p.join("python.exe").is_file();
    let cfg = ordner.join("venv").join("pyvenv.cfg");
    let text = std::fs::read_to_string(&cfg).ok()?;
    let home = text.lines().find_map(|z| z.strip_prefix("home = "))?.trim();
    if home.is_empty() {
        return None;
    }
    let eigene = ordner.join("python");
    if hat_python(Path::new(home)) {
        return Path::new(home).starts_with(&eigene).then(|| home.into());
    }
    let neu = system::dateien_in(&eigene).filter(|p| hat_python(p)).max()?;
    // die Standardbibliothek sucht Python ueber diese Zeile
    let _ = konfig::text_speichern(&cfg, &text.replace(home, &neu.to_string_lossy()));
    Some(neu)
}

/// Ist LiteLLM in unserem venv installiert?
pub fn eingerichtet() -> bool {
    ordner().join("venv").join("Scripts").join("litellm.exe").exists()
}

pub fn version_installiert() -> Option<String> {
    let aus = python(&["-c", "import importlib.metadata as m; print(m.version('litellm'))"]).output().ok()?;
    let v = String::from_utf8_lossy(&aus.stdout).trim().to_string();
    (!v.is_empty()).then_some(v)
}

// ---------------------------------------------------------------- Erstinstallation

/// Eigenes Python und venv im LiteLLM-Ordner, empfohlene Version, Zugangsschluessel, Start.
/// Braucht kein Python auf dem PC; uv (astral-sh) laedt ein passendes und prueft es selbst.
pub fn einrichten(v: &Vorgang, z: &Geteilt) -> Ergebnis {
    let ordner = ordner();
    std::fs::create_dir_all(&ordner).map_err(|e| e.to_string())?;
    let mut uv = system::befehl(uv_bereitstellen(v)?);
    v.schritt("Python wird eingerichtet …");
    uv.args(["venv", "--clear", "--seed", "--managed-python", "--python", "3.12"])
        .arg(ordner.join("venv"))
        .env("UV_PYTHON_INSTALL_DIR", ordner.join("python"))
        .env("UV_CACHE_DIR", ordner.join("uv").join("cache"))
        .env("UV_NO_PROGRESS", "1")
        .current_dir(&ordner);
    prozess::ausfuehren(&mut uv, &log_pfad(), "Python einrichten").map_err(|e| format!("Python ließ sich nicht einrichten: {e}"))?;

    let gescheitert = konfig::einstellungen_laden().litellm_gescheitert;
    let version = empfohlen(&versionen()?, &gescheitert).ok_or("Keine empfohlene LiteLLM-Version gefunden.")?.nummer.clone();
    if !umgebung().contains_key(MASTER_KEY) {
        let alt = std::fs::read_to_string(env_pfad()).unwrap_or_default();
        konfig::text_speichern(&env_pfad(), &format!("{alt}{MASTER_KEY}=sk-{}\n", system::zufall_hex(24)))?;
    }
    v.schritt(format!("LiteLLM {version} wird installiert, das dauert einige Minuten …"));
    installieren(&version, z)?;
    if !eingerichtet() {
        return Err("LiteLLM ist nach der Installation nicht zu finden, siehe Protokoll.".into());
    }
    Ok(format!("LiteLLM {version} ist installiert. Der Zugangsschlüssel steht im Reiter „Anbieter“."))
}

/// uv vom PC nehmen oder von GitHub laden
fn uv_bereitstellen(v: &Vorgang) -> Result<PathBuf, String> {
    let ziel = ordner().join("uv");
    let eigenes = ziel.join("uv.exe");
    let pfade = std::env::var_os("PATH").unwrap_or_default();
    let vorhanden = std::env::split_paths(&pfade).map(|p| p.join("uv.exe")).chain([eigenes.clone()]).find(|p| p.is_file());
    if let Some(p) = vorhanden {
        return Ok(p);
    }
    v.schritt("uv wird geladen …");
    let release = pakete::neuestes_release("astral-sh/uv")?;
    let paket = release.paket("uv-x86_64-pc-windows-msvc.zip").ok_or("uv: kein Paket für Windows gefunden.")?;
    let zip = pakete::holen(paket, v)?;
    pakete::zip_entpacken(&zip, &ziel)?;
    let _ = std::fs::remove_file(zip);
    if eigenes.is_file() { Ok(eigenes) } else { Err("uv.exe fehlt im Paket.".into()) }
}

// ---------------------------------------------------------------- Versionen

/// Eine Version auf PyPI
#[derive(Debug, Clone)]
pub struct Version {
    pub nummer: String,
    /// JJJJ-MM-TT
    pub datum: String,
    pub alter_tage: i64,
}

/// so lange muss eine Version auf PyPI liegen, bevor sie empfohlen wird
pub const MINDESTALTER_TAGE: i64 = 7;

/// Hoechste Version, die alt genug ist. Nicht die juengste: Nachbesserungen alter Reihen erscheinen oft spaeter.
/// `gescheitert` sind Versionen, die hier nicht gestartet sind.
pub fn empfohlen<'a>(liste: &'a [Version], gescheitert: &[String]) -> Option<&'a Version> {
    let taugt = |v: &&Version| v.alter_tage >= MINDESTALTER_TAGE && !gescheitert.contains(&v.nummer);
    liste.iter().filter(taugt).max_by_key(|v| zahlen(&v.nummer))
}

/// Die empfohlene Version, wenn sie neuer ist als die installierte
pub fn update_fuer<'a>(installiert: &str, liste: &'a [Version], gescheitert: &[String]) -> Option<&'a Version> {
    empfohlen(liste, gescheitert).filter(|v| ist_neuer(&v.nummer, installiert))
}

/// Stabile Versionen von PyPI, neueste zuerst
pub fn versionen() -> Result<Vec<Version>, String> {
    let antwort = netz::json(netz::agent(Duration::from_secs(30)).get("https://pypi.org/pypi/litellm/json").call())?;
    let alle = antwort.get("releases").and_then(Value::as_object).into_iter().flatten();
    let mut liste: Vec<Version> = alle.filter_map(|(nummer, dateien)| version_lesen(nummer, dateien)).collect();
    liste.sort_by_cached_key(|v| Reverse((v.datum.clone(), zahlen(&v.nummer))));
    liste.truncate(40);
    Ok(liste)
}

/// None fuer Vorabversionen und zurueckgezogene
fn version_lesen(nummer: &str, dateien: &Value) -> Option<Version> {
    let dateien = dateien.as_array()?;
    if !nur_zahlen(nummer) || dateien.iter().all(|d| felder::ja(d, "yanked")) {
        return None;
    }
    let datum = dateien.iter().map(|d| pakete::datum(d, "upload_time")).filter(|d| !d.is_empty()).min()?;
    let alter_tage = zeit::tage_seit_1970(&zeit::heute()) - zeit::tage_seit_1970(&datum);
    Some(Version { nummer: nummer.into(), datum, alter_tage })
}

fn nur_zahlen(version: &str) -> bool {
    version.chars().all(|c| c.is_ascii_digit() || c == '.')
}

// ---------------------------------------------------------------- Update und Pruefung danach

/// Installiert genau diese Version (pip im venv), prueft danach auf fremde .pth-Dateien und startet zur Probe.
/// Startet die neue Version nicht, kommt der Stand von vorher zurueck.
pub fn installieren(version: &str, z: &Geteilt) -> Ergebnis {
    if !nur_zahlen(version) {
        return Err("Ungültige Versionsnummer.".into());
    }
    // solange pip arbeitet, startet niemand ein halb installiertes LiteLLM
    let _sperre = sperre();
    let vorher = version_installiert().filter(|v| nur_zahlen(v) && v != version);
    let war_an = pid().is_some();
    let soll_laufen = war_an || !MANUELL_AUS.load(Ordering::Relaxed);
    stoppen();
    let stand = vorher.as_ref().and_then(|_| stand_merken());
    z.log(format!("LiteLLM {version} wird installiert …"), Art::Info);
    if let Err(f) = pip(&[&format!("litellm[proxy]=={version}")]) {
        // das vorhandene LiteLLM ist dann meist unversehrt
        if war_an {
            probelauf(z, true);
        }
        return Err(f);
    }
    pth_pruefen(z)?;
    let neu = version_installiert().unwrap_or_default();
    let anlauf = probelauf(z, soll_laufen);
    if matches!(anlauf, Some(Anlauf::Beendet(_))) {
        return zurueck(z, &neu, vorher, stand, soll_laufen);
    }
    if matches!(anlauf, Some(Anlauf::Bereit)) {
        gescheitert_merken(&neu, false);
    }
    z.log(format!("LiteLLM {neu} installiert"), Art::Ok);
    Ok(match anlauf {
        Some(Anlauf::Zeitablauf) => format!("LiteLLM {neu} ist installiert, antwortet aber noch nicht."),
        None => format!("LiteLLM {neu} ist installiert, aber nicht gestartet (siehe Protokoll)."),
        _ => format!("LiteLLM {neu} installiert, keine fremden .pth-Dateien."),
    })
}

/// pip im venv; die Ausgabe kommt ins LiteLLM-Protokoll
fn pip(was: &[&str]) -> Result<(), String> {
    let mut argumente = vec!["-m", "pip", "install", "--disable-pip-version-check", "--no-input"];
    argumente.extend_from_slice(was);
    let titel = format!("pip install {}", was.join(" "));
    prozess::ausfuehren(&mut python(&argumente), &log_pfad(), &titel).map_err(|e| format!("pip ist gescheitert: {e}"))
}

/// Alle Pakete mit ihren Versionen, um nach einem misslungenen Update genau dorthin zurueckzukehren
fn stand_merken() -> Option<PathBuf> {
    let aus = python(&["-m", "pip", "freeze", "--disable-pip-version-check"]).output().ok()?;
    let pfad = ordner().join("vor_update.txt");
    (aus.status.success() && konfig::text_speichern(&pfad, &String::from_utf8_lossy(&aus.stdout)).is_ok()).then_some(pfad)
}

/// Die verseuchten Versionen legten eine .pth-Datei ab: dann bleibt LiteLLM aus
fn pth_pruefen(z: &Geteilt) -> Result<(), String> {
    let fremd = verdaechtige_pth();
    if fremd.is_empty() {
        return Ok(());
    }
    MANUELL_AUS.store(true, Ordering::Relaxed);
    let m = format!("Unbekannte .pth-Datei(en) im venv: {} – LiteLLM bleibt aus. Bitte prüfen!", fremd.join(", "));
    z.log(&m, Art::Fehler);
    Err(m)
}

/// Startet LiteLLM und wartet, ob es laeuft. `bleibt`: sonst danach wieder anhalten.
fn probelauf(z: &Geteilt, bleibt: bool) -> Option<Anlauf> {
    MANUELL_AUS.store(false, Ordering::Relaxed);
    let anlauf = starten_gesperrt(z, true).map(|s| abwarten(z, &s));
    if !bleibt {
        stoppen();
        MANUELL_AUS.store(true, Ordering::Relaxed);
    }
    anlauf
}

/// Die neue Version startet nicht: den Stand von vorher wieder herstellen
fn zurueck(z: &Geteilt, neu: &str, vorher: Option<String>, stand: Option<PathBuf>, soll_laufen: bool) -> Ergebnis {
    let grund = "Grund siehe Reiter LiteLLM, „Protokoll“.";
    let Some(alt) = vorher else { return Err(format!("LiteLLM {neu} startet nicht. {grund}")) };
    z.log(format!("LiteLLM {neu} startet nicht, zurück auf {alt} …"), Art::Warn);
    let paket = format!("litellm[proxy]=={alt}");
    let zurueckgeholt = match stand {
        Some(datei) => pip(&["-r", &datei.to_string_lossy()]),
        None => pip(&[&paket]),
    };
    zurueckgeholt.map_err(|f| format!("LiteLLM {neu} startet nicht, und {alt} ließ sich nicht zurückholen: {f}"))?;
    pth_pruefen(z)?;
    if matches!(probelauf(z, soll_laufen), Some(Anlauf::Beendet(_))) {
        return Err(format!("LiteLLM {neu} startet nicht, und {alt} jetzt auch nicht. {grund}"));
    }
    // die alte laeuft, also lag es an der neuen
    gescheitert_merken(neu, true);
    Err(format!("LiteLLM {neu} startet nicht, deshalb ist wieder {alt} da. {grund}"))
}

/// Merkt sich Versionen, die hier nicht starten, damit sie nicht wieder empfohlen werden
fn gescheitert_merken(version: &str, fehlstart: bool) {
    if !fehlstart && !konfig::einstellungen_laden().litellm_gescheitert.iter().any(|v| v == version) {
        return;
    }
    konfig::einstellungen_aendern(|e| {
        e.litellm_gescheitert.retain(|v| v != version);
        if fehlstart {
            e.litellm_gescheitert.push(version.into());
        }
    });
}

/// .pth-Dateien im venv, die dort nicht hingehoeren. Die verseuchten LiteLLM-Versionen vom Maerz 2026 legten eine
/// ab, die bei jedem Python-Start lief.
pub fn verdaechtige_pth() -> Vec<String> {
    let paketordner = ordner().join("venv").join("Lib").join("site-packages");
    let harmlos = |p: &Path, name: &str| match name {
        // bringen setuptools und pywin32 mit
        "distutils-precedence.pth" | "pywin32.pth" => true,
        // legt uv in jedem venv an; nur mit genau diesem Inhalt harmlos
        "_virtualenv.pth" => std::fs::read_to_string(p).is_ok_and(|t| t.trim() == "import _virtualenv"),
        _ => false,
    };
    system::dateien_in(&paketordner)
        .filter_map(|p| Some((p.file_name()?.to_string_lossy().into_owned(), p)))
        .filter(|(name, p)| name.to_lowercase().ends_with(".pth") && !harmlos(p, name))
        .map(|(name, _)| name)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn empfohlene_version() {
        let v = |nummer: &str, alter_tage| Version { nummer: nummer.into(), datum: String::new(), alter_tage };
        let liste = [v("1.120.0", 2), v("1.99.9", 8), v("1.112.3", 9), v("1.112.1", 30)];
        assert_eq!(empfohlen(&liste, &[]).unwrap().nummer, "1.112.3");
        assert_eq!(update_fuer("1.112.1", &liste, &[]).unwrap().nummer, "1.112.3");
        assert!(update_fuer("1.112.3", &liste, &[]).is_none());
        // was hier nicht gestartet ist, wird nicht wieder angeboten
        let gescheitert = ["1.112.3".to_string()];
        assert_eq!(empfohlen(&liste, &gescheitert).unwrap().nummer, "1.112.1");
        assert!(update_fuer("1.112.1", &liste, &gescheitert).is_none());
    }

    #[test]
    fn versionen_von_pypi() {
        let datei = |tag: &str, weg: bool| json!({"upload_time": format!("{tag}T10:00:00"), "yanked": weg});
        let v = version_lesen("1.2.3", &json!([datei("2026-12-02", false), datei("2026-12-01", true)])).unwrap();
        assert_eq!((v.nummer.as_str(), v.datum.as_str()), ("1.2.3", "2026-12-01"));
        assert!(version_lesen("1.2.3", &json!([datei("2026-12-01", true)])).is_none(), "zurueckgezogen");
        assert!(version_lesen("1.2.3rc1", &json!([datei("2026-12-01", false)])).is_none(), "Vorabversion");
        assert!(version_lesen("1.2.3", &json!([])).is_none());
    }

    #[test]
    fn python_nach_einem_umzug() {
        let ordner = std::env::temp_dir().join(format!("llama_control_venv_{}", std::process::id()));
        let anlegen = |p: &Path| {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "").unwrap();
        };
        let cfg = ordner.join("venv").join("pyvenv.cfg");
        anlegen(&cfg);
        let python = ordner.join("python").join("cpython-3.12");
        anlegen(&python.join("python.exe"));
        // der alte Ort steht noch im venv
        std::fs::write(&cfg, "home = Q:\\alt\\python\\cpython-3.12\nversion = 3.12\n").unwrap();
        assert_eq!(mitgeliefertes_python(&ordner).as_deref(), Some(python.as_path()));
        let text = std::fs::read_to_string(&cfg).unwrap();
        assert_eq!(text, format!("home = {}\nversion = 3.12\n", python.display()));
        assert_eq!(mitgeliefertes_python(&ordner), Some(python), "jetzt stimmt die Angabe");
        // ein Python vom PC startet ueber das venv selbst
        let fremd = ordner.join("woanders");
        anlegen(&fremd.join("python.exe"));
        std::fs::write(&cfg, format!("home = {}\n", fremd.display())).unwrap();
        assert_eq!(mitgeliefertes_python(&ordner), None);
        std::fs::remove_dir_all(&ordner).unwrap();
    }
}
