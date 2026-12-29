//! llama.cpp installieren und aktualisieren: installierte Fassung, neuestes GitHub-Release (b-Tags) passend
//! zur Grafikkarte, Aenderungen dazwischen, Download und Installation in den llama.cpp-Ordner.

use crate::konfig::llama_ordner;
use crate::pakete::{self, Paket, Release};
use crate::vorgang::Vorgang;
use crate::{felder, system};
use std::path::{Path, PathBuf};

const PROJEKT: &str = "ggml-org/llama.cpp";

/// Ein Release mit den Paketen, die dieser PC braucht
#[derive(Debug, Clone, Default)]
pub struct Fassung {
    pub build: u32,
    pub datum: String,
    pub seite: String,
    /// CUDA-Laufzeit (nur wenn sie im Ordner fehlt), dann llama.cpp selbst
    pub pakete: Vec<Paket>,
    /// „CUDA 13.5“ oder „Vulkan“
    pub variante: String,
}

impl Fassung {
    /// None, wenn es kein Release von llama.cpp ist oder nichts Passendes enthaelt
    fn aus(r: Release) -> Option<Fassung> {
        let build: u32 = r.tag.strip_prefix('b')?.parse().ok()?;
        let (pakete, variante) = pakete_waehlen(&r, build, system::cuda_version(), cuda_laufzeit(&llama_ordner()))?;
        Some(Fassung { build, datum: r.datum, seite: r.seite, pakete, variante })
    }

    pub fn groesse_mb(&self) -> u64 {
        self.pakete.iter().map(|p| p.groesse).sum::<u64>() / 1_048_576
    }
}

// ---------------------------------------------------------------- Installierte Fassung

/// llama-server.exe im llama.cpp-Ordner, notfalls die neueste in einem Unterordner
pub fn server_finden() -> Option<PathBuf> {
    #[cfg(debug_assertions)]
    if crate::attrappe::aktiv() {
        return std::env::current_exe().ok();
    }
    let ordner = llama_ordner();
    let direkt = ordner.join("llama-server.exe");
    if direkt.exists() {
        return Some(direkt);
    }
    let server = system::dateien_unter(&ordner).into_iter().filter(|p| system::name_klein(p) == "llama-server.exe");
    server.max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok())
}

/// Build der installierten llama-server.exe; None, wenn es keine gibt oder sie nicht startet
pub fn installierter_build() -> Option<u32> {
    let aus = system::befehl(server_finden()?).arg("--version").output().ok()?;
    let text = [aus.stdout, aus.stderr].concat();
    let re = regex::Regex::new(r"build\s+(\d+)").ok()?;
    let build = re.captures(&String::from_utf8_lossy(&text)).and_then(|c| c[1].parse().ok());
    // aeltere Fassungen nennen ihn nicht, dann der Name des Archivs daneben
    build.or_else(|| hoechste_nummer(&llama_ordner(), r"(?i)llama-b(\d+)-bin-win"))
}

/// Kennt das installierte llama.cpp diese Bauart eines Modells? None = laesst sich nicht feststellen
pub fn kennt(bauart: &str) -> Option<bool> {
    nennt(&bibliothek("llama.dll")?, "llama", bauart)
}

/// Liest es aus einer DFlash2-Datei, an welcher Stelle sie mitliest? Das geht seit Build 13382; vorher riet sie bei Qwen4
/// fast immer falsch. None = laesst sich nicht feststellen
pub fn kennt_dflash2() -> Option<bool> {
    nennt(&bibliothek("llama-common.dll")?, "--spec-draft-n-max", "dflash.target_feature_tap")
}

fn bibliothek(name: &str) -> Option<Vec<u8>> {
    std::fs::read(server_finden()?.with_file_name(name)).ok()
}

/// Steht dieser Name in der Bibliothek? Nur wenn wenigstens `immer` zu finden ist, sagt sein Fehlen etwas aus.
fn nennt(bibliothek: &[u8], immer: &str, name: &str) -> Option<bool> {
    let enthaelt = |name: &str| {
        let gesucht = [name.as_bytes(), b"\0"].concat();
        bibliothek.windows(gesucht.len()).any(|stelle| stelle == gesucht)
    };
    enthaelt(immer).then(|| enthaelt(name))
}

/// Hauptversion der CUDA-Laufzeit (cudart64_13.dll) in diesem Ordner
fn cuda_laufzeit(ordner: &Path) -> Option<u32> {
    hoechste_nummer(ordner, r"(?i)^cudart64_(\d+)\.dll$")
}

/// Groesste Zahl, die das Muster in den Dateinamen eines Ordners findet
fn hoechste_nummer(ordner: &Path, muster: &str) -> Option<u32> {
    let re = regex::Regex::new(muster).ok()?;
    system::dateien_in(ordner).filter_map(|p| re.captures(p.file_name()?.to_str()?)?[1].parse().ok()).max()
}

// ---------------------------------------------------------------- Neueste Fassung

/// Neuestes Release, das fuer diesen PC ein Paket hat
pub fn neueste_fassung() -> Result<Fassung, String> {
    // zum Testen der Installation ohne grossen Download: eine bestimmte Fassung nehmen
    #[cfg(debug_assertions)]
    if let Ok(tag) = std::env::var("LLAMA_TEST_FASSUNG") {
        let r = pakete::github(PROJEKT, &format!("releases/tags/{tag}"))?;
        return Fassung::aus(Release::lesen(&r)).ok_or("kein Paket".into());
    }
    let liste = pakete::github(PROJEKT, "releases?per_page=20").map_err(|e| format!("GitHub nicht erreichbar: {e}"))?;
    let passend = liste.as_array().into_iter().flatten().find_map(|r| Fassung::aus(Release::lesen(r)));
    passend.ok_or("Für diesen PC gibt es kein passendes Paket.".into())
}

/// Das Release mit genau diesem Build, um zu ihm zurueckzugehen
pub fn fassung(build: u32) -> Result<Fassung, String> {
    let r = pakete::github(PROJEKT, &format!("releases/tags/b{build}")).map_err(|e| format!("GitHub nicht erreichbar: {e}"))?;
    Fassung::aus(Release::lesen(&r)).ok_or(format!("b{build} hat kein passendes Paket."))
}

/// Pakete fuer diesen Rechner: CUDA in der hoechsten Fassung, die der Treiber kann, sonst Vulkan.
/// Innerhalb einer Hauptversion laufen neuere CUDA-Fassungen auch mit etwas aelteren Treibern.
fn pakete_waehlen(r: &Release, build: u32, treiber: Option<u32>, laufzeit: Option<u32>) -> Option<(Vec<Paket>, String)> {
    let re = regex::Regex::new(&format!(r"^llama-b{build}-bin-win-cuda-(\d+)\.(\d+)-x64\.zip$")).ok()?;
    let versionen = r.pakete.iter().filter_map(|p| re.captures(&p.name)).filter_map(|c| Some((c[1].parse().ok()?, c[2].parse().ok()?)));
    // Antwortet NVML gerade nicht, zaehlt die vorhandene Laufzeit: nie still auf Vulkan wechseln
    let grenze = treiber.or(laufzeit).unwrap_or(0);
    let Some((haupt, neben)) = versionen.filter(|(haupt, _): &(u32, u32)| *haupt <= grenze).max() else {
        return Some((vec![r.paket(&format!("llama-b{build}-bin-win-vulkan-x64.zip"))?.clone()], "Vulkan".into()));
    };
    let mut pakete = vec![r.paket(&format!("llama-b{build}-bin-win-cuda-{haupt}.{neben}-x64.zip"))?.clone()];
    if laufzeit != Some(haupt) {
        pakete.insert(0, r.paket(&format!("cudart-llama-bin-win-cuda-{haupt}.{neben}-x64.zip"))?.clone());
    }
    Some((pakete, format!("CUDA {haupt}.{neben}")))
}

/// Eine Aenderung an llama.cpp
#[derive(Debug, Clone)]
pub struct Aenderung {
    pub datum: String,
    pub autor: String,
    pub text: String,
}

/// Aenderungen zwischen zwei Fassungen, neueste zuerst
pub fn aenderungen(von: u32, bis: u32) -> Result<Vec<Aenderung>, String> {
    let vergleich = pakete::github(PROJEKT, &format!("compare/b{von}...b{bis}"))?;
    let aenderung = |commit: &serde_json::Value| {
        let info = &commit["commit"];
        let autor = felder::text(&info["author"], "name");
        Aenderung {
            datum: pakete::datum(&info["author"], "date"),
            autor: if autor.is_empty() { "?".into() } else { autor.into() },
            text: felder::text(info, "message").lines().next().unwrap_or("").into(),
        }
    };
    Ok(felder::liste(&vergleich, "commits").iter().rev().map(aenderung).collect())
}

/// Fuer `LlamaControl.exe --update-pruefen`: Pruefung ohne Fenster
pub fn pruefen_text() -> String {
    let lokal = installierter_build();
    let mut t = format!("installiert: {}\n", lokal.map_or("nein".into(), |b| format!("b{b}")));
    let n = match neueste_fassung() {
        Ok(n) => n,
        Err(e) => return t + &format!("Fehler: {e}\n"),
    };
    let dateien: Vec<&str> = n.pakete.iter().map(|p| p.name.as_str()).collect();
    t += &format!("neueste: b{} vom {} ({}: {}, {} MB)\n", n.build, n.datum, n.variante, dateien.join(" + "), n.groesse_mb());
    if let Some(b) = lokal.filter(|b| *b < n.build) {
        t += &match aenderungen(b, n.build) {
            Ok(a) => format!("Änderungen: {} Commits, neueste: {}\n", a.len(), a.first().map_or("", |x| x.text.as_str())),
            Err(e) => format!("Änderungen nicht abrufbar: {e}\n"),
        };
    }
    t
}

// ---------------------------------------------------------------- Installation

/// Alle Pakete der Fassung laden; gibt die Pfade in derselben Reihenfolge zurueck
pub fn herunterladen(f: &Fassung, v: &Vorgang) -> Result<Vec<PathBuf>, String> {
    let laden = |p: &Paket| {
        v.schritt(format!("{} wird geladen …", p.name));
        pakete::holen(p, v)
    };
    f.pakete.iter().map(laden).collect()
}

/// Entpackt die Pakete in den llama.cpp-Ordner; die alte exe bleibt als .alt und kommt nach einem Fehler zurueck
pub fn installieren(pakete: &[PathBuf]) -> Result<(), String> {
    installieren_nach(pakete, &llama_ordner())
}

fn installieren_nach(pakete: &[PathBuf], ziel: &Path) -> Result<(), String> {
    std::fs::create_dir_all(ziel).map_err(|e| format!("{}: {e}", ziel.display()))?;
    let server = ziel.join("llama-server.exe");
    let alt = ziel.join("llama-server.exe.alt");
    let gesichert = server.exists();
    if gesichert {
        std::fs::rename(&server, &alt).map_err(|e| format!("llama-server.exe lässt sich nicht ersetzen: {e}"))?;
    }
    pakete.iter().try_for_each(|p| pakete::zip_entpacken(p, ziel)).inspect_err(|_| {
        if gesichert {
            let _ = std::fs::rename(&alt, &server);
        }
    })
}

// ---------------------------------------------------------------- Alte Archive

/// Build eines Archivs von llama.cpp (llama-b13569-bin-win-….zip)
fn archiv_build(pfad: &Path) -> Option<u32> {
    let (build, rest) = pfad.file_name()?.to_str()?.strip_prefix("llama-b")?.split_once('-')?;
    (rest.starts_with("bin-win-") && rest.ends_with(".zip")).then(|| build.parse().ok())?
}

/// Der naechstaeltere Build, dessen Archiv noch in `updates` liegt: dahin geht es zurueck
pub fn voriger_build(lokal: u32) -> Option<u32> {
    voriger_in(&pakete::ablage(), lokal)
}

fn voriger_in(ordner: &Path, lokal: u32) -> Option<u32> {
    system::dateien_in(ordner).filter_map(|p| archiv_build(&p)).filter(|b| *b < lokal).max()
}

/// Archive anderer Builds loeschen (je rund 230 MB); die genannten bleiben zum Hin- und Zurueckwechseln
pub fn aufraeumen(behalten: &[u32]) {
    aufraeumen_in(&pakete::ablage(), behalten);
}

fn aufraeumen_in(ordner: &Path, behalten: &[u32]) {
    for p in system::dateien_in(ordner) {
        if archiv_build(&p).is_some_and(|b| !behalten.contains(&b)) {
            let _ = std::fs::remove_file(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn zurueck_und_aufraeumen() {
        let ordner = std::env::temp_dir().join(format!("llama_control_archive_{}", std::process::id()));
        std::fs::create_dir_all(&ordner).unwrap();
        let namen = [
            "cudart-llama-bin-win-cuda-13.5-x64.zip",
            "llama-b5-bin-win-cuda-13.5-x64.zip",
            "llama-b7-bin-win-cuda-13.5-x64.zip",
            "llama-b9-bin-win-cuda-13.5-x64.zip",
            "uv-x86_64-pc-windows-msvc.zip",
        ];
        for n in namen {
            std::fs::write(ordner.join(n), "").unwrap();
        }
        assert_eq!(voriger_in(&ordner, 9), Some(7));
        assert_eq!(voriger_in(&ordner, 5), None);
        aufraeumen_in(&ordner, &[9, 7]);
        let mut uebrig: Vec<String> = system::dateien_in(&ordner).map(|p| p.file_name().unwrap().to_string_lossy().into()).collect();
        uebrig.sort();
        assert_eq!(uebrig, [namen[0], namen[2], namen[3], namen[4]]);
        std::fs::remove_dir_all(&ordner).unwrap();
    }

    #[test]
    fn installieren_ersetzt_und_stellt_bei_fehler_wieder_her() {
        let ordner = std::env::temp_dir().join(format!("llama_control_update_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ordner);
        std::fs::create_dir_all(&ordner).unwrap();
        let ziel = ordner.join("neu angelegt");
        let server = ziel.join("llama-server.exe");
        let lesen = |p: &Path| std::fs::read_to_string(p).unwrap();
        let packen = |name: &str, datei: &str, inhalt: &str| {
            let pfad = ordner.join(name);
            let mut w = zip::ZipWriter::new(std::fs::File::create(&pfad).unwrap());
            w.start_file(datei, zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(inhalt.as_bytes()).unwrap();
            w.finish().unwrap();
            pfad
        };
        // Erstinstallation in einen Ordner, den es noch nicht gibt, aus zwei Paketen
        let pakete = [packen("cudart.zip", "cudart64_13.dll", "dll"), packen("llama.zip", "llama-server.exe", "eins")];
        installieren_nach(&pakete, &ziel).unwrap();
        assert_eq!(lesen(&server), "eins");
        assert_eq!(cuda_laufzeit(&ziel), Some(13));
        assert!(!ziel.join("llama-server.exe.alt").exists());

        let zip = packen("llama2.zip", "llama-server.exe", "zwei");
        installieren_nach(std::slice::from_ref(&zip), &ziel).unwrap();
        assert_eq!(lesen(&server), "zwei");
        assert_eq!(lesen(&ziel.join("llama-server.exe.alt")), "eins");

        // beschaedigter Inhalt: die vorhandene Fassung muss danach wieder da sein
        let mut bytes = std::fs::read(&zip).unwrap();
        let i = bytes.windows(3).position(|b| b == b"exe").unwrap() + 3;
        bytes[i] ^= 0xff;
        std::fs::write(&zip, bytes).unwrap();
        assert!(installieren_nach(&[zip], &ziel).is_err());
        assert_eq!(lesen(&server), "zwei");
        std::fs::remove_dir_all(&ordner).unwrap();
    }

    #[test]
    fn namen_in_der_bibliothek() {
        let dflash2 = |inhalt: &[u8]| nennt(inhalt, "--spec-draft-n-max", "dflash.target_feature_tap");
        assert_eq!(dflash2(b"\x01--spec-draft-n-max\0dflash.target_feature_tap\0"), Some(true));
        // aeltere Fassung: kennt den Startbefehl, den Eintrag noch nicht
        assert_eq!(dflash2(b"\x01--spec-draft-n-max\0dflash.target_layers\0"), Some(false));
        // eine ganz andere Datei sagt nichts aus
        assert_eq!(dflash2(b"MZ\0\0dflash.target_layers\0"), None);
        // der Name muss dort enden: „dflash“ ist nicht „dflash2“
        assert_eq!(nennt(b"llama\0dflash2\0", "llama", "dflash"), Some(false));
    }

    #[test]
    fn passende_pakete() {
        let namen = [
            "cudart-llama-bin-win-cuda-12.4-x64.zip",
            "cudart-llama-bin-win-cuda-13.5-x64.zip",
            "llama-b7-bin-win-cuda-12.4-x64.zip",
            "llama-b7-bin-win-cuda-13.5-arm64.zip",
            "llama-b7-bin-win-cuda-13.5-x64.zip",
            "llama-b7-bin-win-vulkan-x64.zip",
        ];
        let r = Release { pakete: namen.map(|n| Paket { name: n.into(), ..Default::default() }).into(), ..Default::default() };
        let waehlen = |treiber, laufzeit| {
            let (p, variante) = pakete_waehlen(&r, 7, treiber, laufzeit).unwrap();
            (p.into_iter().map(|p| p.name).collect::<Vec<_>>(), variante)
        };
        // Erstinstallation braucht die Laufzeit, ein Update nicht
        assert_eq!(waehlen(Some(13), None), (vec![namen[1].into(), namen[4].into()], "CUDA 13.5".into()));
        assert_eq!(waehlen(Some(13), Some(13)).0, [namen[4]]);
        // alter Treiber; keine NVIDIA-Karte; Karte antwortet gerade nicht
        assert_eq!(waehlen(Some(12), None).0, [namen[0], namen[2]]);
        assert_eq!(waehlen(None, None), (vec![namen[5].into()], "Vulkan".into()));
        assert_eq!(waehlen(None, Some(13)).1, "CUDA 13.5");
        assert!(pakete_waehlen(&Release::default(), 7, Some(13), None).is_none());
    }
}
