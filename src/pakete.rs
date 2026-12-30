//! Pakete von GitHub (llama.cpp, audio.cpp, uv, ComfyUI): Releases abfragen, laden, Pruefsumme vergleichen, entpacken.
//! Dazu der Vergleich von Versionsnummern.

use crate::kodierung::hex;
use crate::vorgang::Vorgang;
use crate::{felder, konfig, netz, system};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

// ---------------------------------------------------------------- Releases

/// Eine Datei zum Herunterladen, etwa aus einem GitHub-Release
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Paket {
    pub name: String,
    pub url: String,
    pub groesse: u64,
    /// SHA-256, wie der Anbieter sie nennt
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Release {
    pub tag: String,
    /// JJJJ-MM-TT
    pub datum: String,
    /// Seite zum Nachlesen
    pub seite: String,
    pub pakete: Vec<Paket>,
}

impl Release {
    pub fn lesen(v: &Value) -> Release {
        let paket = |a: &Value| Paket {
            name: felder::text(a, "name").into(),
            url: felder::text(a, "browser_download_url").into(),
            groesse: felder::zahl(a, "size").unwrap_or(0),
            sha256: felder::text(a, "digest").strip_prefix("sha256:").map(str::to_string),
        };
        Release {
            tag: felder::text(v, "tag_name").into(),
            datum: datum(v, "published_at"),
            seite: felder::text(v, "html_url").into(),
            pakete: felder::liste(v, "assets").iter().map(paket).collect(),
        }
    }

    pub fn paket(&self, name: &str) -> Option<&Paket> {
        self.pakete.iter().find(|p| p.name == name)
    }
}

/// Der Tag aus einem Zeitpunkt wie 2026-12-15T13:02:11Z
pub fn datum(v: &Value, feld: &str) -> String {
    felder::text(v, feld).chars().take(10).collect()
}

/// Antwort der GitHub-API fuer ein Projekt
pub fn github(projekt: &str, pfad: &str) -> Result<Value, String> {
    let url = format!("{}/repos/{projekt}/{pfad}", github_adresse());
    netz::json(netz::agent(Duration::from_secs(30)).get(&url).header("Accept", "application/vnd.github+json").call())
}

/// Zum Testen (Debug-Builds) laesst sich mit LLAMA_TEST_GITHUB ein nachgebautes GitHub angeben
fn github_adresse() -> String {
    #[cfg(debug_assertions)]
    if let Ok(adresse) = std::env::var("LLAMA_TEST_GITHUB") {
        return adresse;
    }
    "https://api.github.com".into()
}

pub fn neuestes_release(projekt: &str) -> Result<Release, String> {
    github(projekt, "releases/latest").map(|v| Release::lesen(&v))
}

/// Ist Version `a` neuer als `b`? Vergleicht Zahl fuer Zahl: 1.112 ist neuer als 1.99.
pub fn ist_neuer(a: &str, b: &str) -> bool {
    zahlen(a) > zahlen(b)
}

/// 1.112.3 als Zahlen, zum Sortieren
pub fn zahlen(version: &str) -> Vec<u64> {
    version.split('.').map(|t| t.parse().unwrap_or(0)).collect()
}

// ---------------------------------------------------------------- CUDA

/// Hoechste CUDA-Fassung (13, 5), fuer die das Release ein Paket hat und die der Treiber kann. Die beiden Gruppen in
/// `muster` sind die Zahlen im Paketnamen. Innerhalb einer Hauptversion laufen neuere Fassungen auch mit etwas aelteren
/// Treibern.
pub fn cuda_fassung(r: &Release, muster: &str, treiber: Option<u32>, laufzeit: Option<u32>) -> Option<(u32, u32)> {
    let re = regex::Regex::new(muster).ok()?;
    let versionen = r.pakete.iter().filter_map(|p| re.captures(&p.name)).filter_map(|c| Some((c[1].parse().ok()?, c[2].parse().ok()?)));
    // Antwortet NVML gerade nicht, zaehlt die vorhandene Laufzeit: nie still auf Vulkan wechseln
    let grenze = treiber.or(laufzeit).unwrap_or(0);
    versionen.filter(|(haupt, _): &(u32, u32)| *haupt <= grenze).max()
}

/// Hauptversion der CUDA-Laufzeit (cudart64_13.dll) in diesem Ordner
pub fn cuda_laufzeit(ordner: &Path) -> Option<u32> {
    hoechste_nummer(ordner, r"(?i)^cudart64_(\d+)\.dll$")
}

/// Groesste Zahl, die das Muster in den Dateinamen eines Ordners findet
pub fn hoechste_nummer(ordner: &Path, muster: &str) -> Option<u32> {
    let re = regex::Regex::new(muster).ok()?;
    system::dateien_in(ordner).filter_map(|p| re.captures(p.file_name()?.to_str()?)?[1].parse().ok()).max()
}

// ---------------------------------------------------------------- Laden

/// Hier liegen heruntergeladene Pakete
pub fn ablage() -> PathBuf {
    konfig::daten_ordner().join("updates")
}

/// Laedt alle Pakete einer Fassung; gibt die Pfade in derselben Reihenfolge zurueck
pub fn alle_holen(pakete: &[Paket], v: &Vorgang) -> Result<Vec<PathBuf>, String> {
    let laden = |p: &Paket| {
        v.schritt(format!("{} wird geladen …", p.name));
        holen(p, v)
    };
    pakete.iter().map(laden).collect()
}

/// Laedt das Paket in den Ordner `updates`. Liegt es dort schon unversehrt, wird es genommen.
pub fn holen(p: &Paket, v: &Vorgang) -> Result<PathBuf, String> {
    holen_nach(p, &ablage(), v)
}

/// Wie `holen`, in einen bestimmten Ordner
pub fn holen_nach(p: &Paket, ordner: &Path, v: &Vorgang) -> Result<PathBuf, String> {
    let soll = p.sha256.as_deref().ok_or_else(|| format!("{}: Es gibt keine Prüfsumme, deshalb nicht geladen.", p.name))?;
    let ziel = ordner.join(&p.name);
    if ziel.exists() && pruefsumme(&ziel).is_ok_and(|s| s.eq_ignore_ascii_case(soll)) {
        return Ok(ziel);
    }
    std::fs::create_dir_all(ordner).map_err(|e| e.to_string())?;
    let teil = ordner.join(format!("{}.teil", p.name));
    let ergebnis = herunterladen(p, &teil, v).and_then(|ist| {
        if ist.eq_ignore_ascii_case(soll) {
            return std::fs::rename(&teil, &ziel).map_err(|e| e.to_string());
        }
        Err(format!("{}: Prüfsumme stimmt nicht, die Datei wurde verworfen.", p.name))
    });
    if ergebnis.is_err() {
        let _ = std::fs::remove_file(&teil);
    }
    ergebnis.map(|()| ziel)
}

/// Schreibt die Datei und gibt ihre Pruefsumme zurueck
fn herunterladen(p: &Paket, teil: &Path, v: &Vorgang) -> Result<String, String> {
    // haengt die Verbindung, nicht stundenlang warten: nach einer Minute ohne Daten ist Schluss
    let anfrage = netz::agent(Duration::from_secs(4 * 3600)).get(&p.url).config().timeout_per_read(Some(Duration::from_secs(60))).build();
    let mut r = anfrage.call().map_err(|e| format!("Download fehlgeschlagen: {e}"))?;
    let leser = r.body_mut().with_config().limit(8 * 1024 * 1024 * 1024).reader();
    let mut datei = std::fs::File::create(teil).map_err(|e| e.to_string())?;
    let mut geladen = 0;
    durchlesen(leser, |stueck| {
        geladen += stueck.len() as u64;
        v.fortschritt(geladen, p.groesse);
        datei.write_all(stueck)
    })
    .map_err(|e| format!("Download abgebrochen: {e}"))
}

fn pruefsumme(pfad: &Path) -> Result<String, String> {
    let datei = std::fs::File::open(pfad).map_err(|e| e.to_string())?;
    durchlesen(datei, |_| Ok(())).map_err(|e| e.to_string())
}

/// Liest bis zum Ende, gibt jedes Stueck weiter und zum Schluss die SHA-256-Summe zurueck
fn durchlesen(mut leser: impl Read, mut weiter: impl FnMut(&[u8]) -> std::io::Result<()>) -> std::io::Result<String> {
    let mut summe = Sha256::new();
    let mut puffer = vec![0u8; 256 * 1024];
    loop {
        let n = leser.read(&mut puffer)?;
        if n == 0 {
            return Ok(hex(&summe.finalize()));
        }
        summe.update(&puffer[..n]);
        weiter(&puffer[..n])?;
    }
}

// ---------------------------------------------------------------- Entpacken

/// Entpackt zip-Pakete in den Ordner eines Programms; seine alte exe bleibt als .alt und kommt nach einem Fehler zurueck
pub fn einspielen(pakete: &[PathBuf], ziel: &Path, exe: &str) -> Result<(), String> {
    std::fs::create_dir_all(ziel).map_err(|e| format!("{}: {e}", ziel.display()))?;
    let programm = ziel.join(exe);
    let alt = ziel.join(format!("{exe}.alt"));
    let gesichert = programm.exists();
    if gesichert {
        std::fs::rename(&programm, &alt).map_err(|e| format!("{exe} lässt sich nicht ersetzen: {e}"))?;
    }
    pakete.iter().try_for_each(|p| zip_entpacken(p, ziel)).inspect_err(|_| {
        if gesichert {
            let _ = std::fs::rename(&alt, &programm);
        }
    })
}

pub fn zip_entpacken(zip: &Path, ziel: &Path) -> Result<(), String> {
    let datei = std::fs::File::open(zip).map_err(|e| e.to_string())?;
    zip::ZipArchive::new(datei).map_err(|e| e.to_string())?.extract(ziel).map_err(|e| e.to_string())
}

/// 7z-Archiv entpacken (ComfyUI); Eintraege, die aus dem Zielordner hinausfuehren, werden abgelehnt
pub fn siebenz_entpacken(archiv: &Path, ziel: &Path, v: &Vorgang) -> Result<(), String> {
    let gesamt: u64 = sevenz_rust2::Archive::open(archiv).map_err(|e| e.to_string())?.files.iter().map(|f| f.size()).sum();
    let fertig = std::cell::Cell::new(0u64);
    sevenz_rust2::decompress_file_with_extract_fn(archiv, ziel, |eintrag, leser, pfad| {
        if !sicherer_pfad(Path::new(eintrag.name())) {
            return Err(sevenz_rust2::Error::Other(format!("unzulässiger Pfad im Archiv: {}", eintrag.name()).into()));
        }
        fertig.set(fertig.get() + eintrag.size());
        v.fortschritt(fertig.get(), gesamt);
        sevenz_rust2::default_entry_extract_fn(eintrag, leser, pfad)
    })
    .map_err(|e| e.to_string())
}

fn sicherer_pfad(p: &Path) -> bool {
    p.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn testordner(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("llama_control_{name}_{}", std::process::id()))
    }

    #[test]
    fn release_lesen() {
        let r = Release::lesen(&serde_json::json!({"tag_name": "v1.2", "published_at": "2026-12-15T13:02:11Z", "assets": [
            {"name": "a.zip", "browser_download_url": "https://x/a.zip", "size": 5, "digest": "sha256:ab"},
            {"name": "b.zip", "digest": null},
        ]}));
        assert_eq!((r.tag.as_str(), r.datum.as_str()), ("v1.2", "2026-12-15"));
        let soll = Paket { name: "a.zip".into(), url: "https://x/a.zip".into(), groesse: 5, sha256: Some("ab".into()) };
        assert_eq!(r.paket("a.zip"), Some(&soll));
        let ohne_summe = r.paket("b.zip").unwrap();
        assert!(holen_nach(ohne_summe, Path::new("."), &Vorgang::default()).unwrap_err().contains("keine Prüfsumme"));
    }

    #[test]
    fn versionen_vergleichen() {
        assert!(ist_neuer("1.112.3", "1.99.9"));
        assert!(!ist_neuer("1.112.3", "1.112.3"));
    }

    #[test]
    fn vorhandene_datei_nur_mit_richtiger_pruefsumme() {
        let ordner = testordner("pakete");
        std::fs::create_dir_all(&ordner).unwrap();
        std::fs::write(ordner.join("a.zip"), "abc").unwrap();
        let summe = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(pruefsumme(&ordner.join("a.zip")).unwrap(), summe);
        let v = Vorgang::default();
        let mut p = Paket { name: "a.zip".into(), url: "http://127.0.0.1:1/".into(), groesse: 3, sha256: Some(summe.into()) };
        assert_eq!(holen_nach(&p, &ordner, &v).unwrap(), ordner.join("a.zip"));
        p.sha256 = Some("00".into());
        assert!(holen_nach(&p, &ordner, &v).is_err(), "falsche Summe: neu laden, nicht einfach nehmen");
        std::fs::remove_dir_all(&ordner).unwrap();
    }

    #[test]
    fn herunterladen_mit_pruefung() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/a.bin", server.server_addr().to_ip().unwrap());
        std::thread::spawn(move || {
            for r in server.incoming_requests() {
                let _ = r.respond(tiny_http::Response::from_data(vec![7u8; 700_000]));
            }
        });
        let ordner = testordner("netz");
        let v = Vorgang::default();
        let mut p = Paket { name: "a.bin".into(), url, groesse: 700_000, sha256: Some("00".into()) };
        assert!(holen_nach(&p, &ordner, &v).unwrap_err().contains("Prüfsumme stimmt nicht"));
        assert_eq!(std::fs::read_dir(&ordner).unwrap().count(), 0, "falsche Datei darf nicht liegen bleiben");
        p.sha256 = Some(hex(&Sha256::digest(vec![7u8; 700_000])).to_uppercase());
        let ziel = holen_nach(&p, &ordner, &v).unwrap();
        assert_eq!(std::fs::metadata(ziel).unwrap().len(), 700_000);
        assert_eq!(v.stand().fortschritt, Some((700_000, 700_000)));
        std::fs::remove_dir_all(&ordner).unwrap();
    }

    #[test]
    fn pfade_im_archiv() {
        assert!(sicherer_pfad(Path::new("ComfyUI/main.py")));
        assert!(!sicherer_pfad(Path::new("../x")));
        assert!(!sicherer_pfad(Path::new(r"C:\x")));
        assert!(!sicherer_pfad(Path::new(r"a\..\..\x")));
    }
}
