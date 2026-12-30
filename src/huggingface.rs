//! Modelle auf Hugging Face: suchen, die Fassungen eines Modells auflisten und vor dem Laden abschaetzen, ob sie auf
//! diesen PC passen. Dafuer genuegt der Anfang einer einzigen Fassung (5 bis 15 MB).
//!
//! Gefragt wird nur, wenn jemand sucht oder ein Modell oeffnet: ohne Konto und ohne Angaben ueber den PC.

use crate::analyse::{Analyse, EngramFassung, Gewichte};
use crate::gguf::Gguf;
use crate::kodierung::{url_dekodieren, url_kodieren};
use crate::modelldownload::Auftrag;
use crate::pakete::{self, Paket};
use crate::plan::Eignung;
use crate::speicher::MIB;
use crate::{felder, konfig, llamacpp, netz};
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;
use ureq::Body;
use ureq::http::Response;

/// Zum Testen (Debug-Builds) laesst sich mit LLAMA_TEST_HUGGINGFACE ein nachgebautes Hugging Face angeben
pub fn adresse() -> String {
    #[cfg(debug_assertions)]
    if let Ok(adresse) = std::env::var("LLAMA_TEST_HUGGINGFACE") {
        return adresse;
    }
    "https://huggingface.co".into()
}

/// Seite des Modells zum Nachlesen
pub fn seite(id: &str) -> String {
    format!("https://huggingface.co/{id}")
}

// ---------------------------------------------------------------- Suche

/// Ein Modell in den Suchergebnissen
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Treffer {
    /// anbieter/name
    pub id: String,
    pub downloads: u64,
    /// zuletzt geaendert, JJJJ-MM-TT
    pub stand: String,
    /// so viele MiB hat etwa eine Fassung mittlerer Genauigkeit
    pub mib: Option<f64>,
    /// nur mit Konto und nach Zustimmung zu Bedingungen
    pub gesperrt: bool,
}

impl Treffer {
    fn lesen(v: &Value) -> Option<Treffer> {
        /// Q4 braucht etwas mehr als ein halbes Byte je Parameter
        const BYTES_JE_PARAMETER: f64 = 0.62;
        let id = felder::text(v, "id");
        if !id_gueltig(id) || !schreibt_text(felder::text(v, "pipeline_tag")) {
            return None;
        }
        // Von manchen geteilten Modellen zaehlt Hugging Face nur die letzte Datei; dann fehlt auch der Kontext
        let ganz = v.get("gguf").filter(|g| felder::zahl(g, "context_length").is_some());
        let parameter = ganz.and_then(|g| felder::zahl(g, "total")).filter(|n| *n > 50_000_000);
        Some(Treffer {
            id: id.into(),
            downloads: felder::zahl(v, "downloads").unwrap_or(0),
            stand: pakete::datum(v, "lastModified"),
            mib: parameter.map(|n| n as f64 * BYTES_JE_PARAMETER / MIB),
            gesperrt: gesperrt(v),
        })
    }

    pub fn anbieter(&self) -> &str {
        anbieter(&self.id)
    }

    pub fn name(&self) -> &str {
        name(&self.id)
    }
}

/// Die meistgeladenen Modelle zu den Suchworten; ohne Suchwort die, die gerade beliebt sind
pub fn suchen(text: &str) -> Result<Vec<Treffer>, String> {
    let text = suchworte(text);
    let nach = if text.is_empty() { "trendingScore" } else { "downloads" };
    let mut url = format!("{}/api/models?filter=gguf&sort={nach}&limit=40", adresse());
    for feld in ["downloads", "lastModified", "gated", "gguf", "pipeline_tag"] {
        url += &format!("&expand%5B%5D={feld}");
    }
    if !text.is_empty() {
        url += &format!("&search={}", url_kodieren(&text));
    }
    Ok(fragen(&url)?.as_array().into_iter().flatten().filter_map(Treffer::lesen).collect())
}

/// Aus einem Link zu einem Modell wird „anbieter/name“
fn suchworte(text: &str) -> String {
    let text = text.trim();
    let Some((_, pfad)) = text.split_once("huggingface.co/").or_else(|| text.split_once("hf.co/")) else { return text.into() };
    pfad.split(['?', '#']).next().unwrap_or_default().split('/').take(2).collect::<Vec<_>>().join("/")
}

/// Als GGUF gibt es auch Bildmodelle, Stimmen und Uebersetzer von Sprache in Text
fn schreibt_text(aufgabe: &str) -> bool {
    matches!(
        aufgabe,
        "" | "text-generation" | "text2text-generation" | "image-text-to-text" | "audio-text-to-text" | "video-text-to-text" | "any-to-any"
    )
}

/// `false` oder eine Art der Freigabe („auto“, „manual“)
fn gesperrt(v: &Value) -> bool {
    v.get("gated").is_some_and(|g| !matches!(g, Value::Bool(false) | Value::Null))
}

/// „anbieter/name“, beides taugt als Teil einer Adresse und als Ordnername
fn id_gueltig(id: &str) -> bool {
    let gut =
        |t: &str| t.starts_with(|c: char| c.is_ascii_alphanumeric()) && t.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b));
    id.split_once('/').is_some_and(|(anbieter, name)| gut(anbieter) && gut(name) && !name.ends_with('.'))
}

/// „anbieter/name“ ohne den Anbieter
pub fn name(id: &str) -> &str {
    id.split('/').nth(1).unwrap_or(id)
}

fn anbieter(id: &str) -> &str {
    id.split('/').next().unwrap_or_default()
}

// ---------------------------------------------------------------- Ein Modell

/// Ein Modell mit allem, was sich davon laden laesst
#[derive(Debug, Clone, Default)]
pub struct Projekt {
    pub id: String,
    /// Commit, zu dem Groessen und Pruefsummen gehoeren
    stand: String,
    pub lizenz: String,
    /// dasselbe Modell, unterschiedlich stark verkleinert; die groesste zuerst
    pub fassungen: Vec<Fassung>,
    /// damit versteht es Bilder
    pub bildteil: Option<Datei>,
    /// Das installierte llama.cpp ist zu alt fuer diese Bauart
    pub llama_zu_alt: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Fassung {
    /// Q4_K_M, UD-IQ4_XS …
    pub name: String,
    pub dateien: Vec<Datei>,
    /// geschaetzt aus dem Kopf einer Fassung
    pub analyse: Analyse,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Datei {
    /// im Projekt, auch mit Unterordner
    pfad: String,
    groesse: u64,
    sha256: String,
}

impl Datei {
    /// Nur Dateien mit Pruefsumme
    fn lesen(v: &Value) -> Option<Datei> {
        let lfs = v.get("lfs")?;
        let d = Datei {
            pfad: felder::text(v, "rfilename").into(),
            groesse: felder::zahl(lfs, "size").or(felder::zahl(v, "size"))?,
            sha256: felder::text(lfs, "sha256").into(),
        };
        (d.sha256.len() == 64).then_some(d)
    }

    pub fn name(&self) -> &str {
        self.pfad.rsplit('/').next().unwrap_or_default()
    }

    pub fn mib(&self) -> f64 {
        self.groesse as f64 / MIB
    }
}

/// Die Namen kommen aus dem Netz: keiner darf aus dem Ordner hinausfuehren
pub fn dateiname_gefahrlos(name: &str) -> bool {
    let verboten = |c: char| c.is_control() || r#"\/:*?"<>|"#.contains(c);
    !name.is_empty() && !name.starts_with('.') && !name.contains(verboten) && name.len() < 200
}

fn ist_gguf(name: &str) -> bool {
    name.to_lowercase().ends_with(".gguf") && dateiname_gefahrlos(name)
}

/// Dateien eines Projekts, von denen Hugging Face Groesse und Pruefsumme nennt
fn dateien(v: &Value) -> impl Iterator<Item = Datei> {
    felder::liste(v, "siblings").iter().filter_map(Datei::lesen)
}

fn lizenz(v: &Value) -> String {
    let marken = felder::liste(v, "tags").iter().filter_map(Value::as_str);
    marken.filter_map(|m| m.strip_prefix("license:")).next().unwrap_or_default().into()
}

/// Genau dieser Stand, damit Groesse und Pruefsumme stimmen, auch wenn sich das Projekt aendert
fn datei_adresse(adresse: &str, id: &str, stand: &str, pfad: &str) -> String {
    let pfad: Vec<String> = pfad.split('/').map(url_kodieren).collect();
    format!("{adresse}/{id}/resolve/{stand}/{}", pfad.join("/"))
}

impl Fassung {
    pub fn mib(&self) -> f64 {
        self.dateien.iter().map(Datei::mib).sum()
    }

    /// Dateiname, unter dem sie in der Modellliste stuende
    pub fn datei(&self) -> &str {
        self.dateien.first().map_or("", Datei::name)
    }

    /// So viele Bits hat ein Gewicht im Mittel; None, wenn der Name es nicht verraet. TQ1 und TQ2 zaehlen nicht: So wenige
    /// Bits haben nur Modelle, die damit trainiert sind.
    pub fn bits(&self) -> Option<u32> {
        static ZAHL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(?:\b|_)(?:I?Q|BF|F|MXFP)(\d+)").unwrap());
        ZAHL.captures_iter(&self.name).last()?[1].parse().ok()
    }
}

/// Alle Fassungen eines Modells mit Groesse und geschaetztem Speicherbedarf
pub fn projekt(id: &str) -> Result<Projekt, String> {
    let adresse = adresse();
    let mut p = Projekt::lesen(&fragen(&format!("{adresse}/api/models/{id}?blobs=true"))?)?;
    let vorbild = p.vorbild().ok_or("Hier gibt es keine Modelldatei, die Llama Control laden kann.")?;
    let teile = koepfe(&p.fassungen[vorbild].dateien.iter().map(|d| (p.url(&adresse, d), d.groesse)).collect::<Vec<_>>())?;
    p.schaetzen(teile)?;
    Ok(p)
}

impl Projekt {
    /// Aus der Antwort von Hugging Face, noch ohne die Analysen
    fn lesen(v: &Value) -> Result<Projekt, String> {
        let (id, stand) = (felder::text(v, "id"), felder::text(v, "sha"));
        if !id_gueltig(id) || stand.is_empty() || !stand.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err("Die Antwort von Hugging Face ist unverständlich.".into());
        }
        if gesperrt(v) {
            return Err(
                "Dieses Modell gibt es nur mit einem Konto bei Hugging Face. Lade es dort herunter und leg es in den Modellordner.".into(),
            );
        }
        let mut dateien: Vec<Datei> = dateien(v).filter(|d| ist_gguf(d.name())).collect();
        let mut bildteile: Vec<Datei> = dateien.extract_if(.., |d| d.name().to_lowercase().contains("mmproj")).collect();
        dateien.retain(|d| !beiwerk(&d.pfad));
        // Den Unterschied merkt niemand, F16 ist aber halb so gross wie F32
        let rang = |d: &Datei| {
            let name = d.name().to_lowercase();
            ["-f16", "bf16", "q8"].iter().position(|art| name.contains(art)).unwrap_or(9)
        };
        bildteile.sort_by_key(|d| (rang(d), d.groesse));
        Ok(Projekt {
            id: id.into(),
            stand: stand.into(),
            lizenz: lizenz(v),
            fassungen: zusammenstellen(dateien),
            bildteil: bildteile.into_iter().next(),
            llama_zu_alt: false,
        })
    }

    fn name(&self) -> &str {
        name(&self.id)
    }

    pub fn anbieter(&self) -> &str {
        anbieter(&self.id)
    }

    fn url(&self, adresse: &str, d: &Datei) -> String {
        datei_adresse(adresse, &self.id, &self.stand, &d.pfad)
    }

    /// Fassung, deren Kopf gelesen wird: die kleinste, die noch ordentlich antwortet. Bei ihr kommt es am ehesten darauf
    /// an, wie viel Experten sind und wie viel nicht.
    fn vorbild(&self) -> Option<usize> {
        self.fassungen.iter().rposition(ordentlich).or(self.fassungen.len().checked_sub(1))
    }

    /// Rechnet die gelesenen Koepfe auf alle Fassungen um: Bauart und Kontext sind gleich, die Gewichte wachsen mit der
    /// Datei. Liegt etwa die Engram-Tabelle in einer eigenen Datei, stimmt auch das bei jeder Fassung.
    fn schaetzen(&mut self, koepfe: Vec<Gguf>) -> Result<(), String> {
        let teile: Vec<Gewichte> = koepfe.iter().map(|g| Gewichte::zaehlen(&g.tensoren)).collect();
        let ganz = koepfe
            .into_iter()
            .reduce(|mut a, b| {
                a.anhaengen(b);
                a
            })
            .unwrap_or_default();
        if !ganz.ist_sprachmodell() {
            return Err("Das ist kein Sprachmodell zum Chatten.".into());
        }
        let vorlage = Analyse::aus_kopf(&ganz);
        self.llama_zu_alt = llamacpp::kennt(&vorlage.architektur) == Some(false);
        for f in &mut self.fassungen {
            f.analyse = vorlage.clone();
            f.analyse.gewichte_setzen(if f.dateien.len() == teile.len() {
                f.dateien.iter().zip(&teile).map(|(d, g)| g.bei(d.mib())).fold(Gewichte::default(), Gewichte::plus)
            } else {
                teile.iter().copied().fold(Gewichte::default(), Gewichte::plus).bei(f.mib())
            });
            if f.analyse.ple_mib > 0.0 {
                let (typ, mib) = (vorlage.ple_typ.clone(), f.analyse.ple_mib);
                f.analyse.engramme = vec![EngramFassung { schluessel: "eingebaut".into(), typ, mib, pfad: None }];
            }
        }
        Ok(())
    }

    /// Auftrag, diese Fassung in einen eigenen Ordner unter `ablage` zu laden
    pub fn auftrag(&self, f: &Fassung, mit_bild: bool, ablage: &Path) -> Auftrag {
        let adresse = adresse();
        let paket =
            |d: &Datei| Paket { name: d.name().into(), url: self.url(&adresse, d), groesse: d.groesse, sha256: Some(d.sha256.clone()) };
        // Bieten zwei Anbieter gleichnamige Dateien an, bekommt der zweite einen eigenen Ordner
        let andere = |d: &Datei, ordner: &Path| std::fs::metadata(ordner.join(d.name())).is_ok_and(|m| m.len() != d.groesse);
        let mut ordner = ablage.join(self.name());
        if f.dateien.iter().any(|d| andere(d, &ordner)) {
            ordner = ablage.join(self.id.replace('/', " "));
        }
        let bildteil = self.bildteil.as_ref().filter(|_| mit_bild && konfig::bildteil_in(&ordner).is_none());
        Auftrag {
            titel: format!("{} {}", self.name().trim_end_matches("-GGUF"), f.name),
            dateien: f.dateien.iter().chain(bildteil).map(paket).collect(),
            ordner,
            ..Auftrag::default()
        }
    }
}

/// Dateien, die zu einem Modell gehoeren, aber keines sind: Zusatzmodelle zum schnelleren Decodieren, Messwerte
fn beiwerk(pfad: &str) -> bool {
    let klein = pfad.to_lowercase();
    let mut teile = klein.rsplit('/');
    let name = teile.next().unwrap_or_default();
    ["mtp-", "dflash", "draft"].iter().any(|a| name.starts_with(a))
        || ["imatrix", "engram", "-lora"].iter().any(|t| name.contains(t))
        || teile.any(|ordner| matches!(ordner, "mtp" | "draft" | "engram" | "imatrix"))
}

/// Geteilte Modelle („…-00001-of-00003.gguf“) zu einer Fassung zusammenfassen; unvollstaendige fallen weg
fn zusammenstellen(dateien: Vec<Datei>) -> Vec<Fassung> {
    static TEIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(.*)-\d{5}-of-(\d{5})\.gguf$").unwrap());
    let mut gruppen: BTreeMap<String, (usize, Vec<Datei>)> = BTreeMap::new();
    for d in dateien {
        let (stamm, anzahl) = match TEIL.captures(&d.pfad) {
            Some(c) => (c[1].to_string(), c[2].parse().unwrap_or(0)),
            None => (d.pfad[..d.pfad.len() - ".gguf".len()].to_string(), 1),
        };
        gruppen.entry(stamm).or_insert((anzahl, Vec::new())).1.push(d);
    }
    gruppen.retain(|_, (anzahl, teile)| teile.len() == *anzahl);
    let dateiname = |stamm: &str| stamm.rsplit('/').next().unwrap_or_default().to_string();
    let mut wie_oft: HashMap<String, u32> = HashMap::new();
    for stamm in gruppen.keys() {
        *wie_oft.entry(kurzname(&dateiname(stamm))).or_default() += 1;
    }
    let mut fassungen: Vec<Fassung> = gruppen
        .into_iter()
        .map(|(stamm, (_, mut dateien))| {
            dateien.sort_by(|a, b| a.pfad.cmp(&b.pfad));
            let (lang, kurz) = (dateiname(&stamm), kurzname(&dateiname(&stamm)));
            // heissen mehrere gleich, sagt nur der ganze Dateiname, was gemeint ist
            Fassung { name: if wie_oft[&kurz] > 1 { lang } else { kurz }, dateien, analyse: Analyse::default() }
        })
        .collect();
    // Zusatzmodelle, LoRAs und Messwerte haben keine einheitlichen Namen, aber viel weniger Gewichte als das Modell
    let gewichte = |f: &Fassung| f.mib() / f64::from(f.bits().unwrap_or(4).max(1));
    let meiste = fassungen.iter().map(gewichte).fold(0.0, f64::max);
    fassungen.retain(|f| gewichte(f) > 0.15 * meiste);
    fassungen.sort_by(|a, b| b.mib().total_cmp(&a.mib()));
    fassungen
}

/// „Q4_K_M“ aus „Modell-7B-Q4_K_M“; sonst der ganze Name
fn kurzname(datei: &str) -> String {
    static GENAUIGKEIT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)(?:\b|_)((?:UD-)?(?:I?Q|TQ|BF|F|MXFP)\d+(?:_[A-Z0-9]+)*)\b").unwrap());
    GENAUIGKEIT.captures_iter(datei).last().map_or(datei.to_string(), |c| c[1].to_uppercase())
}

// ---------------------------------------------------------------- Welche Fassung?

/// Unter 4 Bit werden die Antworten merklich ungenauer
fn ordentlich(f: &Fassung) -> bool {
    f.bits().is_none_or(|b| b >= 4)
}

/// Unter 3 Bit leiden sie stark
pub fn stark_verkleinert(f: &Fassung) -> bool {
    f.bits().is_some_and(|b| b < 3)
}

/// Welche Fassung zu diesem PC passt. Auf der Grafikkarte die genaueste, die ganz daraufpasst; muss der Prozessor
/// mitrechnen, die kleinste, die noch ordentlich antwortet, denn dann bremst jedes GB.
pub fn empfohlen(fassungen: &[Fassung], eignung: &[(Eignung, bool)], mit_grafikkarte: bool) -> Option<usize> {
    let passt = |i: usize, art| eignung[i] == (art, false);
    // F16 und mehr ist nicht besser als Q8, nur groesser
    let gpu = |i: &usize| passt(*i, Eignung::Gpu) && !stark_verkleinert(&fassungen[*i]);
    let sparsam = |i: &usize| gpu(i) && fassungen[*i].bits().is_none_or(|b| b <= 8);
    let kleinste = |art| fassungen.iter().enumerate().rposition(|(i, f)| passt(i, art) && ordentlich(f));
    let alle = 0..fassungen.len();
    alle.clone()
        .find(sparsam)
        .or_else(|| alle.clone().rfind(gpu))
        .or_else(|| kleinste(Eignung::Geteilt))
        .or_else(|| if mit_grafikkarte { None } else { kleinste(Eignung::Cpu) })
}

// ---------------------------------------------------------------- Einzelne Dateien

/// Was zum Laden einer Datei noetig ist, deren Adresse schon bekannt ist
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Fundstelle {
    pub lizenz: String,
    /// nur mit Konto und nach Zustimmung zu Bedingungen
    pub gesperrt: bool,
    pub url: String,
    pub groesse: u64,
    pub sha256: String,
}

/// Schlaegt Dateien nach; ihre Adressen haben die Form „https://huggingface.co/anbieter/name/resolve/main/ordner/datei“.
/// Jedes Projekt wird nur einmal gefragt.
pub fn nachschlagen(adressen: &[String]) -> Result<HashMap<String, Fundstelle>, String> {
    let adresse = adresse();
    let mut projekte: HashMap<String, Value> = HashMap::new();
    let mut gefunden = HashMap::new();
    for url in adressen {
        let (id, stand, pfad) = zerlegen(url).ok_or_else(|| format!("Diese Adresse führt nicht zu Hugging Face: {url}"))?;
        let frage = format!("{adresse}/api/models/{id}/revision/{stand}?blobs=true");
        if !projekte.contains_key(&frage) {
            projekte.insert(frage.clone(), fragen(&frage)?);
        }
        let v = &projekte[&frage];
        let d = dateien(v).find(|d| d.pfad == pfad).ok_or_else(|| format!("{pfad} gibt es bei {id} nicht mehr."))?;
        let url_genau = datei_adresse(&adresse, id, felder::text(v, "sha"), &d.pfad);
        let f = Fundstelle { lizenz: lizenz(v), gesperrt: gesperrt(v), url: url_genau, groesse: d.groesse, sha256: d.sha256 };
        gefunden.insert(url.clone(), f);
    }
    Ok(gefunden)
}

/// „anbieter/name“, Stand und Pfad der Datei aus ihrer Adresse
fn zerlegen(url: &str) -> Option<(&str, &str, String)> {
    let (id, rest) = url.strip_prefix("https://huggingface.co/")?.split('?').next()?.split_once("/resolve/")?;
    let (stand, pfad) = rest.split_once('/')?;
    let stand_gut = stand.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b));
    // ein Plus steht in einem Pfad fuer sich selbst
    (id_gueltig(id) && stand_gut).then(|| (id, stand, url_dekodieren(&pfad.replace('+', "%2B"))))
}

pub fn projekt_der_adresse(url: &str) -> Option<&str> {
    zerlegen(url).map(|(id, ..)| id)
}

// ---------------------------------------------------------------- Netz

fn holen(anfrage: ureq::RequestBuilder<ureq::typestate::WithoutBody>) -> Result<Response<Body>, String> {
    anfrage.call().map_err(|e| match e {
        ureq::Error::StatusCode(401 | 403 | 404) => "Dieses Modell ist nicht (mehr) öffentlich.".into(),
        ureq::Error::StatusCode(429) => "Hugging Face bittet um eine Pause. Versuch es in ein paar Minuten noch einmal.".into(),
        ureq::Error::StatusCode(code) => format!("Hugging Face antwortet mit Fehler {code}. Versuch es später noch einmal."),
        e => format!("Hugging Face ist nicht erreichbar: {e}"),
    })
}

fn fragen(url: &str) -> Result<Value, String> {
    netz::json(Ok(holen(netz::agent(Duration::from_secs(30)).get(url))?))
}

/// Liest gleichzeitig den Kopf dieser Dateien (Adresse, Groesse); jede Verbindung endet, sobald er vollstaendig ist
fn koepfe(dateien: &[(String, u64)]) -> Result<Vec<Gguf>, String> {
    /// laenger ist kein Kopf; mehr gibt der Server gar nicht erst heraus
    const HOECHSTENS: u64 = 128 << 20;
    let lesen = |(url, groesse): &(String, u64)| {
        let bereich = format!("bytes=0-{}", HOECHSTENS.min(*groesse) - 1);
        let anfrage = netz::agent(Duration::from_secs(120)).get(url).header("Range", bereich).header("Accept-Encoding", "identity");
        let mut antwort = holen(anfrage)?;
        Gguf::aus_strom(antwort.body_mut().with_config().limit(HOECHSTENS).reader(), *groesse)
    };
    std::thread::scope(|s| {
        let laufende: Vec<_> = dateien.iter().map(|d| s.spawn(move || lesen(d))).collect();
        laufende.into_iter().map(|l| l.join().unwrap_or_else(|_| Err("Kopf der Datei nicht lesbar.".into()))).collect()
    })
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::gguf::tests::beispiel;
    use serde_json::json;
    use sha2::{Digest, Sha256};

    /// Antwort zu einem Modell mit diesen Dateien (Pfad, Groesse)
    fn antwort(dateien: &[(&str, u64)]) -> Value {
        let siblings: Vec<Value> = dateien
            .iter()
            .map(|(pfad, groesse)| json!({"rfilename": pfad, "size": groesse, "lfs": {"sha256": "ab".repeat(32), "size": groesse}}))
            .collect();
        json!({"id": "anbieter/Modell-7B-GGUF", "sha": "c0ffee", "gated": false, "tags": ["gguf", "license:apache-2.0"], "siblings": siblings})
    }

    fn namen(p: &Projekt) -> Vec<&str> {
        p.fassungen.iter().map(|f| f.name.as_str()).collect()
    }

    #[test]
    fn suchergebnisse_lesen() {
        let v = json!({"id": "unsloth/Qwen4-GGUF", "downloads": 12, "lastModified": "2026-12-28T15:43:36.000Z", "gated": false,
                       "pipeline_tag": "image-text-to-text", "gguf": {"total": 12_000_000_000u64, "context_length": 4096}});
        let t = Treffer::lesen(&v).unwrap();
        assert_eq!((t.anbieter(), t.name(), t.stand.as_str(), t.gesperrt), ("unsloth", "Qwen4-GGUF", "2026-12-28", false));
        assert_eq!(t.mib.unwrap().round(), 7095.0);
        let mit = |feld: &str, wert: Value| {
            let mut v = v.clone();
            v[feld] = wert;
            Treffer::lesen(&v)
        };
        assert!(mit("gated", json!("auto")).unwrap().gesperrt);
        assert_eq!(mit("gguf", json!({"total": 30_000_000})).unwrap().mib, None, "nur eine der Dateien gezaehlt");
        assert!(mit("pipeline_tag", Value::Null).is_some());
        for unbrauchbar in ["text-to-image", "text-to-speech", "feature-extraction"] {
            assert_eq!(mit("pipeline_tag", json!(unbrauchbar)), None);
        }
        for unsicher in ["a/../b", "a/..", "a", "a/b/c", r"a\b/c", "a/b?c"] {
            assert_eq!(mit("id", json!(unsicher)), None, "{unsicher}");
        }
        assert_eq!(suchworte(" https://huggingface.co/unsloth/Qwen4-GGUF/tree/main?x=1 "), "unsloth/Qwen4-GGUF");
        assert_eq!(suchworte("qwen 4"), "qwen 4");
    }

    #[test]
    fn fassungen_zusammenstellen() {
        let p = Projekt::lesen(&antwort(&[
            ("Modell-7B-Q4_K_M.gguf", 40),
            ("modell-7b-f16.gguf", 140),
            ("UD-IQ4_XS/Modell-7B-UD-IQ4_XS-00002-of-00002.gguf", 10),
            ("UD-IQ4_XS/Modell-7B-UD-IQ4_XS-00001-of-00002.gguf", 20),
            ("Q8_0/Modell-7B-Q8_0-00001-of-00002.gguf", 60), // der zweite Teil fehlt
            ("MTP/mtp-Modell-7B-Q4_0.gguf", 1),
            ("mtp-Modell-7B.gguf", 1),
            ("eagle3-Modell-7B-BF16.gguf", 20), // je Bit nur ein Bruchteil der anderen
            ("imatrix_unsloth.gguf_file", 1),
            ("engram/Modell-7B-engram-Q8_0.gguf_file", 9),
            ("mmproj-F32.gguf", 4),
            ("mmproj-BF16.gguf", 2),
            ("mmproj-F16.gguf", 2),
            ("README.md", 1),
            (r"..\..\boese-Q4_0.gguf", 1),
        ]))
        .unwrap();
        assert_eq!(namen(&p), ["F16", "Q4_K_M", "UD-IQ4_XS"], "nach Groesse, ohne Beiwerk und Unvollstaendiges");
        assert_eq!(p.fassungen[2].dateien.iter().map(|d| d.groesse).collect::<Vec<_>>(), [20, 10]);
        assert_eq!(p.fassungen.iter().map(|f| f.bits()).collect::<Vec<_>>(), [Some(16), Some(4), Some(4)]);
        assert_eq!((p.bildteil.as_ref().unwrap().name(), p.lizenz.as_str()), ("mmproj-F16.gguf", "apache-2.0"));
        let url = p.url("https://hf", &p.fassungen[2].dateien[0]);
        assert_eq!(url, "https://hf/anbieter/Modell-7B-GGUF/resolve/c0ffee/UD-IQ4_XS/Modell-7B-UD-IQ4_XS-00001-of-00002.gguf");

        let p = Projekt::lesen(&antwort(&[("a/Klein-Q4_0.gguf", 1), ("a/Gross-Q4_0.gguf", 2), ("Sonderbar.gguf", 3)])).unwrap();
        assert_eq!(namen(&p), ["Sonderbar", "Gross-Q4_0", "Klein-Q4_0"], "gleiche Kurznamen: der ganze Name");
    }

    #[test]
    fn kurznamen() {
        for (datei, soll) in [
            ("gemma-4-12b-it-UD-Q4_K_XL", "UD-Q4_K_XL"),
            ("Qwen3-8B-Q8_0", "Q8_0"),
            ("model.Q4_K_M", "Q4_K_M"),
            ("modell_q5_k_s", "Q5_K_S"),
            ("gpt-oss-20b-mxfp4", "MXFP4"),
            ("Modell-TQ1_0", "TQ1_0"),
            ("Qwen3-8B", "Qwen3-8B"),
        ] {
            assert_eq!(kurzname(datei), soll);
        }
        let bits = |name: &str| Fassung { name: name.into(), ..Default::default() }.bits();
        assert_eq!((bits("UD-IQ2_M"), bits("BF16"), bits("MXFP4")), (Some(2), Some(16), Some(4)));
        assert_eq!((bits("Modell-F1-Q4_0"), bits("TQ1_0"), bits("Qwen3-8B")), (Some(4), None, None));
    }

    #[test]
    fn gewichte_je_fassung() {
        const M: u64 = 1 << 20;
        let mut p = Projekt::lesen(&antwort(&[
            ("a-Q4_0-00001-of-00002.gguf", 20 * M),
            ("a-Q4_0-00002-of-00002.gguf", 12 * M),
            ("a-Q8_0-00001-of-00002.gguf", 40 * M),
            ("a-Q8_0-00002-of-00002.gguf", 24 * M),
            ("a-Q2_K.gguf", 16 * M),
        ]))
        .unwrap();
        assert_eq!(p.vorbild(), Some(1), "die kleinste ordentliche");
        // im ersten Teil Experten zu Rest wie 3 zu 1, der zweite ist die Engram-Tabelle
        let kopf = Gguf::aus_strom(&beispiel()[..], beispiel().len() as u64).unwrap();
        let mit = |namen: &[(&str, u64)]| {
            let mut g = kopf.clone();
            g.tensoren = namen.iter().map(|(n, mib)| crate::gguf::Tensor { name: (*n).into(), typ: 2, bytes: mib * M }).collect();
            g
        };
        p.schaetzen(vec![
            mit(&[("blk.0.ffn_up_exps.weight", 15), ("blk.0.attn_k.weight", 5)]),
            mit(&[("per_layer_token_embd.weight", 12)]),
        ])
        .unwrap();
        let gewichte: Vec<_> = p.fassungen.iter().map(|f| (f.analyse.dicht_mib, f.analyse.experten_mib, f.analyse.ple_mib)).collect();
        assert_eq!(gewichte, [(10.0, 30.0, 24.0), (5.0, 15.0, 12.0), (2.5, 7.5, 6.0)]);
        assert_eq!(p.fassungen[0].analyse.engramme[0].mib, 24.0);
        assert_eq!(p.fassungen[0].analyse.kontext_max, 262_144);
        let kein_modell = Gguf { meta: Default::default(), ..kopf };
        assert!(p.schaetzen(vec![kein_modell]).unwrap_err().contains("kein Sprachmodell"));
    }

    #[test]
    fn empfehlung_nach_pc() {
        use Eignung::*;
        let f = |name: &str| Fassung { name: name.into(), ..Default::default() };
        let alle = ["BF16", "Q8_0", "Q6_K", "Q4_K_M", "Q3_K_S", "Q2_K"].map(f);
        let wahl = |e: [Eignung; 6], karte| empfohlen(&alle, &e.map(|e| (e, false)), karte).map(|i| alle[i].name.as_str());
        assert_eq!(wahl([Gpu; 6], true), Some("Q8_0"), "mehr als Q8 bringt nichts");
        assert_eq!(wahl([Nein, Cpu, Gpu, Gpu, Gpu, Gpu], true), Some("Q6_K"));
        assert_eq!(wahl([Nein, Geteilt, Geteilt, Geteilt, Geteilt, Geteilt], true), Some("Q4_K_M"), "jedes GB bremst");
        assert_eq!(wahl([Nein, Nein, Nein, Nein, Nein, Gpu], true), None, "so klein lohnt es sich nicht");
        assert_eq!(wahl([Nein, Cpu, Cpu, Cpu, Cpu, Cpu], true), None, "neben einer Grafikkarte zu langsam");
        assert_eq!(wahl([Nein, Cpu, Cpu, Cpu, Cpu, Cpu], false), Some("Q4_K_M"));
        let knapp = empfohlen(&alle[3..5], &[(Gpu, true), (Gpu, false)], true);
        assert_eq!(knapp, Some(1), "was gerade so passt, wird nicht empfohlen");
        assert_eq!(empfohlen(&alle[..1], &[(Gpu, false)], true), Some(0), "wenn es nichts anderes gibt");
    }

    /// Datei, die nur nach und nach ankommt
    struct Tropfen(std::io::Cursor<Vec<u8>>);

    impl std::io::Read for Tropfen {
        fn read(&mut self, ziel: &mut [u8]) -> std::io::Result<usize> {
            std::thread::sleep(Duration::from_millis(20));
            let hoechstens = ziel.len().min(8192);
            self.0.read(&mut ziel[..hoechstens])
        }
    }

    /// Ein nachgebautes Hugging Face mit zwei Modellen in einer Fassung (Q4_K_M) und einem Bildteil. Wie beim echten fuehrt
    /// die Adresse einer Datei erst zu einem anderen Server und liefert dort jeden gewuenschten Bereich.
    /// „Langsam“ braucht fuer den Download ein paar Sekunden. Dazu die Dateien fuer `comfy::vorlagen::tests::beispiel`.
    pub fn nachgebaut(server: tiny_http::Server) {
        let datei = |pfad: &str| match pfad {
            p if p.contains("mmproj") => vec![7u8; 5000],
            p if p.contains("Langsam") => [beispiel(), vec![0; 2 << 20]].concat(),
            p if p.contains(".safetensors") => vec![3u8; 3000],
            _ => beispiel(),
        };
        let sibling = |pfad: &str| {
            let inhalt = datei(pfad);
            let summe = crate::kodierung::hex(&Sha256::digest(&inhalt));
            json!({"rfilename": pfad, "size": inhalt.len(), "lfs": {"sha256": summe, "size": inhalt.len()}})
        };
        let modell = |name: &str| {
            json!({"id": format!("test/{name}-GGUF"), "sha": "c0ffee", "gated": false, "downloads": 1_260_000, "tags": ["license:mit"],
                   "lastModified": "2026-12-28T00:00:00.000Z", "gguf": {"total": 800_000_000, "context_length": 262_144},
                   "siblings": [sibling(&format!("{name}-Q4_K_M.gguf")), sibling("mmproj-F16.gguf")]})
        };
        let gesperrtes = json!({"id": "test/Nur-mit-Konto-GGUF", "sha": "c0ffee", "gated": "auto"});
        let fuer_comfy = |name: &str| {
            let dateien = ["diffusion_models/film", "text_encoders/worte", "vae/bild", "loras/geheim"];
            let gated = if name == "Konto-ComfyUI" { json!("auto") } else { json!(false) };
            json!({"id": format!("test/{name}"), "sha": "c0ffee", "gated": gated, "tags": ["license:apache-2.0"],
                   "siblings": dateien.map(|d| sibling(&format!("{d}.safetensors")))})
        };
        for anfrage in server.incoming_requests() {
            let url = anfrage.url().to_string();
            let kopf = |name: &'static str| anfrage.headers().iter().find(|h| h.field.equiv(name)).map(|h| h.value.to_string());
            if let Some((_, rest)) = url.split_once("/resolve/c0ffee/") {
                let ort = tiny_http::Header::from_bytes("Location", format!("/cdn/{rest}?xip=1")).unwrap();
                let _ = anfrage.respond(tiny_http::Response::empty(302).with_header(ort));
            } else if url.starts_with("/cdn/") {
                let inhalt = datei(&url);
                let bereich = kopf("Range").and_then(|r| r.strip_prefix("bytes=")?.split_once('-').map(|(a, b)| (a.parse(), b.parse())));
                let von: usize = bereich.as_ref().and_then(|b| b.0.clone().ok()).unwrap_or(0);
                let ende: Option<usize> = bereich.as_ref().and_then(|b| b.1.clone().ok());
                let teil = inhalt[von..=ende.unwrap_or(usize::MAX).min(inhalt.len() - 1)].to_vec();
                let code = if bereich.is_some() { 206 } else { 200 };
                if url.contains("Langsam") && ende.is_none() {
                    let laenge = Some(teil.len());
                    let antwort = tiny_http::Response::new(code.into(), Vec::new(), Tropfen(std::io::Cursor::new(teil)), laenge, None);
                    std::thread::spawn(move || anfrage.respond(antwort));
                } else {
                    let _ = anfrage.respond(tiny_http::Response::from_data(teil).with_status_code(code));
                }
            } else if let Some(name) = url.strip_prefix("/api/models/test/").and_then(|u| u.strip_suffix("/revision/main?blobs=true")) {
                netz::antworten(anfrage, 200, fuer_comfy(name).to_string());
            } else if url == "/api/models/test/Nur-mit-Konto-GGUF?blobs=true" {
                netz::antworten(anfrage, 200, gesperrtes.to_string());
            } else if let Some(name) = url.strip_prefix("/api/models/test/").and_then(|u| u.strip_suffix("-GGUF?blobs=true")) {
                netz::antworten(anfrage, 200, modell(name).to_string());
            } else if url.starts_with("/api/models?") {
                let alle = json!([modell("Winzig"), modell("Langsam"), gesperrtes]);
                let treffer = if url.contains("search=nichts") { json!([]) } else { alle };
                netz::antworten(anfrage, 200, treffer.to_string());
            } else {
                netz::antworten(anfrage, 401, "{}".into());
            }
        }
    }

    #[test]
    fn adressen_von_dateien() {
        let url = "https://huggingface.co/Kijai/WanVideo_comfy/resolve/main/Light%20x/a+b.safetensors?download=true";
        assert_eq!(zerlegen(url), Some(("Kijai/WanVideo_comfy", "main", "Light x/a+b.safetensors".into())));
        assert_eq!(projekt_der_adresse(url), Some("Kijai/WanVideo_comfy"));
        for fremd in [
            "https://example.org/a/b/resolve/main/x.safetensors",
            "https://huggingface.co/nur-name/resolve/main/x.safetensors",
            "https://huggingface.co/a/b/blob/main/x.safetensors",
            "https://huggingface.co/../b/resolve/main/x.safetensors",
        ] {
            assert_eq!(zerlegen(fremd), None, "{fremd}");
        }
        assert!(nachschlagen(&["https://example.org/x".into()]).unwrap_err().contains("nicht zu Hugging Face"));
        assert!(nachschlagen(&[]).unwrap().is_empty(), "ohne Dateien wird niemand gefragt");
        for (name, gefahrlos) in [("a.safetensors", true), ("..", false), (r"..\a.safetensors", false), ("a:b", false), ("", false)] {
            assert_eq!(dateiname_gefahrlos(name), gefahrlos, "{name}");
        }
    }

    #[test]
    fn kopf_aus_dem_netz() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let adresse = format!("http://{}", server.server_addr().to_ip().unwrap());
        std::thread::spawn(move || nachgebaut(server));
        let mut p = Projekt::lesen(&fragen(&format!("{adresse}/api/models/test/Winzig-GGUF?blobs=true")).unwrap()).unwrap();
        let d = p.fassungen[0].dateien[0].clone();
        let teile = koepfe(&[(p.url(&adresse, &d), d.groesse)]).unwrap();
        p.schaetzen(teile).unwrap();
        assert_eq!((p.fassungen[0].name.as_str(), p.fassungen[0].analyse.architektur.as_str()), ("Q4_K_M", "abc"));
        let gesperrtes = fragen(&format!("{adresse}/api/models/test/Nur-mit-Konto-GGUF?blobs=true")).unwrap();
        assert!(Projekt::lesen(&gesperrtes).unwrap_err().contains("nur mit einem Konto"));
        assert!(fragen(&format!("{adresse}/api/models/gibt/es-nicht")).unwrap_err().contains("nicht (mehr) öffentlich"));
        assert!(fragen("http://127.0.0.1:9/").unwrap_err().contains("nicht erreichbar"));
    }
}
