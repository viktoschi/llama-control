//! modelle.json: die Liste der Sprachmodelle, und die Suche nach neuen GGUF-Dateien.

use super::{Parameter, audio_modelle, daten_pfad, json_laden, json_speichern, modell_ordner};
use crate::analyse::Analyse;
use crate::gguf::Gguf;
use crate::system;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Modell {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub datei: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mmproj: Option<String>,
    #[serde(default = "std_kontext")]
    pub kontext: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub beschreibung: String,
    /// gemessener oder bekannter KV-Bedarf (KiB je Token bei q8_0); sonst aus dem GGUF geschaetzt
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kv_kib_je_token: Option<f64>,
    /// weitere Engram-Dateien ausserhalb des Modellordners (z. B. die eines verwandten Modells)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub engram_dateien: Vec<String>,
    /// Name in LiteLLM/OpenCode; leer = lokal/<Anzeigename>
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub litellm_name: Option<String>,
    /// false = nicht in LiteLLM/OpenCode anbieten
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub litellm: Option<bool>,
    /// Faehigkeiten fuer LiteLLM/OpenCode; leer = aus dem Chat-Template der GGUF
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub werkzeuge: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub denken: Option<bool>,
    /// Sampling-Empfehlung des Herstellers (mit Denken); Startwert neuer Profile
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sampling: Option<Empfehlung>,
}

impl Modell {
    pub fn anzeige(&self) -> &str {
        if self.name.is_empty() { &self.id } else { &self.name }
    }

    /// Ist die Datei (noch) da?
    pub fn vorhanden(&self) -> bool {
        Path::new(&self.datei).exists()
    }
}

fn std_kontext() -> u32 {
    32768
}

/// Sampling-Empfehlung eines Modells (in modelle.json unter "sampling")
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Empfehlung {
    pub temp: f32,
    pub top_p: f32,
    pub top_k: i32,
    pub min_p: f32,
    #[serde(default)]
    pub presence_penalty: f32,
    #[serde(default = "eins")]
    pub repeat_penalty: f32,
}

fn eins() -> f32 {
    1.0
}

impl Empfehlung {
    pub fn anwenden(&self, q: &mut Parameter) {
        q.temp = self.temp;
        q.top_p = self.top_p;
        q.top_k = self.top_k;
        q.min_p = self.min_p;
        q.presence_penalty = self.presence_penalty;
        q.repeat_penalty = self.repeat_penalty;
    }

    pub fn kurz(&self) -> String {
        format!("Temperatur {} · Top-P {} · Top-K {} · Min-P {}", self.temp, self.top_p, self.top_k, self.min_p)
    }
}

// ---------------------------------------------------------------- Datei

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModellDatei {
    #[serde(default = "std_api_port")]
    pub api_port: u16,
    #[serde(default)]
    pub modelle: Vec<Modell>,
}

fn std_api_port() -> u16 {
    8099
}

pub fn modelle_laden() -> ModellDatei {
    json_laden(&daten_pfad("modelle.json")).unwrap_or(ModellDatei { api_port: std_api_port(), modelle: Vec::new() })
}

pub fn modelle_speichern(d: &ModellDatei) -> Result<(), String> {
    json_speichern(&daten_pfad("modelle.json"), d)
}

pub fn modell_finden(id: &str) -> Result<Modell, String> {
    modelle_laden().modelle.into_iter().find(|m| m.id == id).ok_or_else(|| format!("Unbekanntes Modell: {id}"))
}

// ---------------------------------------------------------------- Neue Modelle

/// GGUF-Dateien unter der Modellwurzel, die noch nicht in der Liste stehen
pub fn bibliothek_durchsuchen(bekannt: &[Modell]) -> Vec<PathBuf> {
    let bekannte: Vec<String> = bekannt.iter().map(|m| m.datei.to_lowercase()).collect();
    // von einem geteilten Modell zaehlt nur die erste Datei
    let folgeteil = regex::Regex::new(r"-0000[2-9]-of-\d{5}\.gguf$").unwrap();
    let ordner = modell_ordner();
    // was dort fuer audio.cpp und andere Tonprogramme liegt, chattet nicht
    let ton = Some(audio_modelle()).filter(|t| *t != ordner && t.starts_with(&ordner));
    let mut gefunden = system::dateien_unter(&ordner);
    gefunden.retain(|p| {
        let name = system::name_klein(p);
        name.ends_with(".gguf")
            && !ton.as_ref().is_some_and(|t| p.starts_with(t))
            && !name.contains("mmproj")
            && !name.contains("engram")
            && !folgeteil.is_match(&name)
            && !bekannte.contains(&p.to_string_lossy().to_lowercase())
            && Gguf::einzeln(p).is_ok_and(|g| g.ist_sprachmodell())
    });
    gefunden.sort();
    gefunden
}

/// Neues Modell aus einer GGUF-Datei: id aus dem Dateinamen, mmproj im selben Ordner, Sampling vom Hersteller
pub fn modell_aus_datei(pfad: &Path, vorhandene: &[Modell]) -> Modell {
    let stamm = pfad.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let name = regex::Regex::new(r"-00001-of-\d{5}$").unwrap().replace(&stamm, "").into_owned();
    let mmproj = bildteil_in(pfad.parent().unwrap_or(Path::new(".")));
    let mut m = Modell {
        id: freie_id(&name.to_lowercase().replace([' ', '.'], "-"), vorhandene),
        name,
        datei: pfad.to_string_lossy().into_owned(),
        mmproj: mmproj.map(|p| p.to_string_lossy().into_owned()),
        kontext: std_kontext(),
        ..Modell::default()
    };
    if let Ok(a) = Analyse::lesen(&m) {
        if a.kontext_max > 0 {
            m.kontext = m.kontext.min(a.kontext_max);
        }
        m.sampling = a.empfehlung;
    }
    m
}

/// Datei, mit der ein Modell in diesem Ordner Bilder versteht (mmproj)
pub fn bildteil_in(ordner: &Path) -> Option<PathBuf> {
    system::dateien_in(ordner).find(|p| system::name_klein(p).contains("mmproj") && system::name_klein(p).ends_with(".gguf"))
}

/// Ordner fuer neu geladene Modelle: neben den vorhandenen, wenn die in einem Unterordner des Modellordners liegen
pub fn ablage_fuer_neue(vorhandene: &[Modell]) -> PathBuf {
    let wurzel = modell_ordner();
    let mut anzahl: BTreeMap<&Path, usize> = BTreeMap::new();
    // jedes Modell hat meist seinen eigenen Ordner, gesucht ist der darueber
    for m in vorhandene {
        if let Some(o) = Path::new(&m.datei).parent().and_then(Path::parent).filter(|o| o.starts_with(&wurzel)) {
            *anzahl.entry(o).or_default() += 1;
        }
    }
    anzahl.into_iter().max_by_key(|(_, n)| *n).map_or(wurzel.clone(), |(o, _)| o.to_path_buf())
}

/// Gleicher Dateiname in zwei Ordnern: die zweite id bekommt eine Nummer
fn freie_id(basis: &str, vorhandene: &[Modell]) -> String {
    let frei = |id: &String| !vorhandene.iter().any(|m| m.id == *id);
    let nummeriert = (2..).map(|n| format!("{basis}-{n}"));
    std::iter::once(basis.to_string()).chain(nummeriert).find(frei).unwrap_or_default()
}

// ---------------------------------------------------------------- Verschobene Modelle

/// Wurden Modelldateien im Modellordner verschoben, zieht ihr Eintrag mit; Name, Profile und Messwerte bleiben.
/// Gibt die Namen der umgezogenen Modelle zurueck.
pub fn verschobene_nachziehen(modelle: &mut Vec<Modell>) -> Vec<String> {
    if modelle.iter().all(Modell::vorhanden) {
        return Vec::new();
    }
    let mut dateien = system::dateien_unter(&modell_ordner());
    // auch „…gguf_file“, so heissen ausgelagerte Engram-Dateien
    dateien.retain(|p| system::name_klein(p).contains(".gguf"));
    nachziehen(modelle, &dateien)
}

fn nachziehen(modelle: &mut Vec<Modell>, dateien: &[PathBuf]) -> Vec<String> {
    let mut umgezogen = Vec::new();
    let fehlende: Vec<String> = modelle.iter().filter(|m| !m.vorhanden()).map(|m| m.id.clone()).collect();
    for id in fehlende {
        let Some(i) = modelle.iter().position(|m| m.id == id) else { continue };
        let alt = PathBuf::from(&modelle[i].datei);
        let Some(neu) = neuer_platz(&alt, dateien) else { continue };
        // Zusatzdateien sind meist mit umgezogen: neben das Modell oder in einen eigenen Ordner
        let mitziehen = |datei: &mut String| {
            let p = PathBuf::from(&*datei);
            if p.exists() {
                return;
            }
            let daneben = p.file_name().map(|n| neu.with_file_name(n)).filter(|p| p.exists());
            if let Some(da) = neuer_platz(&p, dateien).cloned().or(daneben) {
                *datei = da.to_string_lossy().into_owned();
            }
        };
        let m = &mut modelle[i];
        m.mmproj.iter_mut().chain(&mut m.engram_dateien).for_each(mitziehen);
        m.datei = neu.to_string_lossy().into_owned();
        // Steht dieselbe Datei mehrmals in der Liste, bleibt der aeltere Eintrag: An ihm haengen Profile und Messwerte
        let name = m.anzeige().to_string();
        let mut gesehen = false;
        modelle.retain(|m| !gleicher_pfad(Path::new(&m.datei), neu) || !std::mem::replace(&mut gesehen, true));
        if modelle.iter().any(|m| m.id == id) {
            umgezogen.push(name);
        }
    }
    umgezogen
}

/// Gleichnamige Datei, deren Ordner am besten passen; None, wenn es keine oder mehrere gleich gute gibt
fn neuer_platz<'a>(alt: &Path, dateien: &'a [PathBuf]) -> Option<&'a PathBuf> {
    // „model.gguf“ oder „mmproj-F16.gguf“ heisst vieles, da muss auch der Ordner stimmen
    let allerweltsname = ["model", "ggml-model", "mmproj"].iter().any(|n| system::name_klein(alt).starts_with(n));
    let mindestens = if allerweltsname { 2 } else { 1 };
    let passend = |p: &&PathBuf| gleiche_enden(alt, p) >= mindestens;
    let beste = dateien.iter().filter(passend).map(|p| gleiche_enden(alt, p)).max()?;
    let mut kandidaten = dateien.iter().filter(|p| gleiche_enden(alt, p) == beste);
    kandidaten.next().filter(|_| kandidaten.next().is_none())
}

/// Wie viele Teile am Ende zweier Pfade gleich sind: 1 = nur der Dateiname, 2 = auch sein Ordner ...
fn gleiche_enden(a: &Path, b: &Path) -> usize {
    let teile = |p: &Path| p.components().rev().map(|t| t.as_os_str().to_string_lossy().to_lowercase()).collect::<Vec<_>>();
    teile(a).iter().zip(&teile(b)).take_while(|(a, b)| a == b).count()
}

fn gleicher_pfad(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eintraege_folgen_verschobenen_dateien() {
        let wurzel = std::env::temp_dir().join(format!("llama_control_umzug_{}", std::process::id()));
        let datei = |p: &str| {
            let p = wurzel.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, "x").unwrap();
            p
        };
        let text = |p: &str| wurzel.join(p).to_string_lossy().into_owned();
        let m = |id: &str, pfad: &str| Modell { id: id.into(), datei: text(pfad), ..Default::default() };
        // aus „alt/firma/…“ wurde „neu/…“
        let dateien = [
            datei("neu/q/gross.gguf"),
            datei("neu/a/model.gguf"),
            datei("neu/x/zwei.gguf"),
            datei("neu/y/zwei.gguf"),
            datei("neu/p/mmproj.gguf"),
        ];
        let mut liste = vec![
            Modell { mmproj: Some(text("alt/firma/p/mmproj.gguf")), name: "Mein Name".into(), ..m("gross", "alt/firma/q/gross.gguf") },
            m("weg", "alt/b/model.gguf"),
            m("mehrdeutig", "alt/z/zwei.gguf"),
            m("gross-2", "neu/q/gross.gguf"),
            m("gross-3", "zwischendurch/q/gross.gguf"),
        ];
        assert_eq!(nachziehen(&mut liste, &dateien), ["Mein Name"]);
        let ids: Vec<&str> = liste.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["gross", "weg", "mehrdeutig"], "die doppelten Eintraege sind weg, der aelteste bleibt");
        assert_eq!(PathBuf::from(&liste[0].datei), dateien[0]);
        assert_eq!(PathBuf::from(liste[0].mmproj.as_ref().unwrap()), wurzel.join("neu").join("p").join("mmproj.gguf"));
        assert!(!liste[1].vorhanden() && !liste[2].vorhanden(), "unklare Faelle bleiben, wie sie sind");
        std::fs::remove_dir_all(wurzel).unwrap();
    }

    #[test]
    fn ids_sind_eindeutig() {
        let m = |id: &str| Modell { id: id.into(), ..Default::default() };
        assert_eq!(freie_id("a", &[]), "a");
        assert_eq!(freie_id("a", &[m("a"), m("a-2")]), "a-3");
    }
}
