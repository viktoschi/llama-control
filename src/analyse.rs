//! Was der GGUF-Kopf ueber ein Modell verraet: Gewichte, Experten, Kontext, Bedarf des KV-Cache,
//! Engram-Tabellen und Faehigkeiten. Gilt fuer jedes Modell, nichts ist auf eines zugeschnitten.

use crate::gguf::{Gguf, Tensor, Wert, typ_name};
use crate::konfig::{Empfehlung, Modell, Parameter};
use crate::speicher::{self, MIB};
use crate::{system, threads};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::SystemTime;

#[derive(Debug, Clone, Default)]
pub struct Analyse {
    pub architektur: String,
    /// Quantisierung, die den groessten Teil des Modells ausmacht
    pub haupt_typ: String,
    pub dateien: Vec<PathBuf>,
    /// Gewichte ausser Experten und Engram
    pub dicht_mib: f64,
    pub experten_mib: f64,
    /// eingebaute Engram-Tabelle
    pub ple_mib: f64,
    pub ple_typ: String,
    /// die eingebaute und alle Engram-Dateien neben dem Modell
    pub engramme: Vec<EngramFassung>,
    /// Bildteil (mmproj)
    pub mmproj_mib: f64,
    pub hat_mtp: bool,
    /// Gewichte des MTP-Teils, oben mitgezaehlt; geladen werden sie nur mit MTP
    pub mtp: Gewichte,
    /// sein KV-Cache: KiB je Token
    pub mtp_kv_kib: f64,
    /// Datei neben dem Modell, die ihm die naechsten Woerter vorschlaegt
    pub dflash: Option<Zusatzmodell>,
    pub schichten: u32,
    /// Schichten mit KV-Cache, ohne den MTP-Teil; die uebrigen sind rekurrent
    pub attn_schichten: u32,
    pub kontext_max: u32,
    /// KV-Cache: geschaetzte KiB je Token bei q8_0
    pub kv_kib_q8: f64,
    /// dasselbe fuer Schichten, die nur ein Fenster von `fenster` Token sehen (Sliding Window)
    pub kv_swa_kib_q8: f64,
    pub fenster: u32,
    /// laut Chat-Template
    pub faehigkeiten: Faehigkeiten,
    /// Sampling-Werte, die der Hersteller in die Datei geschrieben hat
    pub empfehlung: Option<Empfehlung>,
}

impl Analyse {
    /// Liest den Kopf der Modelldateien (unter 0,1 s)
    pub fn lesen(modell: &Modell) -> Result<Analyse, String> {
        let g = Gguf::lesen(Path::new(&modell.datei))?;
        let mut a = Analyse::aus_kopf(&g);
        a.mmproj_mib = modell.mmproj.as_ref().map_or(0.0, |m| speicher::von_datei(Path::new(m)));
        a.engramme = engramme_finden(modell, &a);
        a.dflash = zusatz_finden(modell, &g);
        Ok(a)
    }

    /// Was allein im Kopf steht, ohne die Dateien daneben
    pub fn aus_kopf(g: &Gguf) -> Analyse {
        let ganz = |name: &str| g.arch_zahl(name).unwrap_or(0.0) as u32;
        let mut a = Analyse {
            architektur: g.architektur().to_string(),
            dateien: g.dateien.clone(),
            schichten: ganz("block_count"),
            kontext_max: ganz("context_length"),
            fenster: ganz("attention.sliding_window"),
            hat_mtp: ganz("nextn_predict_layers") > 0,
            faehigkeiten: Faehigkeiten::aus_vorlage(g.meta.get("tokenizer.chat_template").and_then(Wert::text).unwrap_or("")),
            empfehlung: empfehlung(g),
            ..Analyse::default()
        };
        // der MTP-Teil sind die letzten Schichten
        let mtp_ab = a.schichten.saturating_sub(ganz("nextn_predict_layers"));
        a.gewichte_setzen(Gewichte::zaehlen(&g.tensoren));
        a.mtp = Gewichte::zaehlen(g.tensoren.iter().filter(|t| t.schicht().is_some_and(|n| n >= mtp_ab)));
        a.typen_bestimmen(g);
        a.kv_schaetzen(g, mtp_ab);
        a
    }

    /// Dasselbe Modell in einer anderen Quantisierung: Der MTP-Teil waechst mit
    pub fn gewichte_setzen(&mut self, g: Gewichte) {
        let mal = |neu: f64, alt: f64| if alt > 0.0 { neu / alt } else { 1.0 };
        self.mtp.dicht *= mal(g.dicht, self.dicht_mib);
        self.mtp.experten *= mal(g.experten, self.experten_mib);
        (self.dicht_mib, self.experten_mib, self.ple_mib) = (g.dicht, g.experten, g.engram);
    }

    pub fn gewichte_mib(&self) -> f64 {
        self.dicht_mib + self.experten_mib
    }

    pub fn ist_moe(&self) -> bool {
        self.experten_mib > 0.0
    }

    /// Quantisierung der Engram-Tabelle und die, die den groessten Teil der uebrigen Gewichte ausmacht
    fn typen_bestimmen(&mut self, g: &Gguf) {
        let mut je_typ: BTreeMap<u32, u64> = BTreeMap::new();
        for t in &g.tensoren {
            if t.ist_engram() {
                self.ple_typ = typ_name(t.typ).to_string();
            } else if t.ist_experte() || t.name.starts_with("blk.") {
                *je_typ.entry(t.typ).or_default() += t.bytes;
            }
        }
        if let Some((typ, _)) = je_typ.iter().max_by_key(|(_, bytes)| **bytes) {
            self.haupt_typ = typ_name(*typ).to_string();
        }
    }

    /// KV-Cache je Token: Koepfe mal Laenge von Schluessel und Wert, ueber alle Schichten mit Attention.
    /// Die Schichten ab `mtp_ab` gehoeren zum MTP-Teil, der seinen eigenen hat.
    fn kv_schaetzen(&mut self, g: &Gguf, mtp_ab: u32) {
        let zahl = |name: &str| g.arch_zahl(name);
        let mut attn: BTreeSet<u32> =
            g.tensoren.iter().filter(|t| t.name.ends_with(".attn_k.weight")).filter_map(Tensor::schicht).collect();
        if attn.is_empty() {
            attn = (0..self.schichten).collect();
        }
        let mtp = attn.split_off(&mtp_ab);
        self.attn_schichten = attn.len() as u32;

        let koepfe = zahl("attention.head_count").unwrap_or(1.0).max(1.0);
        let kv_koepfe = zahl("attention.head_count_kv").unwrap_or(koepfe);
        let breite = zahl("embedding_length").unwrap_or(4096.0);
        let k = zahl("attention.key_length").unwrap_or(breite / koepfe);
        let v = zahl("attention.value_length").unwrap_or(k);
        let k_fenster = zahl("attention.key_length_swa").unwrap_or(k);
        let v_fenster = zahl("attention.value_length_swa").unwrap_or(v);
        // Schleifen-Modelle (Inkling): Schichten [start, ende) laufen mehrmals
        let schleife = zahl("loop.start").unwrap_or(0.0) as u32..zahl("loop.end").unwrap_or(0.0) as u32;
        let durchlaeufe = zahl("loop.count").unwrap_or(1.0).max(1.0);

        // q8_0: 34 Byte je 32 Werte
        let (mut global, mut lokal) = (0.0, 0.0);
        for &n in &attn {
            let mal = if schleife.contains(&n) { durchlaeufe } else { 1.0 };
            if self.sieht_nur_fenster(g, n) {
                lokal += mal * kv_koepfe * (k_fenster + v_fenster) * 34.0 / 32.0;
            } else {
                global += mal * kv_koepfe * (k + v) * 34.0 / 32.0;
            }
        }
        self.kv_kib_q8 = global / 1024.0;
        self.kv_swa_kib_q8 = lokal / 1024.0;
        self.mtp_kv_kib = mtp.len() as f64 * kv_koepfe * (k + v) * 34.0 / 32.0 / 1024.0 * F16_ZU_Q8;
    }

    /// Sliding Window: Muster je Schicht (1 = lokal) oder bei Gemma 3 fest 5 lokal : 1 global
    fn sieht_nur_fenster(&self, g: &Gguf, schicht: u32) -> bool {
        if self.fenster == 0 {
            return false;
        }
        match g.arch_wert("attention.sliding_window_pattern") {
            Some(Wert::Liste(muster)) => muster.get(schicht as usize).is_some_and(Wert::ja),
            _ => self.architektur.starts_with("gemma3") && schicht % 6 != 5,
        }
    }
}

/// Vorhersagen legen ihren KV-Cache in f16 an: 64 statt 34 Byte je 32 Werte
const F16_ZU_Q8: f64 = 64.0 / 34.0;

/// Wie schwer die Teile eines Modells sind (MiB)
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Gewichte {
    /// ausser Experten und Engram
    pub dicht: f64,
    pub experten: f64,
    /// eingebaute Engram-Tabelle
    pub engram: f64,
}

impl Gewichte {
    pub fn zaehlen<'a>(tensoren: impl IntoIterator<Item = &'a Tensor>) -> Gewichte {
        let mut g = Gewichte::default();
        for t in tensoren {
            let teil = if t.ist_engram() {
                &mut g.engram
            } else if t.ist_experte() {
                &mut g.experten
            } else {
                &mut g.dicht
            };
            *teil += t.bytes as f64 / MIB;
        }
        g
    }

    /// Dieselbe Aufteilung bei einer anderen Gesamtgroesse
    pub fn bei(self, mib: f64) -> Gewichte {
        let mal = mib / (self.dicht + self.experten + self.engram).max(1e-9);
        Gewichte { dicht: self.dicht * mal, experten: self.experten * mal, engram: self.engram * mal }
    }

    pub fn plus(self, b: Gewichte) -> Gewichte {
        Gewichte { dicht: self.dicht + b.dicht, experten: self.experten + b.experten, engram: self.engram + b.engram }
    }
}

/// Nicht jeder Hersteller nennt alle Werte; was fehlt, bleibt bei der Vorgabe von llama.cpp
fn empfehlung(g: &Gguf) -> Option<Empfehlung> {
    let wert = |name: &str| g.meta.get(&format!("general.sampling.{name}")).and_then(Wert::zahl).map(|z| z as f32);
    let werte = ["temp", "top_p", "top_k", "min_p", "penalty_repeat"].map(wert);
    werte.iter().any(Option::is_some).then(|| {
        let v = Parameter::default();
        let [temp, top_p, top_k, min_p, repeat] = werte;
        Empfehlung {
            temp: temp.unwrap_or(v.temp),
            top_p: top_p.unwrap_or(v.top_p),
            top_k: top_k.map_or(v.top_k, |k| k as i32),
            min_p: min_p.unwrap_or(v.min_p),
            presence_penalty: v.presence_penalty,
            repeat_penalty: repeat.unwrap_or(v.repeat_penalty),
        }
    })
}

// ---------------------------------------------------------------- Engram

/// Eine Fassung der Engram-Tabelle: im Modell oder als eigene Datei
#[derive(Debug, Clone, PartialEq)]
pub struct EngramFassung {
    /// "eingebaut" oder Dateipfad
    pub schluessel: String,
    pub typ: String,
    pub mib: f64,
    pub pfad: Option<PathBuf>,
}

impl EngramFassung {
    pub fn titel(&self) -> String {
        match &self.pfad {
            None => format!("{} (im Modell)", self.typ),
            Some(p) => format!("{} · {}", self.typ, p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()),
        }
    }

    /// KLD laut Unsloth (Qwen4, gemessen mit UD-Q4_K_XL) – nur als Anhaltspunkt
    pub fn kld(&self) -> Option<f64> {
        match self.typ.as_str() {
            "IQ4_NL" => Some(0.0375),
            "Q5_1" => Some(0.0358),
            "Q8_0" | "BF16" | "F16" => Some(0.0352),
            _ => None,
        }
    }
}

/// Dateien im Ordner des Modells und in diesem Unterordner
fn daneben(modell: &Modell, unterordner: &str) -> impl Iterator<Item = PathBuf> + use<> {
    let ordner = Path::new(&modell.datei).parent().unwrap_or(Path::new("."));
    [ordner.to_path_buf(), ordner.join(unterordner)].into_iter().flat_map(|o| system::dateien_in(&o))
}

/// Zusatzdateien neben einem Modell mit Groesse und Zeit. Aendert sich daran etwas, stimmt seine Analyse nicht mehr.
pub type Beilagen = Vec<(PathBuf, u64, Option<SystemTime>)>;

pub fn beilagen(modell: &Modell) -> Beilagen {
    let engram = daneben(modell, "engram").filter(|p| heisst_engram(p));
    let dateien = engram.chain(daneben(modell, "dflash").filter(|p| heisst_dflash(p)));
    dateien.filter_map(|p| p.metadata().ok().map(|m| (p, m.len(), m.modified().ok()))).collect()
}

/// Die eingebaute Tabelle und Dateien im Modellordner, in `engram` darunter und aus modelle.json
fn engramme_finden(modell: &Modell, a: &Analyse) -> Vec<EngramFassung> {
    let mut liste = Vec::new();
    if a.ple_mib > 0.0 {
        liste.push(EngramFassung { schluessel: "eingebaut".into(), typ: a.ple_typ.clone(), mib: a.ple_mib, pfad: None });
    }
    let mut kandidaten: Vec<PathBuf> = daneben(modell, "engram").filter(|p| heisst_engram(p)).collect();
    for p in modell.engram_dateien.iter().map(PathBuf::from) {
        if p.exists() && !kandidaten.contains(&p) {
            kandidaten.push(p);
        }
    }
    for p in kandidaten.into_iter().filter(|p| !a.dateien.contains(p)) {
        let Ok(g) = Gguf::einzeln(&p) else { continue };
        if let [t] = &g.tensoren[..]
            && t.ist_engram()
        {
            liste.push(EngramFassung {
                schluessel: p.to_string_lossy().into_owned(),
                typ: typ_name(t.typ).to_string(),
                mib: t.bytes as f64 / MIB,
                pfad: Some(p),
            });
        }
    }
    liste
}

fn heisst_engram(pfad: &Path) -> bool {
    let name = system::name_klein(pfad);
    name.ends_with(".gguf_file") || (name.contains("engram") && name.ends_with(".gguf"))
}

/// Die gewuenschte Fassung: "auto" nimmt die genaueste, also die groesste
pub fn engram_waehlen<'a>(liste: &'a [EngramFassung], wunsch: &str) -> Option<&'a EngramFassung> {
    if wunsch == "auto" {
        return liste.iter().max_by(|a, b| a.mib.total_cmp(&b.mib));
    }
    liste.iter().find(|f| f.schluessel == wunsch).or(liste.first())
}

// ---------------------------------------------------------------- Zusatzmodell

/// So viele Token liest das Zusatzmodell auf einmal. Mehr macht es nicht schneller, kostet aber Grafikspeicher
/// (1024 statt 256 bei Qwen4: ein halbes GB).
pub const ZUSATZ_UBATCH: u32 = 256;

/// Kleines Modell in einer eigenen Datei, das dem grossen die naechsten Woerter vorschlaegt (DFlash)
#[derive(Debug, Clone, PartialEq)]
pub struct Zusatzmodell {
    pub pfad: PathBuf,
    pub name: &'static str,
    /// mehr Woerter auf einmal kann es nicht vorschlagen
    pub hoechstens: u32,
    pub mib: f64,
    /// KV-Cache: fester Anteil in MiB und KiB je Token
    pub kv_mib: f64,
    pub kv_kib: f64,
    /// eine Fassung, die oft falsch raet
    pub veraltet: bool,
}

impl Zusatzmodell {
    /// None, wenn es zu einem anderen Modell gehoert: Mit fremder Breite oder fremdem Vokabular startet llama-server nicht
    fn lesen(pfad: PathBuf, ziel: &Gguf) -> Option<Zusatzmodell> {
        let g = Gguf::einzeln(&pfad).ok()?;
        // bei diesen Schichten liest es mit
        let Some(Wert::Liste(schichten)) = g.arch_wert("target_layers") else { return None };
        let passt = g.architektur() == "dflash"
            && g.arch_zahl("embedding_length") == ziel.arch_zahl("embedding_length")
            && schichten.iter().all(|s| s.zahl() < ziel.arch_zahl("block_count"))
            && g.token_anzahl().abs_diff(ziel.token_anzahl()) <= 128;
        passt.then(|| {
            let a = Analyse::aus_kopf(&g);
            Zusatzmodell {
                pfad,
                name: if g.arch_wert("selector_rank").is_some() { "DFlash2" } else { "DFlash" },
                hoechstens: (g.arch_zahl("block_size").unwrap_or(16.0) as u32).saturating_sub(1).max(1),
                mib: a.gewichte_mib(),
                kv_mib: a.kv_swa_kib_q8 * F16_ZU_Q8 * (a.fenster + ZUSATZ_UBATCH) as f64 / 1024.0,
                kv_kib: a.kv_kib_q8 * F16_ZU_Q8,
                // Fuer Qwen4 muss die Datei sagen, an welcher Stelle sie mitliest. Vor Mitte Dezember 2026 umgewandelten
                // fehlt das (llama.cpp #33695): Dann stimmt nur jedes dritte Wort, und MTP ist schneller.
                veraltet: ziel.architektur() == "qwen4exp" && g.arch_wert("target_feature_tap").is_none(),
            }
        })
    }
}

/// Sucht im Modellordner und in `dflash` darunter; von mehreren gilt die genaueste, eine veraltete nur zur Not
fn zusatz_finden(modell: &Modell, ziel: &Gguf) -> Option<Zusatzmodell> {
    let gefunden = daneben(modell, "dflash").filter(|p| heisst_dflash(p)).filter_map(|p| Zusatzmodell::lesen(p, ziel));
    gefunden.max_by(|a, b| b.veraltet.cmp(&a.veraltet).then(a.mib.total_cmp(&b.mib)))
}

fn heisst_dflash(pfad: &Path) -> bool {
    let name = system::name_klein(pfad);
    name.contains("dflash") && name.ends_with(".gguf")
}

// ---------------------------------------------------------------- Faehigkeiten

/// Was ein Modell ausser Text kann
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Faehigkeiten {
    /// Werkzeugaufrufe (Tools)
    pub werkzeuge: bool,
    /// Denken vor der Antwort (Reasoning)
    pub denken: bool,
}

impl Faehigkeiten {
    fn aus_vorlage(vorlage: &str) -> Faehigkeiten {
        let nennt = |woerter: &[&str]| woerter.iter().any(|w| vorlage.contains(w));
        Faehigkeiten {
            werkzeuge: nennt(&["tools", "tool_call"]),
            denken: nennt(&["<think>", "reasoning_content", "enable_thinking", "<|channel|>"]),
        }
    }
}

/// je Modell-id aus der GGUF, einmal gelesen
static GELESEN: LazyLock<Mutex<HashMap<String, Faehigkeiten>>> = LazyLock::new(Default::default);

/// Faehigkeiten eines Modells: Angaben in modelle.json gehen vor dem Chat-Template der GGUF
pub fn faehigkeiten(m: &Modell) -> Faehigkeiten {
    let gguf = faehigkeiten_gguf(&m.id).unwrap_or_else(|| match Analyse::lesen(m) {
        Ok(a) => {
            threads::sperren(&GELESEN).insert(m.id.clone(), a.faehigkeiten);
            a.faehigkeiten
        }
        // nicht merken: nach dem Download neu lesen
        Err(_) => Faehigkeiten::default(),
    });
    Faehigkeiten { werkzeuge: m.werkzeuge.unwrap_or(gguf.werkzeuge), denken: m.denken.unwrap_or(gguf.denken) }
}

/// Was die GGUF sagt, nur aus dem Zwischenspeicher (fuer das Fenster)
pub fn faehigkeiten_gguf(id: &str) -> Option<Faehigkeiten> {
    threads::sperren(&GELESEN).get(id).copied()
}

pub fn faehigkeiten_vergessen() {
    threads::sperren(&GELESEN).clear();
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::gguf::tests::{beispiel, dflash};

    /// DFlash2 fuer Qwen4 in Q8_0
    pub fn zusatz() -> Zusatzmodell {
        Zusatzmodell { pfad: "dflash2.gguf".into(), name: "DFlash2", hoechstens: 7, mib: 400.7, kv_mib: 11.0, kv_kib: 0.0, veraltet: false }
    }

    #[test]
    fn zusatzmodell_neben_dem_modell() {
        let ordner = std::env::temp_dir().join(format!("llama_control_zusatz_{}", std::process::id()));
        std::fs::create_dir_all(ordner.join("dflash")).unwrap();
        let datei = |name: &str| ordner.join(name);
        std::fs::write(datei("modell.gguf"), beispiel()).unwrap();
        let modell = Modell { datei: datei("modell.gguf").to_string_lossy().into(), ..Default::default() };
        let gefunden = || Analyse::lesen(&modell).unwrap().dflash;
        assert_eq!(gefunden(), None);

        // falsche Breite, falsches Vokabular, zu viele Schichten: gehoert zu einem anderen Modell
        for (i, fremd) in [dflash(2048, 300, 1), dflash(4096, 900, 1), dflash(4096, 300, 2)].into_iter().enumerate() {
            std::fs::write(datei(&format!("DFlash-fremd-{i}.gguf")), fremd).unwrap();
        }
        std::fs::write(datei("passt.gguf"), dflash(4096, 300, 1)).unwrap();
        std::fs::write(datei("dflash.gguf.original"), dflash(4096, 300, 1)).unwrap();
        assert_eq!(gefunden(), None, "der Name muss es sagen");

        let pfad = datei("dflash").join("abc-DFlash2-Q8_0.gguf");
        std::fs::write(&pfad, dflash(4096, 300, 1)).unwrap();
        let z = gefunden().unwrap();
        assert_eq!((z.pfad, z.name, z.hoechstens, z.veraltet), (pfad, "DFlash2", 7, false));
        assert!(z.mib > 0.0 && z.kv_kib > 0.0);
        std::fs::remove_dir_all(&ordner).unwrap();
    }

    #[test]
    fn mtp_teil_getrennt_gezaehlt() {
        let mut g = Gguf::default();
        g.meta.insert("general.architecture".into(), Wert::Text("abc".into()));
        let zahlen = [("block_count", 3.0), ("nextn_predict_layers", 1.0), ("attention.head_count", 4.0), ("attention.head_count_kv", 2.0)];
        for (name, wert) in zahlen.into_iter().chain([("attention.key_length", 256.0)]) {
            g.meta.insert(format!("abc.{name}"), Wert::Zahl(wert));
        }
        let t = |name: &str, mib: u64| Tensor { name: name.into(), typ: 0, bytes: mib << 20 };
        g.tensoren =
            [0, 2].iter().flat_map(|n| [t(&format!("blk.{n}.attn_k.weight"), 10), t(&format!("blk.{n}.ffn_up_exps.weight"), 30)]).collect();
        let mut a = Analyse::aus_kopf(&g);
        assert_eq!((a.dicht_mib, a.experten_mib, a.attn_schichten), (20.0, 60.0, 1));
        assert_eq!(a.mtp, Gewichte { dicht: 10.0, experten: 30.0, engram: 0.0 });
        // je Schicht 2 Koepfe mal 256 Schluessel und 256 Werte: in q8_0 34 Byte je 32 Werte, in f16 zwei je Wert
        assert_eq!((a.kv_kib_q8, a.mtp_kv_kib), (1.0625, 2.0));
        a.gewichte_setzen(Gewichte { dicht: 40.0, experten: 90.0, engram: 0.0 });
        assert_eq!(a.mtp, Gewichte { dicht: 20.0, experten: 45.0, engram: 0.0 }, "waechst mit");
    }

    #[test]
    fn engram_wahl() {
        let f = |schluessel: &str, mib| EngramFassung { schluessel: schluessel.into(), typ: String::new(), mib, pfad: None };
        let liste = [f("eingebaut", 1.0), f("b", 3.0), f("c", 2.0)];
        let wahl = |wunsch: &str| engram_waehlen(&liste, wunsch).map(|e| e.schluessel.as_str());
        assert_eq!((wahl("auto"), wahl("c")), (Some("b"), Some("c")));
        assert_eq!(wahl("geloescht"), Some("eingebaut"), "Datei weg: die erste nehmen");
        assert_eq!(engram_waehlen(&[], "auto"), None);
    }

    #[test]
    fn empfehlung_des_herstellers() {
        let mut g = Gguf::default();
        assert!(empfehlung(&g).is_none());
        for (name, wert) in [("temp", 1.0), ("top_k", 20.0)] {
            g.meta.insert(format!("general.sampling.{name}"), Wert::Zahl(wert));
        }
        let e = empfehlung(&g).unwrap();
        assert_eq!((e.temp, e.top_k, e.top_p, e.min_p, e.repeat_penalty), (1.0, 20, 0.95, 0.05, 1.0), "Rest wie bei llama.cpp");
    }

    #[test]
    fn aufteilung_bei_anderer_groesse() {
        let t = |name: &str, mib: u64| Tensor { name: name.into(), typ: 0, bytes: mib << 20 };
        let g = Gewichte::zaehlen(&[t("blk.0.attn_k.weight", 1), t("blk.0.ffn_up_exps.weight", 3), t("per_layer_token_embd.weight", 4)]);
        assert_eq!(g, Gewichte { dicht: 1.0, experten: 3.0, engram: 4.0 });
        assert_eq!(g.bei(16.0), Gewichte { dicht: 2.0, experten: 6.0, engram: 8.0 });
        assert_eq!(Gewichte::default().bei(16.0), Gewichte::default(), "nichts bleibt nichts");
    }

    #[test]
    fn faehigkeiten_aus_der_vorlage() {
        let f = |vorlage| Faehigkeiten::aus_vorlage(vorlage);
        assert_eq!(f("{% if tools %} <think>"), Faehigkeiten { werkzeuge: true, denken: true });
        assert_eq!(f("{{ messages }}"), Faehigkeiten::default());
    }
}
