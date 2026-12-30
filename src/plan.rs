//! Speicherplan: was ein Modell mit einem Profil braucht, ob es passt und wie es sich auf GPU, RAM und SSD verteilt.
//! Die Werte kommen aus dem GGUF-Kopf (`analyse`), der letzten Messung und dem Profil.

use crate::analyse::{Analyse, EngramFassung, engram_waehlen};
use crate::konfig::{self, Modell, Profil};
use crate::speicher::{Speicher, gb};
use crate::zeit;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

/// Treiber, Fragmentierung, CUDA-Graphs. Qwen4 am 05.12. real ~21,6 GB = Gewichte 19,1 + KV + Puffer + Bild.
const RESERVE_MIB: f64 = 512.0;
/// Was der Bildteil auf der GPU ausser seinen Gewichten braucht; bei Qwen4 sind es 265 MiB
const BILD_PUFFER_MIB: f64 = 265.0;
/// So viel belegt CUDA mindestens, ohne dass es im Protokoll steht (gemessen 270 bis 420 MiB)
const CUDA_MIB: f64 = 250.0;
/// kleiner wird der Experten-Cache nie angelegt
const CACHE_MINDESTENS_MIB: f64 = 2000.0;
/// So viel soll Windows anderen Programmen noch geben koennen, wenn das Modell geladen ist
const ZUSAGE_UEBRIG_MIB: f64 = 4096.0;

// ---------------------------------------------------------------- Vorhersage

/// Womit das Modell mehrere Woerter auf einmal vorhersagt
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Vorhersage {
    #[default]
    Aus,
    /// mit dem MTP-Teil des Modells
    Mtp,
    /// mit der eigenen Datei daneben
    Dflash,
}

impl Vorhersage {
    /// Was das Profil will, und ob es das fest gewaehlt hat. „Auto“ nimmt die eigene Datei, wenn eine da ist, sonst MTP.
    pub fn gewuenscht(a: &Analyse, p: &Profil) -> (Vorhersage, bool) {
        match p.mtp.as_str() {
            "aus" => (Vorhersage::Aus, true),
            "an" if a.hat_mtp => (Vorhersage::Mtp, true),
            "dflash" if a.dflash.is_some() => (Vorhersage::Dflash, true),
            _ if a.dflash.as_ref().is_some_and(|z| !z.veraltet) => (Vorhersage::Dflash, false),
            _ if a.hat_mtp => (Vorhersage::Mtp, false),
            _ => (Vorhersage::Aus, false),
        }
    }

    pub fn name(self, a: &Analyse) -> &'static str {
        match self {
            Vorhersage::Aus => "aus",
            Vorhersage::Mtp => "MTP",
            Vorhersage::Dflash => a.dflash.as_ref().map_or("DFlash", |z| z.name),
        }
    }
}

// ---------------------------------------------------------------- Messwerte

/// Werte aus dem llama-server-Protokoll des letzten Starts je Modell
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Messung {
    pub kontext: u32,
    pub kv: String,
    pub ubatch: i32,
    /// KV-Cache; bei alten Messungen (ohne rs_mib) samt Zustandspuffer
    pub kv_mib: f64,
    /// Zustandspuffer der rekurrenten Schichten (RS): haengt nicht von der Kontextlaenge ab
    pub rs_mib: Option<f64>,
    pub rechen_mib: f64,
    pub gpu_modell_mib: f64,
    pub gpu_gesamt_mib: f64,
    /// womit das Modell dabei vorhersagte; alte Messungen nennen es nicht
    pub vorhersage: Option<Vorhersage>,
    /// Bildteil auf der GPU, wie er geplant war; in der Gesamtsumme enthalten
    pub bild_mib: f64,
    /// so lange dauert das Laden ueblicherweise (Sekunden); 0 = unbekannt
    pub laden_s: f64,
    pub datum: String,
}

impl Messung {
    /// `zuwachs` ist, was seit dem Start an Grafikspeicher dazukam
    pub fn neu(p: &Profil, puffer: Puffer, zuwachs: f64, vorhersage: Vorhersage, bild_mib: f64) -> Messung {
        // Ist die Karte fast voll, schiebt Windows andere Programme hinaus, und der Zuwachs faellt zu klein aus
        let mindestens = puffer.modell + puffer.kv + puffer.rs + puffer.rechen + bild_mib + CUDA_MIB;
        Messung {
            kontext: p.kontext,
            kv: p.kv.clone(),
            ubatch: p.parameter.ubatch,
            kv_mib: puffer.kv,
            rs_mib: Some(puffer.rs),
            rechen_mib: puffer.rechen,
            gpu_modell_mib: puffer.modell,
            gpu_gesamt_mib: zuwachs.max(mindestens),
            vorhersage: Some(vorhersage),
            bild_mib,
            laden_s: 0.0,
            datum: zeit::datum_uhrzeit(),
        }
    }

    /// Dieselbe Messung ohne Bildteil und ohne das, was die Vorhersage brauchte. Alte nennen sie nicht, damals gab es nur MTP.
    fn nur_modell(&self, a: &Analyse, wunsch: Vorhersage) -> Messung {
        let damals = if a.hat_mtp && wunsch != Vorhersage::Aus { Vorhersage::Mtp } else { Vorhersage::Aus };
        let v = Bedarf::der_vorhersage(self.vorhersage.unwrap_or(damals), a, self.kontext);
        let gesamt = self.gpu_gesamt_mib - v.summe() - self.bild_mib;
        Messung { kv_mib: (self.kv_mib - v.kv).max(0.0), gpu_gesamt_mib: gesamt.max(0.0), bild_mib: 0.0, ..self.clone() }
    }

    /// (KiB je Token bei q8_0, fester Anteil in MiB) fuer die globalen Schichten; der Fensteranteil ist abgezogen
    fn kv_anteile(&self, a: &Analyse) -> Option<(f64, f64)> {
        if self.kontext == 0 || self.kv_mib <= 0.0 {
            return None;
        }
        let faktor = kv_faktor(&self.kv);
        let kontext = self.kontext as f64;
        let kv = (self.kv_mib - fenster_mib(a, self.kontext, self.ubatch) * faktor).max(0.0);
        let (kv, fest) = match self.rs_mib {
            Some(rs) => (kv, rs),
            // Alte Messung eines Modells mit rekurrenten Schichten: was ueber die Schaetzung aus dem GGUF
            // hinausgeht, ist deren Zustandspuffer
            None if a.attn_schichten < a.schichten && a.kv_kib_q8 > 0.0 => {
                let geschaetzt = a.kv_kib_q8 * faktor * kontext / 1024.0;
                (kv.min(geschaetzt), (kv - geschaetzt).max(0.0))
            }
            None => (kv, 0.0),
        };
        Some((kv * 1024.0 / kontext / faktor, fest))
    }
}

/// Groesse des KV-Cache gegenueber q8_0
fn kv_faktor(kv: &str) -> f64 {
    match kv {
        "f16" => 2.0 / (34.0 / 32.0),
        "q4_0" => (18.0 / 32.0) / (34.0 / 32.0),
        _ => 1.0,
    }
}

/// KV-Cache der Sliding-Window-Schichten (q8_0): waechst nur, bis das Fenster voll ist
fn fenster_mib(a: &Analyse, kontext: u32, ubatch: i32) -> f64 {
    if a.fenster == 0 || a.kv_swa_kib_q8 <= 0.0 {
        return 0.0;
    }
    let token = (a.fenster as f64 + ubatch.max(1) as f64).min(kontext as f64);
    a.kv_swa_kib_q8 * token / 1024.0
}

pub fn messungen_laden() -> BTreeMap<String, Messung> {
    konfig::json_laden(&konfig::daten_pfad("messwerte.json")).unwrap_or_default()
}

pub fn messung_speichern(modell_id: &str, m: Messung) {
    let mut alle = messungen_laden();
    alle.insert(modell_id.to_string(), m);
    let _ = konfig::json_speichern(&konfig::daten_pfad("messwerte.json"), &alle);
}

/// Puffergroessen in MiB, nur GPU
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Puffer {
    pub modell: f64,
    pub kv: f64,
    pub rs: f64,
    pub rechen: f64,
}

/// Puffergroessen aus dem Startprotokoll
pub fn protokoll_auswerten(text: &str) -> Option<Puffer> {
    let re = regex::Regex::new(r"(?i)(CUDA\d+)[^\n]*?\b(model|KV|compute|RS)\b[^\n]*?buffer size\s*=\s*([\d.]+)\s*MiB").ok()?;
    let mut puffer = None;
    let mut rechen: BTreeMap<&str, f64> = BTreeMap::new();
    for c in re.captures_iter(text) {
        let p = puffer.get_or_insert_with(Puffer::default);
        let wert: f64 = c[3].parse().unwrap_or(0.0);
        match c[2].to_lowercase().as_str() {
            "model" => p.modell += wert,
            "kv" => p.kv += wert,
            "rs" => p.rs += wert,
            // Modell und Vorhersage nennen ihn beide, auch mehrmals; auf jeder Karte teilen sie sich den groessten
            _ => {
                let groesster = rechen.entry(c.get(1).map_or("", |karte| karte.as_str())).or_default();
                *groesster = groesster.max(wert);
            }
        }
    }
    puffer.map(|p| Puffer { rechen: rechen.values().sum(), ..p })
}

// ---------------------------------------------------------------- Plan

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Ampel {
    Gruen,
    Gelb,
    Rot,
}

/// Wo die Gewichte liegen
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Modus {
    /// alles im Grafikspeicher
    #[default]
    Gpu,
    /// die Experten im RAM, die gerade gebrauchten in einem Cache auf der GPU
    Cache,
    /// alles im RAM, der Prozessor rechnet; die GPU bleibt frei
    Cpu,
}

impl fmt::Display for Modus {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Modus::Gpu => "gpu",
            Modus::Cache => "cache",
            Modus::Cpu => "cpu",
        })
    }
}

/// Wofuer Speicher gebraucht wird
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Teil {
    Dicht,
    Experten,
    Cache,
    Kv,
    Rechen,
    Bild,
    Reserve,
    Engram,
}

impl Teil {
    pub fn name(self) -> &'static str {
        match self {
            Teil::Dicht => "Gewichte",
            Teil::Experten => "Experten",
            Teil::Cache => "Experten-Cache",
            Teil::Kv => "Kontext (KV)",
            Teil::Rechen => "Rechenpuffer",
            Teil::Bild => "Bildteil",
            Teil::Reserve => "Reserve",
            Teil::Engram => "Engram",
        }
    }
}

/// Teile und ihre Groesse in MiB
pub type Teile = Vec<(Teil, f64)>;

#[derive(Debug, Clone, Default)]
pub struct Plan {
    pub modus: Modus,
    pub gpu: Teile,
    pub ram: Teile,
    pub ssd: Teile,
    /// Speicherlage, fuer die der Plan gilt
    pub speicher: Speicher,
    /// Groesse des Experten-Cache; 0 ohne Cache
    pub cache_mib: f64,
    pub vorhersage: Vorhersage,
    pub bild_an: bool,
    pub bild_gpu: bool,
    pub engram: Option<EngramFassung>,
    /// KV-Cache je Token in der gewaehlten Genauigkeit
    pub kv_kib: f64,
    pub kv_quelle: &'static str,
    pub rechen_quelle: &'static str,
    /// laengster Kontext, mit dem das Modell zurzeit ganz auf die GPU passt; 0 = gar nicht
    pub kontext_gpu: u32,
    /// was dafuer beim gewuenschten Kontext fehlt (MiB)
    pub fehlt_gpu: f64,
    pub hinweise: Vec<String>,
}

impl Plan {
    pub fn summe(teile: &[(Teil, f64)]) -> f64 {
        teile.iter().map(|t| t.1).sum()
    }

    pub fn gpu_bedarf(&self) -> f64 {
        Self::summe(&self.gpu)
    }

    pub fn ram_bedarf(&self) -> f64 {
        Self::summe(&self.ram)
    }

    /// Was davon der Bildteil auf der GPU braucht
    pub fn bild_gpu_mib(&self) -> f64 {
        self.gpu.iter().find(|t| t.0 == Teil::Bild).map_or(0.0, |t| t.1)
    }

    /// Was Windows allen anderen Programmen noch zusagen kann, wenn das Modell geladen ist; None = unbekannt
    fn zusage_danach(&self) -> Option<f64> {
        // was per mmap eingeblendet ist, braucht keine Zusage
        let ram = if self.modus == Modus::Cache { 0.0 } else { self.ram_bedarf() };
        let z = self.speicher.zusage;
        (z.frei > 0.0).then(|| z.frei + z.wachstum - self.gpu_bedarf() - ram)
    }

    /// Warnung, wenn nach dem Laden fuer andere Programme zu wenig uebrig bleibt
    pub fn zusage_hinweis(&self) -> Option<String> {
        let danach = self.zusage_danach().filter(|mib| *mib < ZUSAGE_UEBRIG_MIB)?;
        let z = self.speicher.zusage;
        let abhilfe = match z.volles_laufwerk {
            Some(l) => format!("Schließe einige oder schaffe Platz auf {l}:, damit die Auslagerungsdatei von Windows wachsen kann."),
            None => "Schließe einige oder erlaube Windows eine größere Auslagerungsdatei.".into(),
        };
        Some(if danach < 0.0 {
            let rest = gb(z.frei + z.wachstum);
            format!(
                "Windows kann allen Programmen zusammen nur noch {rest} GB geben, und Grafikspeicher zählt dabei mit. Für dieses Modell reicht das nicht. {abhilfe}"
            )
        } else {
            let rest = gb(danach);
            format!(
                "Ist das Modell geladen, kann Windows allen anderen Programmen zusammen nur noch {rest} GB geben. Brauchen sie mehr, stürzen sie ab. {abhilfe}"
            )
        })
    }

    pub fn ampel(&self) -> Ampel {
        let (gpu, ram) = (self.gpu_bedarf(), self.ram_bedarf());
        let (gpu_frei, ram_frei) = (self.speicher.gpu_frei, self.speicher.ram_frei);
        // eingeblendete Experten (mmap) darf Windows verdraengen: nur "knapp", nie "passt nicht"
        let weich: f64 = self.ram.iter().filter(|t| t.0 == Teil::Experten && self.modus == Modus::Cache).map(|t| t.1).sum();
        let zusage = self.zusage_danach().unwrap_or(f64::MAX);
        if gpu > gpu_frei * 1.03 || ram - weich > ram_frei * 1.05 || zusage < 0.0 {
            Ampel::Rot
        } else if gpu > gpu_frei || ram > ram_frei * 0.9 || zusage < ZUSAGE_UEBRIG_MIB {
            Ampel::Gelb
        } else {
            Ampel::Gruen
        }
    }
}

/// Was das Modell ausser dem Bildteil braucht, wenn es ganz auf der GPU liegt (MiB)
#[derive(Debug, Clone, Copy, Default)]
struct Bedarf {
    dicht: f64,
    experten: f64,
    kv: f64,
    /// so waechst der KV-Cache mit dem Kontext: KiB je Token
    kv_kib: f64,
    rechen: f64,
    reserve: f64,
}

impl Bedarf {
    /// Was eine Vorhersage dazu braucht
    fn der_vorhersage(art: Vorhersage, a: &Analyse, kontext: u32) -> Bedarf {
        /// darin liegt, was sie dem Modell beim Rechnen abschaut; bei Qwen4 sind es 64 bis 96 MiB
        const PUFFER: f64 = 100.0;
        let (dicht, experten, kv_fest, kv_kib) = match (art, &a.dflash) {
            (Vorhersage::Mtp, _) => (a.mtp.dicht, a.mtp.experten, 0.0, a.mtp_kv_kib),
            (Vorhersage::Dflash, Some(z)) => (z.mib, 0.0, z.kv_mib, z.kv_kib),
            _ => return Bedarf::default(),
        };
        Bedarf { dicht, experten, kv: kv_fest + kv_kib * kontext as f64 / 1024.0, kv_kib, rechen: PUFFER, reserve: 0.0 }
    }

    fn plus(self, b: Bedarf) -> Bedarf {
        Bedarf {
            dicht: self.dicht + b.dicht,
            experten: self.experten + b.experten,
            kv: self.kv + b.kv,
            kv_kib: self.kv_kib + b.kv_kib,
            rechen: self.rechen + b.rechen,
            reserve: self.reserve + b.reserve,
        }
    }

    fn summe(&self) -> f64 {
        self.dicht + self.experten + self.kv + self.rechen + self.reserve
    }
}

pub fn planen(modell: &Modell, a: &Analyse, p: &Profil, messung: Option<&Messung>, speicher: &Speicher) -> Plan {
    let mut plan = Plan { speicher: *speicher, ..Plan::default() };
    let frei = speicher.gpu_frei;
    let (wunsch, fest) = Vorhersage::gewuenscht(a, p);
    let messung = messung.map(|m| m.nur_modell(a, wunsch));
    let ohne = grundbedarf(modell, a, p, messung.as_ref(), &mut plan);
    let mit = ohne.plus(Bedarf::der_vorhersage(wunsch, a, p.kontext));
    // „Auto“ verzichtet lieber auf die Vorhersage, als dass das Modell nicht mehr ganz auf die GPU passt
    let mindestens = if fest { mit } else { ohne };
    let fehlt = mindestens.summe() - frei;
    plan.fehlt_gpu = fehlt.max(0.0);
    // wie viel Kontext ganz auf die GPU passt, wenn alles andere bleibt (der Bildteil darf auf die CPU)
    if mindestens.kv_kib > 0.0 {
        let token = p.kontext as f64 - fehlt * 1024.0 / mindestens.kv_kib;
        let grenze = if a.kontext_max > 0 { a.kontext_max } else { u32::MAX };
        plan.kontext_gpu = ((token.max(0.0) as u64).min(grenze as u64) / 1024 * 1024) as u32;
    }

    plan.modus = match p.modus.as_str() {
        "cpu" => Modus::Cpu,
        _ if !a.ist_moe() => Modus::Gpu,
        "gpu" => Modus::Gpu,
        "cache" => Modus::Cache,
        // lieber den Bildteil auf die CPU als in den (viel langsameren) Experten-Cache
        _ if fehlt <= 0.0 => Modus::Gpu,
        _ => Modus::Cache,
    };
    let auf_gpu = plan.modus == Modus::Gpu;
    let vorhersagen = fest || (auf_gpu && mit.summe() <= frei);
    let b = if vorhersagen { mit } else { ohne };
    plan.vorhersage = if vorhersagen { wunsch } else { Vorhersage::Aus };
    plan.kv_kib = b.kv_kib;
    let ganz = b.summe();
    plan.bild_an = !p.ohne_bild && a.mmproj_mib > 0.0;
    let bild = a.mmproj_mib + BILD_PUFFER_MIB;
    plan.bild_gpu = plan.bild_an
        && match p.bild_ort.as_str() {
            "gpu" => true,
            "cpu" => false,
            _ => auf_gpu && (p.modus != "auto" || ganz + bild <= frei),
        };

    if plan.modus == Modus::Cpu {
        plan.bild_gpu = false;
        let teile = [(Teil::Dicht, b.dicht), (Teil::Experten, b.experten), (Teil::Kv, b.kv), (Teil::Rechen, b.rechen)];
        plan.ram.extend(teile.into_iter().filter(|(_, mib)| *mib > 0.0));
        if plan.bild_an {
            plan.ram.push((Teil::Bild, a.mmproj_mib));
        }
        return restliches(plan, a, p);
    }
    plan.gpu.push((Teil::Dicht, b.dicht));
    let reserve = if auf_gpu {
        if a.ist_moe() {
            plan.gpu.push((Teil::Experten, b.experten));
        } else if ganz > frei {
            plan.hinweise
                .push("Das Modell passt nicht ganz in den freien Grafikspeicher. Kontext verkleinern oder GPU-Layer senken.".into());
        }
        b.reserve
    } else {
        let reserve = b.reserve.max(RESERVE_MIB);
        let bild_gpu = if plan.bild_gpu { bild } else { 0.0 };
        let platz = frei - (b.dicht + b.kv + b.rechen + reserve + bild_gpu);
        cache_planen(&mut plan, b.experten, p, platz);
        reserve
    };
    plan.gpu.push((Teil::Kv, b.kv));
    plan.gpu.push((Teil::Rechen, b.rechen));
    if plan.bild_gpu {
        plan.gpu.push((Teil::Bild, bild));
    } else if plan.bild_an {
        plan.ram.push((Teil::Bild, a.mmproj_mib));
    }
    plan.gpu.push((Teil::Reserve, reserve));
    restliches(plan, a, p)
}

/// Was nicht davon abhaengt, wo das Modell liegt: Engram, Zusagen von Windows, Trainingskontext und die Datei fuer DFlash
fn restliches(mut plan: Plan, a: &Analyse, p: &Profil) -> Plan {
    plan.engram = engram_waehlen(&a.engramme, &p.engram).cloned();
    if let Some(e) = &plan.engram {
        let ort = if p.engram_ablage == "ram" { &mut plan.ram } else { &mut plan.ssd };
        ort.push((Teil::Engram, e.mib));
    }
    plan.hinweise.extend(plan.zusage_hinweis());
    if p.kontext > a.kontext_max && a.kontext_max > 0 {
        plan.hinweise.push(format!("Kontext über dem Trainingswert des Modells ({}).", a.kontext_max));
    }
    if p.mtp == "dflash" {
        let text = match &a.dflash {
            None => "Im Ordner des Modells liegt keine passende DFlash2-Datei. Bis eine da ist, gilt „Auto“.",
            Some(z) if z.veraltet => "Diese DFlash2-Datei ist eine ältere Fassung und rät oft falsch. Mit MTP ist das Modell schneller.",
            Some(_) => return plan,
        };
        plan.hinweise.push(text.into());
    }
    plan
}

/// Bedarf ohne Vorhersage. KV-Cache, Rechenpuffer und Reserve sind gemessen, wenn das Modell schon einmal lief, sonst geschaetzt.
fn grundbedarf(modell: &Modell, a: &Analyse, p: &Profil, messung: Option<&Messung>, plan: &mut Plan) -> Bedarf {
    let (dicht, experten) = (a.dicht_mib - a.mtp.dicht, a.experten_mib - a.mtp.experten);
    // KV je Token: Messung > Eintrag in modelle.json > Schaetzung aus dem GGUF
    let ((kib_q8, kv_fest), kv_quelle) = if let Some(k) = messung.and_then(|m| m.kv_anteile(a)) {
        (k, "gemessen")
    } else if let Some(k) = modell.kv_kib_je_token {
        ((k, 0.0), "modelle.json")
    } else {
        ((a.kv_kib_q8, 0.0), "geschätzt")
    };
    let faktor = kv_faktor(&p.kv);
    let kv_kib = kib_q8 * faktor;
    plan.kv_quelle = kv_quelle;
    let kv = p.kontext as f64 * kv_kib / 1024.0 + kv_fest + fenster_mib(a, p.kontext, p.parameter.ubatch) * faktor;

    let ubatch = p.parameter.ubatch.max(64) as f64;
    let (rechen, quelle) = match messung {
        Some(m) if m.rechen_mib > 0.0 && m.ubatch > 0 => (m.rechen_mib * ubatch / m.ubatch as f64, "gemessen"),
        _ => ((950.0 * ubatch / 2048.0).max(250.0), "geschätzt"),
    };
    plan.rechen_quelle = quelle;

    // Gibt es eine Messung, bei der alles auf der GPU lag und die ihre KV-Werte nennt, gilt deren
    // Gesamtsumme. Was darin mit den Einstellungen von damals gerechnet wurde (KV, Rechenpuffer),
    // nehmen wir heraus und setzen die Werte dieses Profils ein; sonst verfaelscht ein anderer
    // Kontext, ein anderes KV-Format oder ein anderer ubatch die Summe. Der Rest wird zur Reserve.
    let voll_gemessen = messung.filter(|m| m.gpu_modell_mib >= 0.9 * a.gewichte_mib() && m.gpu_gesamt_mib > 0.0 && kv_quelle == "gemessen");
    let Some(m) = voll_gemessen else { return Bedarf { dicht, experten, kv, kv_kib, rechen, reserve: RESERVE_MIB } };
    plan.rechen_quelle = "aus Gesamtmessung";
    let kv_alt = m.kv_mib + m.rs_mib.unwrap_or(0.0);
    let rechen_alt = (m.rechen_mib > 0.0 && m.ubatch > 0).then_some(m.rechen_mib);
    let mut gesamt = m.gpu_gesamt_mib - kv_alt + kv;
    if let Some(alt) = rechen_alt {
        gesamt += rechen - alt;
    }
    let rest = gesamt - (dicht + experten + kv + rechen);
    Bedarf { dicht, experten, kv, kv_kib, rechen: (rechen + rest.min(0.0)).max(0.0), reserve: rest.max(0.0) }
}

/// Experten in den RAM, dazu ein Cache auf der GPU im Platz, der dort bleibt
fn cache_planen(plan: &mut Plan, experten: f64, p: &Profil, platz: f64) {
    let mut cache = if p.cache_mib > 0 { p.cache_mib as f64 } else { platz.min(experten) };
    if cache < CACHE_MINDESTENS_MIB {
        cache = CACHE_MINDESTENS_MIB;
        plan.hinweise.push(format!(
            "Nur {} GB Grafikspeicher frei: der Experten-Cache wird sehr klein, das Modell wird langsam.",
            gb(plan.speicher.gpu_frei)
        ));
    }
    plan.cache_mib = cache.floor();
    plan.gpu.push((Teil::Cache, plan.cache_mib));
    plan.ram.push((Teil::Experten, experten));
    if experten > plan.speicher.ram_frei {
        plan.hinweise.push(format!(
            "Die Experten ({} GB) passen nicht in den freien RAM ({} GB) und werden teils von der SSD nachgelesen. Das wird langsam.",
            gb(experten),
            gb(plan.speicher.ram_frei)
        ));
    }
}

/// Liefe das Modell besser, wenn kein anderes Programm die Grafikkarte belegte?
pub fn besser_allein(modell: &Modell, a: &Analyse, p: &Profil, messung: Option<&Messung>, speicher: &Speicher) -> bool {
    let rechnen = |s: &Speicher| planen(modell, a, p, messung, s);
    let (jetzt, allein) = (rechnen(speicher), rechnen(&speicher.an_gewoehnlichen_tagen()));
    jetzt.modus != allein.modus || (jetzt.ampel() == Ampel::Rot && allein.ampel() != Ampel::Rot)
}

// ---------------------------------------------------------------- Eignung

/// Wie ein Modell, das noch nicht geladen ist, auf diesem PC laufen wuerde
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Eignung {
    /// ganz auf der Grafikkarte
    Gpu,
    /// die Experten zum Teil im Arbeitsspeicher
    Geteilt,
    /// nur mit dem Prozessor
    Cpu,
    /// zu gross
    Nein,
}

/// Mit den Vorgaben eines neuen Profils; der zweite Wert sagt, ob es nur knapp passt
pub fn eignung(a: &Analyse, speicher: &Speicher) -> (Eignung, bool) {
    let mut p = Profil::default();
    if a.kontext_max > 0 {
        p.kontext = p.kontext.min(a.kontext_max);
    }
    for modus in ["auto", "cpu"] {
        p.modus = modus.into();
        let plan = planen(&Modell::default(), a, &p, None, speicher);
        let art = match plan.modus {
            Modus::Gpu => Eignung::Gpu,
            Modus::Cache => Eignung::Geteilt,
            Modus::Cpu => Eignung::Cpu,
        };
        // Experten, die nicht in den Arbeitsspeicher passen, muesste Windows staendig von der SSD nachlesen
        let zu_viele = art == Eignung::Geteilt && a.experten_mib > speicher.ram_frei * 1.2;
        if plan.ampel() != Ampel::Rot && !zu_viele {
            return (art, plan.ampel() == Ampel::Gelb);
        }
    }
    (Eignung::Nein, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyse::tests::zusatz;
    use crate::analyse::{Gewichte, Zusatzmodell};
    use crate::speicher::Zusage;

    #[test]
    fn eignung_vor_dem_laden() {
        let pc = Speicher { gpu_frei: 23_000.0, gpu_gesamt: 24_576.0, ram_frei: 19_600.0, ram_gesamt: 32_700.0, ..Default::default() };
        let moe = |dicht_mib, experten_mib| Analyse { dicht_mib, experten_mib, ..analyse() };
        assert_eq!(eignung(&moe(2_300.0, 17_200.0), &pc), (Eignung::Gpu, false));
        assert_eq!(eignung(&moe(2_300.0, 17_200.0), &Speicher { gpu_frei: 10_000.0, ..pc }), (Eignung::Geteilt, false));
        assert_eq!(eignung(&moe(2_300.0, 22_000.0), &pc), (Eignung::Geteilt, true), "der Arbeitsspeicher reicht kaum");
        assert_eq!(eignung(&moe(8_000.0, 250_000.0), &pc).0, Eignung::Nein, "nicht staendig von der SSD");
        let dicht = |dicht_mib| Analyse { dicht_mib, kv_kib_q8: 60.0, kontext_max: 262_144, ..Default::default() };
        assert_eq!(eignung(&dicht(16_000.0), &pc), (Eignung::Gpu, false));
        assert_eq!(eignung(&dicht(30_000.0), &pc).0, Eignung::Nein);
        let viel_ram = Speicher { ram_frei: 50_000.0, ram_gesamt: 65_000.0, ..pc };
        assert_eq!(eignung(&dicht(30_000.0), &viel_ram), (Eignung::Cpu, false));
        let ohne_karte = Speicher { gpu_frei: 0.0, gpu_gesamt: 0.0, ..pc };
        assert_eq!(eignung(&dicht(700.0), &ohne_karte), (Eignung::Cpu, false));
        assert_eq!(eignung(&moe(2_300.0, 12_000.0), &ohne_karte), (Eignung::Cpu, false));
    }

    /// wie Qwen4: 11 von 41 Schichten mit KV-Cache, MoE
    fn analyse() -> Analyse {
        Analyse {
            dicht_mib: 2_300.0,
            experten_mib: 17_200.0,
            attn_schichten: 11,
            schichten: 41,
            kv_kib_q8: 11.7,
            kontext_max: 1_048_576,
            ..Default::default()
        }
    }

    fn rechnen(kontext: u32, gpu_frei: f64, m: &Messung) -> Plan {
        let s = Speicher { gpu_frei, gpu_gesamt: 24_576.0, ram_frei: 25_000.0, ram_gesamt: 32_700.0, ..Default::default() };
        let p = Profil { kontext, ..Default::default() };
        planen(&Modell::default(), &analyse(), &p, Some(m), &s)
    }

    fn kv(p: &Plan) -> f64 {
        p.gpu.iter().find(|t| t.0 == Teil::Kv).unwrap().1
    }

    fn alt() -> Messung {
        Messung { kontext: 65_536, kv: "q8_0".into(), ubatch: 2048, kv_mib: 913.0, rechen_mib: 675.0, ..Default::default() }
    }

    #[test]
    fn fester_puffer_waechst_nicht_mit_dem_kontext() {
        let neu = Messung { kv_mib: 749.0, rs_mib: Some(164.0), ..alt() };
        for m in [alt(), neu] {
            // beim gemessenen Kontext kommt genau die Messung heraus
            assert!((kv(&rechnen(65_536, 24_000.0, &m)) - 913.0).abs() < 1.0);
            // viermal so viel Kontext: nur der KV-Cache vervierfacht sich
            assert!((kv(&rechnen(262_144, 24_500.0, &m)) - (4.0 * 749.0 + 164.0)).abs() < 5.0);
            assert!((kv(&rechnen(8_192, 24_000.0, &m)) - (749.0 / 8.0 + 164.0)).abs() < 5.0);
        }
    }

    #[test]
    fn genannter_kontext_passt_wirklich_ganz_auf_die_gpu() {
        for frei in [21_500.0, 22_500.0, 23_500.0] {
            let k = rechnen(65_536, frei, &alt()).kontext_gpu;
            assert!(k >= 2048, "{frei}: {k}");
            assert_eq!(rechnen(k, frei, &alt()).modus, Modus::Gpu, "{k} muss passen");
            assert_eq!(rechnen(k + 2048, frei, &alt()).modus, Modus::Cache, "{k} + 2048 darf nicht mehr passen");
        }
        let p = rechnen(65_536, 18_000.0, &alt());
        assert_eq!((p.modus, p.kontext_gpu), (Modus::Cache, 0));
        assert!(p.fehlt_gpu > 2_500.0);
    }

    #[test]
    fn windows_muss_das_modell_auch_zusagen_koennen() {
        let mit = |zusage| planen(&Modell::default(), &analyse(), &profil("aus"), None, &Speicher { zusage, ..frei(23_000.0) });
        let hinweis = |zusage| mit(zusage).hinweise.join(" ");
        let braucht = mit(Zusage::default()).gpu_bedarf();
        assert_eq!(hinweis(Zusage::default()), "", "unbekannt: keine Warnung auf Verdacht");
        assert_eq!(hinweis(Zusage { frei: braucht + 5_000.0, ..Default::default() }), "");
        assert_eq!(hinweis(Zusage { frei: 1_000.0, wachstum: braucht + 4_000.0, volles_laufwerk: None }), "", "die Datei kann wachsen");
        let knapp = Zusage { frei: braucht, wachstum: 2_048.0, volles_laufwerk: Some('C') };
        assert!(hinweis(knapp).contains("nur noch 2,0 GB") && hinweis(knapp).contains("Platz auf C:"), "{}", hinweis(knapp));
        assert_eq!(mit(knapp).ampel(), Ampel::Gelb);
        let zu_wenig = Zusage { frei: braucht - 1_000.0, ..Default::default() };
        assert!(hinweis(zu_wenig).contains("reicht das nicht") && hinweis(zu_wenig).contains("größere Auslagerungsdatei"));
        assert_eq!(mit(zu_wenig).ampel(), Ampel::Rot);
    }

    #[test]
    fn warten_auf_comfyui_nur_wenn_es_hilft() {
        let besser = |modus: &str, gpu_frei| {
            besser_allein(&Modell::default(), &analyse(), &Profil { modus: modus.into(), ..profil("aus") }, None, &frei(gpu_frei))
        };
        assert!(!besser("auto", 23_000.0), "passt schon jetzt");
        assert!(besser("auto", 3_000.0), "sonst laege es im RAM");
        assert!(besser("gpu", 3_000.0), "sonst passte es nicht");
        assert!(!besser("cpu", 3_000.0) && !besser("cache", 9_000.0), "braucht die Karte nicht ganz");
    }

    #[test]
    fn nur_prozessor_laesst_die_gpu_frei() {
        let s = Speicher { gpu_frei: 100.0, gpu_gesamt: 24_576.0, ram_frei: 25_000.0, ram_gesamt: 32_700.0, ..Default::default() };
        let a = Analyse { mmproj_mib: 800.0, hat_mtp: true, ..analyse() };
        let p = Profil { modus: "cpu".into(), bild_ort: "gpu".into(), ..Default::default() };
        let plan = planen(&Modell::default(), &a, &p, None, &s);
        assert_eq!((plan.modus, plan.gpu_bedarf(), plan.bild_gpu, plan.vorhersage), (Modus::Cpu, 0.0, false, Vorhersage::Aus));
        assert!(plan.ram_bedarf() > 20_300.0 && plan.ampel() != Ampel::Rot);
        // hier rechnet der Prozessor mit den Experten, sie muessen wirklich in den RAM passen
        let wenig = planen(&Modell::default(), &a, &p, None, &Speicher { ram_frei: 8_000.0, ..s });
        assert_eq!(wenig.ampel(), Ampel::Rot);
    }

    #[test]
    fn gesamtmessung_wird_zur_reserve() {
        let m = |gpu_gesamt_mib| Messung { gpu_modell_mib: 19_500.0, gpu_gesamt_mib, ..alt() };
        let teil = |p: &Plan, t| p.gpu.iter().find(|x| x.0 == t).unwrap().1;
        for gesamt in [21_500.0, 20_700.0] {
            let p = rechnen(65_536, 24_000.0, &m(gesamt));
            assert!((p.gpu_bedarf() - gesamt).abs() < 0.01, "die Summe ist die gemessene");
            assert_eq!(p.rechen_quelle, "aus Gesamtmessung");
        }
        // weniger gemessen, als das Protokoll nennt: doppelt gelistete Puffer fallen weg, nicht die Gewichte
        let p = rechnen(65_536, 24_000.0, &m(20_700.0));
        assert_eq!(teil(&p, Teil::Reserve), 0.0);
        assert!(teil(&p, Teil::Rechen) < 675.0 && teil(&p, Teil::Dicht) == 2_300.0);
    }

    #[test]
    fn anderes_kv_format_verfaelscht_die_gesamtmessung_nicht() {
        let m = Messung { gpu_modell_mib: 19_500.0, gpu_gesamt_mib: 21_500.0, ..alt() };
        let s = Speicher { gpu_frei: 40_000.0, gpu_gesamt: 49_152.0, ram_frei: 25_000.0, ram_gesamt: 32_700.0, ..Default::default() };
        let p = Profil { kontext: 65_536, kv: "f16".into(), ..Default::default() };
        let plan = planen(&Modell::default(), &analyse(), &p, Some(&m), &s);
        let kv_neu = kv(&plan);
        assert!(kv_neu > 1_500.0 && kv_neu < 1_700.0, "{kv_neu}");
        // gemessener KV-Anteil (913) wird durch den neuen ersetzt, nicht nur die Kontextdifferenz ergaenzt
        assert!((plan.gpu_bedarf() - (21_500.0 - 913.0 + kv_neu)).abs() < 0.01, "{}", plan.gpu_bedarf());
    }

    #[test]
    fn anderer_ubatch_verfaelscht_die_gesamtmessung_nicht() {
        let m = Messung { gpu_modell_mib: 19_500.0, gpu_gesamt_mib: 21_500.0, ..alt() };
        let s = Speicher { gpu_frei: 40_000.0, gpu_gesamt: 49_152.0, ram_frei: 25_000.0, ram_gesamt: 32_700.0, ..Default::default() };
        let parameter = crate::konfig::Parameter { ubatch: 4096, ..Default::default() };
        let p = Profil { kontext: 65_536, parameter, ..Default::default() };
        let plan = planen(&Modell::default(), &analyse(), &p, Some(&m), &s);
        let rechen = plan.gpu.iter().find(|t| t.0 == Teil::Rechen).unwrap().1;
        assert_eq!(rechen, 1_350.0);
        // Rechenpuffer waechst mit dem ubatch: 675 -> 1350
        assert!((plan.gpu_bedarf() - (21_500.0 - 675.0 + 1_350.0)).abs() < 0.01, "{}", plan.gpu_bedarf());
    }

    #[test]
    fn kv_format_wechsel_ohne_gemessenen_rechenpuffer() {
        // die Messung nennt KV-Werte, aber keinen Rechenpuffer: der KV-Anteil muss trotzdem ersetzt werden
        let m = Messung { gpu_modell_mib: 19_500.0, gpu_gesamt_mib: 21_500.0, rechen_mib: 0.0, ..alt() };
        let s = Speicher { gpu_frei: 40_000.0, gpu_gesamt: 49_152.0, ram_frei: 25_000.0, ram_gesamt: 32_700.0, ..Default::default() };
        let p = Profil { kontext: 65_536, kv: "f16".into(), ..Default::default() };
        let plan = planen(&Modell::default(), &analyse(), &p, Some(&m), &s);
        let kv_neu = kv(&plan);
        assert!(kv_neu > 1_500.0 && kv_neu < 1_700.0, "{kv_neu}");
        assert!((plan.gpu_bedarf() - (21_500.0 - 913.0 + kv_neu)).abs() < 0.01, "{}", plan.gpu_bedarf());
    }

    #[test]
    fn unvollstaendige_messung_gilt_nicht_als_gesamtmessung() {
        // ohne KV-Werte in der Messung darf deren Gesamtsumme nicht fortgeschrieben werden
        let m = Messung { gpu_modell_mib: 19_500.0, gpu_gesamt_mib: 21_500.0, kv_mib: 0.0, ..alt() };
        let s = Speicher { gpu_frei: 40_000.0, gpu_gesamt: 49_152.0, ram_frei: 25_000.0, ram_gesamt: 32_700.0, ..Default::default() };
        let p = Profil { kontext: 65_536, ..Default::default() };
        let plan = planen(&Modell::default(), &analyse(), &p, Some(&m), &s);
        assert_ne!(plan.rechen_quelle, "aus Gesamtmessung");
        // Gewichte + geschaetzter KV + gemessener Rechenpuffer + Reserve
        let erwartet = 19_500.0 + 748.8 + 675.0 + 512.0;
        assert!((plan.gpu_bedarf() - erwartet).abs() < 0.5, "{}", plan.gpu_bedarf());
    }

    #[test]
    fn protokoll_trennt_kv_und_zustand() {
        let t = "load_tensors: CUDA0 model buffer size = 19000.00 MiB\nx: CUDA0 KV buffer size = 748.00 MiB\n\
                 y: CUDA0 RS buffer size = 164.00 MiB\nz: CUDA0 compute buffer size = 674.50 MiB\nCPU KV buffer size = 9.00 MiB";
        let puffer = Puffer { modell: 19000.0, kv: 748.0, rs: 164.0, rechen: 674.5 };
        assert_eq!(protokoll_auswerten(t), Some(puffer));
        assert_eq!(protokoll_auswerten("nichts"), None);
        // eine Vorhersage nennt ihren eigenen Rechenpuffer, sie teilt ihn aber mit dem Modell
        let mehr = format!("{t}\nz: CUDA0 compute buffer size = 426.50 MiB\nz: CUDA0 compute buffer size = 674.50 MiB");
        assert_eq!(protokoll_auswerten(&mehr), Some(puffer));
        let zwei_karten = format!("{t}\nz: CUDA1 compute buffer size = 300.00 MiB");
        assert_eq!(protokoll_auswerten(&zwei_karten), Some(Puffer { rechen: 974.5, ..puffer }));
    }

    /// Qwen4 mit beiden Vorhersagen: MTP im Modell, DFlash2 daneben
    fn mit_vorhersagen() -> Analyse {
        Analyse {
            hat_mtp: true,
            mtp: Gewichte { dicht: 38.0, experten: 528.0, engram: 0.0 },
            mtp_kv_kib: 2.0,
            dflash: Some(zusatz()),
            ..analyse()
        }
    }

    fn profil(mtp: &str) -> Profil {
        Profil { kontext: 65_536, mtp: mtp.into(), ..Default::default() }
    }

    fn frei(gpu_frei: f64) -> Speicher {
        Speicher { gpu_frei, gpu_gesamt: 24_576.0, ram_frei: 25_000.0, ram_gesamt: 32_700.0, ..Default::default() }
    }

    #[test]
    fn womit_vorhergesagt_wird() {
        let alles = mit_vorhersagen();
        let veraltet = Analyse { dflash: Some(Zusatzmodell { veraltet: true, ..zusatz() }), ..alles.clone() };
        let nur_mtp = Analyse { dflash: None, ..alles.clone() };
        let nichts = Analyse { hat_mtp: false, ..nur_mtp.clone() };
        let art = |a: &Analyse, mtp: &str| Vorhersage::gewuenscht(a, &profil(mtp));
        assert_eq!(art(&alles, "auto"), (Vorhersage::Dflash, false), "die Datei liegt nicht umsonst da");
        assert_eq!(art(&veraltet, "auto"), (Vorhersage::Mtp, false), "eine schlechte Datei nicht von selbst nehmen");
        assert_eq!(art(&veraltet, "dflash"), (Vorhersage::Dflash, true));
        assert_eq!(art(&alles, "an"), (Vorhersage::Mtp, true));
        assert_eq!(art(&alles, "aus"), (Vorhersage::Aus, true));
        assert_eq!(art(&nur_mtp, "dflash"), (Vorhersage::Mtp, false), "Datei weg: wie auto");
        assert_eq!(art(&nichts, "an"), (Vorhersage::Aus, false));

        let hinweise = |a: &Analyse, mtp: &str| planen(&Modell::default(), a, &profil(mtp), None, &frei(23_000.0)).hinweise.join(" ");
        assert_eq!(hinweise(&alles, "dflash"), "");
        assert!(hinweise(&nur_mtp, "dflash").contains("keine passende") && hinweise(&veraltet, "dflash").contains("ältere Fassung"));
        assert_eq!(hinweise(&veraltet, "auto") + &hinweise(&nur_mtp, "auto"), "");
    }

    /// Die Zahlen sind an Qwen4 gemessen: 20.263 MiB ohne, 21.040 mit MTP und 20.744 mit DFlash2
    #[test]
    fn messung_gilt_auch_fuer_eine_andere_vorhersage() {
        let a = mit_vorhersagen();
        let gemessen = |vorhersage, gpu_gesamt_mib| {
            let kv_mib = if vorhersage == Some(Vorhersage::Mtp) { 1_010.0 } else { 865.0 };
            Messung { kv_mib, rs_mib: Some(68.0), gpu_modell_mib: 19_000.0, gpu_gesamt_mib, vorhersage, ..alt() }
        };
        let bedarf = |m: &Messung, mtp: &str| planen(&Modell::default(), &a, &profil(mtp), Some(m), &frei(23_000.0)).gpu_bedarf();
        let echt = [("aus", Vorhersage::Aus, 20_263.0), ("an", Vorhersage::Mtp, 21_040.0), ("dflash", Vorhersage::Dflash, 20_744.0)];
        for (_, art, gesamt) in echt {
            for (mtp, _, erwartet) in echt {
                let b = bedarf(&gemessen(Some(art), gesamt), mtp);
                assert!((b - erwartet).abs() < 80.0, "gemessen mit {art:?}, geplant mit {mtp}: {b:.0} statt {erwartet:.0}");
            }
        }
        // eine alte Messung nennt die Art nicht: dann war es MTP, ausser das Profil will gar keine
        let alte = Messung { kv_mib: 1_010.0, ..gemessen(None, 21_040.0) };
        assert!((bedarf(&alte, "an") - 21_040.0).abs() < 1.0);
        assert!((bedarf(&alte, "dflash") - 20_744.0).abs() < 80.0);
        assert!((bedarf(&Messung { gpu_gesamt_mib: 20_263.0, ..gemessen(None, 0.0) }, "aus") - 20_263.0).abs() < 1.0);
    }

    /// Gemessen an Qwen4 mit DFlash2: 20.744 MiB ohne Bildteil, mit ihm 1.126 mehr
    #[test]
    fn bildteil_zaehlt_nach_einer_messung_nicht_doppelt() {
        let a = Analyse { mmproj_mib: 861.0, ..mit_vorhersagen() };
        let plan =
            |ohne_bild, m: &Messung| planen(&Modell::default(), &a, &Profil { ohne_bild, ..profil("dflash") }, Some(m), &frei(23_000.0));
        let puffer = Puffer { modell: 19_056.0, kv: 861.0, rs: 71.0, rechen: 402.0 };
        let ohne = Messung::neu(&profil("dflash"), puffer, 20_744.0, Vorhersage::Dflash, 0.0);
        let mit = Messung::neu(&profil("dflash"), puffer, 21_870.0, Vorhersage::Dflash, plan(false, &ohne).bild_gpu_mib());
        for m in [&ohne, &mit] {
            assert!((plan(true, m).gpu_bedarf() - 20_744.0).abs() < 1.0);
            assert!((plan(false, m).gpu_bedarf() - 21_870.0).abs() < 1.0);
        }
        // volle Karte: der Zuwachs ist kleiner, als die Puffer zusammen gross sind
        let voll = Messung::neu(&profil("dflash"), puffer, 20_900.0, Vorhersage::Dflash, 1_126.0);
        assert_eq!(voll.gpu_gesamt_mib, 21_766.0);
    }

    #[test]
    fn auto_verzichtet_eher_auf_die_vorhersage_als_auf_die_gpu() {
        let a = mit_vorhersagen();
        let plan = |mtp: &str, gpu_frei| planen(&Modell::default(), &a, &profil(mtp), None, &frei(gpu_frei));
        let (ohne, mit) = (plan("aus", 24_000.0).gpu_bedarf(), plan("auto", 24_000.0).gpu_bedarf());
        assert!((mit - ohne - 510.0).abs() < 20.0, "{ohne} {mit}");
        let knapp = plan("auto", (ohne + mit) / 2.0);
        assert_eq!((knapp.modus, knapp.vorhersage), (Modus::Gpu, Vorhersage::Aus));
        let zu_wenig = plan("auto", ohne - 100.0);
        assert_eq!((zu_wenig.modus, zu_wenig.vorhersage), (Modus::Cache, Vorhersage::Aus));
        // selbst gewaehlt bleibt sie, auch neben dem Experten-Cache
        let gewaehlt = plan("dflash", (ohne + mit) / 2.0);
        assert_eq!((gewaehlt.modus, gewaehlt.vorhersage), (Modus::Cache, Vorhersage::Dflash));

        // der genannte Kontext passt auch mit fest gewaehlter Vorhersage; MTP hat einen eigenen KV-Cache
        for mtp in ["auto", "an", "dflash"] {
            let k = plan(mtp, 21_500.0).kontext_gpu;
            let modus = |kontext| planen(&Modell::default(), &a, &Profil { kontext, ..profil(mtp) }, None, &frei(21_500.0)).modus;
            assert!(k >= 8192, "{mtp}: {k}");
            assert_eq!((modus(k), modus(k + 2048)), (Modus::Gpu, Modus::Cache), "{mtp}: {k}");
        }
    }
}
