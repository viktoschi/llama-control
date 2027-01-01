//! Modelle von audio.cpp auf diesem PC. Fertige Pakete erkennt man an ihrer Begleitdatei im Modellordner, selbst umgewandelte
//! Dateien an ihrem Kopf. Name, Aufgaben und Sprachen stehen in `model_specs` neben dem Programm.

use crate::gguf::{Gguf, Wert};
use crate::threads::sperren;
use crate::{felder, konfig, system};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Tonart {
    Stimme,
    Diktat,
    Musik,
    Werkzeug,
}

impl Tonart {
    pub fn name(self) -> &'static str {
        match self {
            Tonart::Stimme => "Stimme",
            Tonart::Diktat => "Diktat",
            Tonart::Musik => "Musik",
            Tonart::Werkzeug => "Werkzeug",
        }
    }

    /// So nennt LiteLLM Modelle, die Programme ueber die OpenAI-Schnittstelle benutzen koennen
    pub fn litellm(self) -> Option<&'static str> {
        match self {
            Tonart::Stimme => Some("audio_speech"),
            Tonart::Diktat => Some("audio_transcription"),
            _ => None,
        }
    }

    fn von(kategorie: &str) -> Tonart {
        match kategorie {
            "tts" => Tonart::Stimme,
            "asr" => Tonart::Diktat,
            "audio_generation" => Tonart::Musik,
            _ => Tonart::Werkzeug,
        }
    }
}

/// Ein Modell auf diesem PC
#[derive(Debug, Clone, PartialEq)]
pub struct Tonmodell {
    /// Name des Pakets, etwa „chatterbox_q8_0“, bei eigenen der Datei
    pub id: String,
    /// etwa „chatterbox“
    pub familie: String,
    pub name: String,
    pub art: Tonart,
    pub sprachen: Vec<String>,
    /// Bytes
    pub groesse: u64,
    /// dafuer laedt es audio.cpp („tts“, „asr“, „gen“ …)
    pub(super) aufgabe: String,
    pub(super) dateien: Vec<PathBuf>,
    /// liefert den Ton auch schon, waehrend es noch rechnet
    pub(super) im_fluss: bool,
    /// selbst umgewandelt; audio.cpp kennt dann kein Paket, nur die Datei
    pub(super) eigen: bool,
}

/// Ein Modell zum Herunterladen
pub struct Vorschlag {
    pub id: &'static str,
    pub name: &'static str,
    pub art: Tonart,
    pub zweck: &'static str,
    pub gb: f64,
    pub lizenz: &'static str,
}

/// Fuer jede Aufgabe eins, das auf eine Grafikkarte mit 8 GB passt; alle weiteren zeigt audio.cpp im Browser
pub const VORSCHLAEGE: &[Vorschlag] = &[
    Vorschlag {
        id: "chatterbox_q8_0",
        name: "Chatterbox",
        art: Tonart::Stimme,
        zweck: "Liest Texte in 21 Sprachen vor, mit der Stimme aus einer kurzen Aufnahme",
        gb: 2.1,
        lizenz: "MIT",
    },
    Vorschlag {
        id: "pocket_tts_german_q8_0",
        name: "Pocket TTS Deutsch",
        art: Tonart::Stimme,
        zweck: "Klein und sehr schnell, auch ohne Grafikkarte; bringt fertige Stimmen mit",
        gb: 0.3,
        lizenz: "CC BY 4.0",
    },
    Vorschlag {
        id: "supertonic_3_q8_0",
        name: "Supertonic 3",
        art: Tonart::Stimme,
        zweck: "Winzig und schnell, 31 Sprachen, zehn fertige Stimmen",
        gb: 0.2,
        lizenz: "OpenRAIL-M",
    },
    Vorschlag {
        id: "voxcpm2_q8_0",
        name: "VoxCPM2",
        art: Tonart::Stimme,
        zweck: "Klingt sehr natürlich, 30 Sprachen; Stimme aus einer Aufnahme oder nach Beschreibung",
        gb: 3.0,
        lizenz: "Apache 2.0",
    },
    Vorschlag {
        id: "cohere_transcribe_2_nano_q8_0",
        name: "Cohere Transcribe 2 Nano",
        art: Tonart::Diktat,
        zweck: "Schreibt mit, was in einer Aufnahme gesagt wird (WAV)",
        gb: 0.5,
        lizenz: "Apache 2.0",
    },
    Vorschlag {
        id: "tinyasr_fr_de_q4_0",
        name: "TinyASR Deutsch/Französisch",
        art: Tonart::Diktat,
        zweck: "Winzig (41 MB), rechnet ohne Grafikkarte: schreibt Deutsch und Französisch mit Satzzeichen",
        gb: 0.0414,
        lizenz: "GPL-3.0-or-later (Gewichte)",
    },
    Vorschlag {
        id: "tinyasr_en_ru_uk_q4_0",
        name: "TinyASR Englisch/Russisch",
        art: Tonart::Diktat,
        zweck: "Winzig (43 MB), rechnet ohne Grafikkarte: Englisch, Russisch und Ukrainisch mit Satzzeichen",
        gb: 0.0427,
        lizenz: "GPL-3.0-or-later (Gewichte)",
    },
    Vorschlag {
        id: "ace_music_v1_flash_q8_0",
        name: "ACE Music V1 Flash",
        art: Tonart::Musik,
        zweck: "Ganze Lieder mit Gesang aus Beschreibung und Liedtext, frei bis 500.000 $ Umsatz",
        gb: 6.8,
        lizenz: "frei bis 500.000 $ Umsatz",
    },
    Vorschlag {
        id: "soulx_singer_svc_q8_0",
        name: "SoulX-Singer",
        art: Tonart::Musik,
        zweck: "Singt ein vorhandenes Lied mit einer anderen Stimme nach",
        gb: 1.6,
        lizenz: "Apache 2.0",
    },
    Vorschlag {
        id: "htdemucs_f16",
        name: "HTDemucs",
        art: Tonart::Musik,
        zweck: "Trennt ein Lied in Gesang, Schlagzeug, Bass und den Rest",
        gb: 0.1,
        lizenz: "MIT",
    },
];

static MODELLE: LazyLock<Mutex<Vec<Tonmodell>>> = LazyLock::new(|| Mutex::new(lesen()));

/// Alle Modelle auf diesem PC; liest beim ersten Mal die Platte, danach gilt der Stand von `neu_lesen`
pub fn alle() -> Vec<Tonmodell> {
    sperren(&MODELLE).clone()
}

/// true, wenn sich etwas geaendert hat
pub fn neu_lesen() -> bool {
    let neu = lesen();
    let mut bisher = sperren(&MODELLE);
    let geaendert = *bisher != neu;
    *bisher = neu;
    geaendert
}

/// Was Programme ueber die Weiche benutzen koennen; ohne audio.cpp nichts
pub fn angebotene() -> Vec<Tonmodell> {
    if !super::eingerichtet() {
        return Vec::new();
    }
    alle().into_iter().filter(|m| m.art.litellm().is_some()).collect()
}

fn lesen() -> Vec<Tonmodell> {
    im_ordner(&konfig::audio_modelle(), &konfig::audio_ordner().join("model_specs"))
}

fn im_ordner(modelle: &Path, beschreibungen: &Path) -> Vec<Tonmodell> {
    let json = |p: &Path| serde_json::from_slice::<Value>(&std::fs::read(p).ok()?).ok();
    let dateien = system::dateien_unter(modelle);
    let mit = |anfang: &str, ende: &str| -> Vec<&PathBuf> {
        let passt = |name: String| name.starts_with(anfang) && name.ends_with(ende);
        dateien.iter().filter(|p| passt(system::name_klein(p))).collect()
    };
    let (begleiter, ggufs) = (mit(".audiocpp-package-", ".json"), mit("", ".gguf"));
    if begleiter.is_empty() && ggufs.is_empty() {
        return Vec::new();
    }
    let familien: Vec<Value> = system::dateien_in(beschreibungen).filter_map(|p| json(&p)).collect();
    let mut gefunden: Vec<Tonmodell> = begleiter.iter().filter_map(|p| paket(&json(p)?, p, &familien, modelle)).collect();
    for datei in ggufs {
        let bekannt = |m: &Tonmodell| m.dateien.contains(datei) || datei.file_stem().is_some_and(|n| *n == *m.id);
        if !gefunden.iter().any(bekannt) {
            gefunden.extend(eigenes(datei, &familien));
        }
    }
    gefunden.sort_by(|a, b| (a.art as u8, &a.name).cmp(&(b.art as u8, &b.name)));
    gefunden
}

fn texte(v: &Value, feld: &str) -> Vec<String> {
    felder::liste(v, feld).iter().filter_map(Value::as_str).map(String::from).collect()
}

fn im_fluss(familie: &Value) -> bool {
    felder::liste(familie, "modes").iter().any(|m| m == "streaming")
}

/// Mit audio.cpp heruntergeladen: Die Begleitdatei nennt Paket und Dateien. Aeltere Fassungen schreiben den Pfad ab
/// dem Modellordner, neuere nur den Namen neben die Begleitdatei.
fn paket(begleiter: &Value, begleiter_pfad: &Path, familien: &[Value], ordner: &Path) -> Option<Tonmodell> {
    let id = felder::text(begleiter, "package_id");
    let in_familie = |f: &Value| felder::liste(f, "packages").iter().find(|p| felder::text(p, "id") == id).cloned();
    let (f, beschreibung) = familien.iter().find_map(|f| Some((f, in_familie(f)?)))?;
    let art = Tonart::von(felder::text(f, "category"));
    let dateien = begleiter.get("files").and_then(Value::as_object);
    let daneben = begleiter_pfad.parent().unwrap_or(ordner);
    Some(Tonmodell {
        id: id.into(),
        familie: felder::text(f, "family").into(),
        name: anzeigename(id, felder::text(f, "display_name"), felder::text(&beschreibung, "display_name")),
        art,
        sprachen: if felder::text(f, "family") == "tinyasr" {
            sprachen_tinyasr(id).unwrap_or_else(|| sprachen(id, texte(f, "languages")))
        } else {
            sprachen(id, texte(f, "languages"))
        },
        groesse: dateien.into_iter().flat_map(|d| d.values()).filter_map(|d| felder::zahl(d, "size")).sum(),
        aufgabe: aufgabe(id, art, &texte(f, "tasks")),
        dateien: dateien
            .into_iter()
            .flat_map(|d| d.keys())
            .map(|name| Some(ordner.join(name)).filter(|p| p.exists()).unwrap_or_else(|| daneben.join(name)))
            .collect(),
        im_fluss: im_fluss(f),
        eigen: false,
    })
}

/// Mit audiocpp_gguf umgewandelt, etwa ein eigenes Training: Familie und Name stehen im Kopf der Datei
fn eigenes(datei: &Path, familien: &[Value]) -> Option<Tonmodell> {
    let kopf = Gguf::einzeln(datei).ok().filter(|g| g.architektur() == "audiocpp")?;
    let text = |feld: &str| kopf.meta.get(feld).and_then(Wert::text).unwrap_or("");
    let f = familien.iter().find(|f| felder::text(f, "family") == text("audiocpp.model_spec.family"))?;
    let id = datei.file_stem()?.to_string_lossy().into_owned();
    let art = Tonart::von(felder::text(f, "category"));
    Some(Tonmodell {
        familie: felder::text(f, "family").into(),
        name: Some(text("general.name")).filter(|n| !n.is_empty()).unwrap_or(&id).into(),
        art,
        sprachen: sprachen(&id, texte(f, "languages")),
        groesse: datei.metadata().map_or(0, |m| m.len()),
        aufgabe: aufgabe(&id, art, &texte(f, "tasks")),
        dateien: vec![datei.into()],
        im_fluss: im_fluss(f),
        eigen: true,
        id,
    })
}

/// Wofuer audio.cpp das Modell laden soll. Manche Familien koennen mehreres; dann verraet es der Name
/// („soulx_singer_svc_q8_0“), sonst gilt, was fuer die Art ueblich ist. In Anfragen heissen einige Aufgaben anders als in der
/// Beschreibung.
fn aufgabe(id: &str, art: Tonart, kann: &[String]) -> String {
    let kann_es = |a: &&str| kann.iter().any(|k| k == a);
    let ueblich: &[&str] = match art {
        Tonart::Stimme => &["tts"],
        Tonart::Diktat => &["asr"],
        Tonart::Musik => &["music", "sfx"],
        Tonart::Werkzeug => &[],
    };
    let im_namen = id.split(['_', '-']).find(kann_es);
    let gewaehlt = im_namen.or_else(|| ueblich.iter().copied().find(kann_es)).or(kann.first().map(String::as_str));
    match gewaehlt.or(ueblich.first().copied()).unwrap_or("tts") {
        "music" | "sfx" | "edit" | "audio_generation" => "gen",
        "clone" => "clon",
        "design" => "vdes",
        "speaker" => "spk",
        "wake_word" => "wake",
        "classify" => "cls",
        sonst => sonst,
    }
    .into()
}

/// Kuerzel der Sprachen. Pocket TTS hat fuer jede ein eigenes Modell, dann zaehlt nur die im Namen.
fn sprachen(id: &str, familie: Vec<String>) -> Vec<String> {
    const NAMEN: [(&str, &str); 7] = [
        ("de", "german"),
        ("el", "greek"),
        ("en", "english"),
        ("es", "spanish"),
        ("fr", "french"),
        ("it", "italian"),
        ("pt", "portuguese"),
    ];
    let im_namen = |name: &str| id.split(['_', '-']).any(|wort| wort.eq_ignore_ascii_case(name));
    match NAMEN.iter().find(|(_, name)| im_namen(name)) {
        Some((kurz, _)) => vec![kurz.to_string()],
        None => familie.into_iter().filter(|s| s != "language_agnostic").collect(),
    }
}

/// TinyASR hat ein Paket fuer mehrere Sprachen zugleich; welche, steht in seiner Kennung („tinyasr_fr_de_q4_0“ -> fr, de)
fn sprachen_tinyasr(id: &str) -> Option<Vec<String>> {
    let mut teile = id.strip_prefix("tinyasr_")?.split('_');
    let sprachen: Vec<String> = teile
        .by_ref()
        .take_while(|t| !(t.starts_with('q') || t.starts_with('f')) || !t.chars().skip(1).any(|c| c.is_ascii_digit()))
        .filter(|t| t.len() == 2 && t.chars().all(|c| c.is_ascii_alphabetic()))
        .map(String::from)
        .collect();
    (!sprachen.is_empty()).then_some(sprachen)
}

/// Unter welchem Namen wir ein Modell kennen, das im Browser geladen wurde: Dort heisst es manchmal anders, sein Pfad verraet es
pub(super) fn gemeint(modelle: &[Tonmodell], id: &str, pfad: &Path) -> String {
    let bekannt = modelle.iter().find(|m| m.id == id).or_else(|| modelle.iter().find(|m| m.dateien.iter().any(|d| d == pfad)));
    bekannt.map_or(id, |m| &m.id).into()
}

/// Unsere Vorschlaege heissen ueberall gleich. Von den uebrigen Paketen nennen manche nur ihre Fassung („Nano GGUF Q8_0“),
/// die bekommen den Namen der Familie davor.
fn anzeigename(id: &str, familie: &str, paket: &str) -> String {
    if let Some(v) = VORSCHLAEGE.iter().find(|v| v.id == id) {
        return v.name.into();
    }
    let anfang = familie.split([' ', '-']).next().unwrap_or("").to_lowercase();
    let name = if paket.to_lowercase().contains(&anfang) { paket.into() } else { format!("{familie} {paket}") };
    // das Dateiformat haben alle, es sagt niemandem etwas
    name.split_whitespace().filter(|w| *w != "GGUF").collect::<Vec<_>>().join(" ")
}

/// Modell zu einer Anfrage: sein Name oder nur dessen Anfang („chatterbox“). Passen mehrere, gilt das geladene, sonst das
/// erste. Ohne Namen passen alle seiner Art, ebenso bei denen, die viele Programme fuer OpenAI fest eingestellt haben („tts-1“,
/// „whisper-1“).
pub(super) fn finden(modelle: &[Tonmodell], art: Tonart, name: &str, geladen: Option<&str>) -> Result<Tonmodell, String> {
    let gleich = |s: &str| s.to_lowercase().replace(['-', '.', ' '], "_");
    let von_openai = ["tts-1", "whisper-1", "gpt-"].iter().any(|n| name.starts_with(n));
    let name = if von_openai { String::new() } else { gleich(name) };
    let mut passende: Vec<&Tonmodell> = modelle.iter().filter(|m| m.art == art).collect();
    passende.sort_by_key(|m| Some(m.id.as_str()) != geladen);
    let genau = passende.iter().find(|m| gleich(&m.id) == name);
    if let Some(m) = genau.or_else(|| passende.iter().find(|m| gleich(&m.id).starts_with(&name))) {
        return Ok((*m).clone());
    }
    if passende.is_empty() {
        return Err(format!("Für {} ist noch kein Modell auf diesem PC (Reiter „audio.cpp“).", art.name()));
    }
    let ids: Vec<&str> = passende.iter().map(|m| m.id.as_str()).collect();
    Err(format!("Unbekanntes Modell `{name}`. Für {} vorhanden: {}.", art.name(), ids.join(", ")))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::gguf::tests::fuer_audiocpp;
    use serde_json::json;

    /// Irgendein Paket zum Rechnen und Vergleichen
    pub fn irgendeins(id: &str, mib: u64) -> Tonmodell {
        Tonmodell {
            id: id.into(),
            familie: id.split('_').next().unwrap_or("").into(),
            name: id.into(),
            art: Tonart::Stimme,
            sprachen: vec![system::sprache()],
            groesse: mib * 1_048_576,
            aufgabe: "tts".into(),
            dateien: Vec::new(),
            im_fluss: false,
            eigen: false,
        }
    }

    /// Ein Modellordner mit Chatterbox, Cohere und einer eigenen Stimme, daneben die Beschreibungen
    pub fn beispiel(wurzel: &Path) {
        let schreiben = |pfad: &str, wert: Value| {
            let pfad = wurzel.join(pfad);
            std::fs::create_dir_all(pfad.parent().unwrap()).unwrap();
            std::fs::write(pfad, wert.to_string()).unwrap();
        };
        schreiben(
            "model_specs/chatterbox.json",
            json!({"family": "chatterbox", "display_name": "Chatterbox", "category": "tts", "languages": ["de", "en"],
                   "tasks": ["clone", "tts"], "modes": ["offline"], "packages": [{"id": "chatterbox_q8_0"}, {"id": "chatterbox_f16"}]}),
        );
        schreiben(
            "model_specs/cohere_asr2.json",
            json!({"family": "cohere_asr2", "display_name": "Cohere Transcribe 2.0", "category": "asr", "languages": ["de"],
                   "modes": ["offline", "streaming"],
                   "packages": [{"id": "cohere_transcribe_2_q8_0", "display_name": "GGUF Q8_0"}]}),
        );
        schreiben(
            "models/Chatterbox-GGUF/.audiocpp-package-chatterbox_q8_0.json",
            json!({"package_id": "chatterbox_q8_0",
                   "files": {"Chatterbox-GGUF/a.gguf": {"size": 2_000_000_000u64}, "Chatterbox-GGUF/b.json": {"size": null}}}),
        );
        schreiben(
            "models/Tief/er/.audiocpp-package-cohere_transcribe_2_q8_0.json",
            json!({"package_id": "cohere_transcribe_2_q8_0", "files": {"c.gguf": {"size": 5}}}),
        );
        schreiben("models/Fremd/.audiocpp-package-unbekannt.json", json!({"package_id": "unbekannt"}));
        for (pfad, familie) in [("Chatterbox-GGUF/a.gguf", "chatterbox"), ("Tief/meine-german.gguf", "chatterbox"), ("x.gguf", "fremd")] {
            std::fs::write(wurzel.join("models").join(pfad), fuer_audiocpp(familie, "Meine Stimme")).unwrap();
        }
    }

    #[test]
    fn geladene_modelle_und_namen() {
        let ordner = std::env::temp_dir().join(format!("llama_control_tonmodelle_{}", std::process::id()));
        beispiel(&ordner);
        let alle = im_ordner(&ordner.join("models"), &ordner.join("model_specs"));
        std::fs::remove_dir_all(&ordner).unwrap();
        assert_eq!(alle.len(), 3, "was niemand beschreibt, fehlt: {alle:?}");
        assert_eq!((alle[0].name.as_str(), alle[0].art, alle[0].groesse), ("Chatterbox", Tonart::Stimme, 2_000_000_000));
        assert_eq!((alle[1].id.as_str(), alle[1].name.as_str(), alle[1].eigen), ("meine-german", "Meine Stimme", true));
        assert_eq!((alle[0].sprachen.len(), alle[1].sprachen.as_slice()), (2, &["de".to_string()][..]), "die Sprache steht im Namen");
        assert_eq!((alle[2].familie.as_str(), alle[2].art), ("cohere_asr2", Tonart::Diktat));
        assert_eq!(alle[2].name, "Cohere Transcribe 2.0 Q8_0");
        assert_eq!((alle[0].aufgabe.as_str(), alle[2].aufgabe.as_str()), ("tts", "asr"), "auch ohne Angabe in der Beschreibung");
        assert_eq!((alle[0].im_fluss, alle[1].im_fluss, alle[2].im_fluss), (false, false, true));

        let im_browser = ordner.join("models/Chatterbox-GGUF/a.gguf");
        assert_eq!(gemeint(&alle, "anders", &im_browser), "chatterbox_q8_0");
        assert_eq!(
            (gemeint(&alle, "meine-german", Path::new("")), gemeint(&alle, "fremd", Path::new("x"))),
            ("meine-german".into(), "fremd".into())
        );

        let id = |art, name: &str| finden(&alle, art, name, None).map(|m| m.id);
        assert_eq!(id(Tonart::Stimme, "Chatterbox").unwrap(), "chatterbox_q8_0");
        assert_eq!(id(Tonart::Stimme, "chatterbox-q8-0").unwrap(), "chatterbox_q8_0", "so nennt es LiteLLM");
        assert_eq!(id(Tonart::Diktat, "").unwrap(), "cohere_transcribe_2_q8_0");
        assert_eq!(id(Tonart::Stimme, "tts-1-hd").unwrap(), "chatterbox_q8_0");
        assert_eq!(id(Tonart::Diktat, "whisper-1").unwrap(), "cohere_transcribe_2_q8_0");
        assert!(id(Tonart::Stimme, "gibtsnicht").unwrap_err().contains("chatterbox_q8_0"));
        assert!(finden(&alle[2..], Tonart::Stimme, "", None).unwrap_err().contains("noch kein Modell"));
        let geladen = |name: &str| finden(&alle, Tonart::Stimme, name, Some("meine-german")).map(|m| m.id).unwrap();
        assert_eq!((geladen(""), geladen("tts-1")), ("meine-german".into(), "meine-german".into()), "das geladene zuerst");
        assert_eq!(geladen("chatterbox"), "chatterbox_q8_0", "ausser es ist ein anderes gemeint");
    }

    #[test]
    fn aufgabe_je_paket() {
        let a = |id: &str, art, kann: &[&str]| aufgabe(id, art, &kann.iter().map(|k| k.to_string()).collect::<Vec<_>>());
        assert_eq!(a("ace_music_v1_flash_q8_0", Tonart::Musik, &["music", "edit"]), "gen");
        assert_eq!(a("soulx_singer_svc_q8_0", Tonart::Musik, &["music", "svc"]), "svc", "steht im Namen");
        assert_eq!(a("htdemucs_f16", Tonart::Musik, &["sep"]), "sep");
        assert_eq!(a("qwen3_tts_voice_design_q8_0", Tonart::Stimme, &["clone", "design"]), "vdes");
        assert_eq!(a("chatterbox_q8_0", Tonart::Stimme, &["clone", "tts"]), "tts");
        assert_eq!((a("x", Tonart::Diktat, &[]), a("x", Tonart::Werkzeug, &["speaker"])), ("asr".into(), "spk".into()));
    }

    #[test]
    fn tinyasr_sprachen_und_relative_dateien() {
        let sprache = |id: &str| sprachen_tinyasr(id).unwrap_or_default();
        assert_eq!(sprache("tinyasr_fr_de_q4_0"), ["fr", "de"]);
        assert_eq!(sprache("tinyasr_en_ru_uk_q4_0"), ["en", "ru", "uk"]);
        assert_eq!(sprache("tinyasr_en_ru_uk_f16"), ["en", "ru", "uk"]);
        assert_eq!(sprache("tinyasr_en_fa_q4_0"), ["en", "fa"], "fa ist eine Sprache, f16 die Genauigkeit");
        assert_eq!((sprache("tinyasr_zh_q4_0"), sprache("tinyasr_ar_q4_0")), (vec!["zh".into()], vec!["ar".into()]));
        assert!(sprache("tinyasr").is_empty());

        let ordner = std::env::temp_dir().join(format!("llama_control_tinyasr_{}", std::process::id()));
        let schreiben = |pfad: &str, wert: &Value| {
            let pfad = ordner.join(pfad);
            std::fs::create_dir_all(pfad.parent().unwrap()).unwrap();
            std::fs::write(pfad, wert.to_string()).unwrap();
        };
        schreiben(
            "model_specs/tinyasr.json",
            &json!({"family": "tinyasr", "display_name": "TinyASR", "category": "asr", "languages": ["de", "en", "fr"],
                    "tasks": ["asr"], "modes": ["offline"], "packages": [{"id": "tinyasr_fr_de_q4_0"}]}),
        );
        // wie audio.cpp 0.9.10: die Begleitdatei liegt im Paketordner und nennt die Datei nur mit Namen
        schreiben(
            "models/TinyASR-GGUF/.audiocpp-package-tinyasr_fr_de_q4_0.json",
            &json!({"package_id": "tinyasr_fr_de_q4_0", "files": {"tinyasr-fr-de-q4_0.gguf": {"size": 41}}}),
        );
        std::fs::write(ordner.join("models/TinyASR-GGUF/tinyasr-fr-de-q4_0.gguf"), b"GGUF").unwrap();
        let alle = im_ordner(&ordner.join("models"), &ordner.join("model_specs"));
        let datei = ordner.join("models/TinyASR-GGUF/tinyasr-fr-de-q4_0.gguf");
        let gesehen = alle.first().map(|m| (m.id.as_str(), m.sprachen.clone(), m.dateien.clone()));
        let _ = std::fs::remove_dir_all(&ordner);
        assert_eq!(alle.len(), 1);
        assert_eq!(gesehen, Some(("tinyasr_fr_de_q4_0", vec!["fr".into(), "de".into()], vec![datei])));
    }

    #[test]
    fn vorschlaege_sind_eindeutig() {
        for v in VORSCHLAEGE {
            assert_eq!(VORSCHLAEGE.iter().filter(|w| w.id == v.id || w.name == v.name).count(), 1, "{}", v.name);
            assert!(!v.zweck.ends_with('.') && v.gb > 0.0);
        }
    }
}
