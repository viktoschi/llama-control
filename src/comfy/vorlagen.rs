//! Vorlagen, die ComfyUI mitbringt: fertige Workflows fuer Videos, Bilder, Musik und 3D. In jedem steht, welche
//! Modelldateien er braucht, woher sie kommen und in welchen Unterordner sie gehoeren. Hier: was es gibt und was davon
//! noch fehlt. Vorlagen, die auf fremden Rechnern gegen Geld laufen, bleiben weg.

use super::BildEinstellungen;
use super::familie::wurzeln;
use crate::huggingface::{Fundstelle, dateiname_gefahrlos};
use crate::modelldownload::Auftrag;
use crate::pakete::{self, Paket};
use crate::{felder, system};
use serde_json::Value;
use std::cmp::Reverse;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum Gebiet {
    #[default]
    Video,
    Bild,
    Musik,
    Raum,
}

impl Gebiet {
    pub const ALLE: [(Gebiet, &'static str); 4] =
        [(Gebiet::Video, "Video"), (Gebiet::Bild, "Bild"), (Gebiet::Musik, "Musik"), (Gebiet::Raum, "3D")];

    /// Art einer Gruppe im Katalog
    fn lesen(art: &str) -> Option<Gebiet> {
        match art {
            "video" => Some(Gebiet::Video),
            "image" => Some(Gebiet::Bild),
            "audio" => Some(Gebiet::Musik),
            "3d" => Some(Gebiet::Raum),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Vorlage {
    /// so heisst sie in der Adresse, unter der ComfyUI sie oeffnet
    pub name: String,
    pub titel: String,
    pub text: String,
    pub gebiet: Gebiet,
    /// wofuer sie ist und womit sie rechnet
    pub marken: Vec<String>,
    /// Webseite mit einer Anleitung; oft gibt es keine
    pub anleitung: String,
    pub dateien: Vec<Vorlagendatei>,
    /// alle Dateien zusammen in Bytes; 0, wenn ComfyUI es nicht sagt
    groesse: u64,
    /// so oft wurde sie schon benutzt
    beliebt: u64,
}

/// Eine Modelldatei, die eine Vorlage braucht
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Vorlagendatei {
    /// Unterordner im Modellordner
    pub ordner: String,
    pub name: String,
    /// bei Hugging Face
    pub url: String,
    /// Da liegt sie schon, und so viele Bytes hat sie
    pub da: Option<(PathBuf, u64)>,
}

/// Dateien im Modellordner nach Unterordner und Name, beides klein geschrieben
type Vorhandene = HashMap<(String, String), PathBuf>;

/// Alles, was auf diesem PC laeuft: was schon vollstaendig ist zuerst, sonst nach Beliebtheit
pub fn vorlagen(b: &BildEinstellungen) -> Result<Vec<Vorlage>, String> {
    if b.comfy_ordner.is_empty() {
        return Err("Vorlagen gibt es hier nur, wenn Llama Control den Ordner von ComfyUI kennt.".into());
    }
    let katalog = ordner(b).and_then(|o| {
        let lesen = |name: &str| lesen(&o.join(name));
        Some((lesen("index.de.json").or_else(|| lesen("index.json"))?, o))
    });
    let (katalog, ordner) = katalog.ok_or("Dieses ComfyUI bringt keine Vorlagen mit. Hol dir das Update unter „Übersicht“.")?;
    let version = b.version();
    let da = vorhandene(&wurzeln(b));
    let mut alle = Vec::new();
    for gruppe in katalog.as_array().into_iter().flatten() {
        let Some(gebiet) = Gebiet::lesen(felder::text(gruppe, "type")) else { continue };
        let eintraege = felder::liste(gruppe, "templates").iter().filter(|v| laeuft_hier(v, version.as_deref()));
        alle.extend(eintraege.filter_map(|v| Vorlage::lesen(v, gebiet, &ordner, &da)));
    }
    alle.sort_by_key(|v| (!v.bereit(), Reverse(v.beliebt)));
    Ok(alle)
}

/// Wo ComfyUI portable sie ablegt; aeltere Fassungen in einem Paket fuer alles
fn ordner(b: &BildEinstellungen) -> Option<PathBuf> {
    let pakete = Path::new(&b.comfy_ordner).join("python_embeded").join("Lib").join("site-packages");
    let moeglich = ["comfyui_workflow_templates_json", "comfyui_workflow_templates"].map(|p| pakete.join(p).join("templates"));
    moeglich.into_iter().find(|o| o.is_dir())
}

fn lesen(pfad: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(pfad).ok()?).ok()
}

/// Rechnet diese Vorlage auf dem eigenen PC, und kann das installierte ComfyUI sie oeffnen?
fn laeuft_hier(v: &Value, version: Option<&str>) -> bool {
    let name = felder::text(v, "name");
    // andere Namen nimmt ComfyUI in seiner Adresse nicht an
    let gueltig = !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b));
    let zu_neu = version.is_some_and(|da| pakete::ist_neuer(felder::text(v, "minComfyUIVersion"), da));
    felder::ja(v, "openSource") && gueltig && !zu_neu
}

/// Was in den Modellordnern liegt. Liegt eine Datei doppelt, gilt die weiter oben.
fn vorhandene(wurzeln: &[PathBuf]) -> Vorhandene {
    let tiefe = |p: &Path| p.components().count();
    let mut da = Vorhandene::new();
    for wurzel in wurzeln {
        for pfad in system::dateien_unter(wurzel) {
            let Some(ordner) = pfad.strip_prefix(wurzel).ok().and_then(|p| p.components().next()) else { continue };
            let schluessel = (gleicher_ordner(&ordner.as_os_str().to_string_lossy()), system::name_klein(&pfad));
            let gilt = da.entry(schluessel).or_insert_with(|| pfad.clone());
            if tiefe(&pfad) < tiefe(gilt) {
                *gilt = pfad;
            }
        }
    }
    da
}

/// ComfyUI sucht in zwei Ordnern dasselbe, weil sie frueher anders hiessen
fn gleicher_ordner(name: &str) -> String {
    match name.to_lowercase().as_str() {
        "unet" => "diffusion_models".into(),
        "clip" => "text_encoders".into(),
        andere => andere.into(),
    }
}

impl Vorlage {
    /// None, wenn sie keine Modelle braucht oder nicht bei allen steht, woher sie kommen
    fn lesen(v: &Value, gebiet: Gebiet, ordner: &Path, da: &Vorhandene) -> Option<Vorlage> {
        let name = felder::text(v, "name");
        let mut dateien = Vec::new();
        if !dateien_sammeln(&lesen(&ordner.join(format!("{name}.json")))?, da, &mut dateien) || dateien.is_empty() {
            return None;
        }
        // Figuren und Avatare stehen im Katalog bei den Bildern, auch wenn ein Video herauskommt
        let ausgaben = v.get("io").map_or(&[][..], |io| felder::liste(io, "outputs"));
        let ist_video = ausgaben.iter().any(|a| felder::text(a, "mediaType") == "video");
        let texte = |feld| felder::liste(v, feld).iter().filter_map(Value::as_str);
        let mut marken: Vec<String> = Vec::new();
        for m in texte("tags").chain(texte("models")).filter(|m| *m != "Video") {
            if !marken.iter().any(|schon| schon == m) {
                marken.push(m.into());
            }
        }
        Some(Vorlage {
            name: name.into(),
            titel: felder::text(v, "title").into(),
            text: felder::text(v, "description").into(),
            gebiet: if ist_video { Gebiet::Video } else { gebiet },
            marken,
            anleitung: Some(felder::text(v, "tutorialUrl")).filter(|u| u.starts_with("https://")).unwrap_or_default().into(),
            dateien,
            groesse: felder::zahl(v, "size").unwrap_or(0),
            beliebt: felder::zahl(v, "usage").unwrap_or(0),
        })
    }

    pub fn fehlende(&self) -> impl Iterator<Item = &Vorlagendatei> {
        self.dateien.iter().filter(|d| d.da.is_none())
    }

    pub fn bereit(&self) -> bool {
        self.fehlende().next().is_none()
    }

    /// So viele Bytes fehlen etwa noch; 0, wenn ComfyUI es nicht sagt
    pub fn rest(&self) -> u64 {
        let da: u64 = self.dateien.iter().filter_map(|d| d.da.as_ref()).map(|(_, bytes)| bytes).sum();
        self.groesse.saturating_sub(da)
    }

    /// Kommt jedes gesuchte Wort irgendwo vor?
    pub fn passt_zu(&self, suche: &str) -> bool {
        let text = format!("{} {} {} {}", self.titel, self.text, self.marken.join(" "), self.name).to_lowercase();
        suche.to_lowercase().split_whitespace().all(|wort| text.contains(wort))
    }

    /// Was von den fehlenden Dateien frei zu haben ist
    pub fn zu_laden<'a>(
        &'a self,
        fundstellen: &'a HashMap<String, Fundstelle>,
    ) -> impl Iterator<Item = (&'a Vorlagendatei, &'a Fundstelle)> {
        self.fehlende().filter_map(|d| Some((d, fundstellen.get(&d.url).filter(|f| !f.gesperrt)?)))
    }

    /// Laedt sie, jede in ihren Unterordner
    pub fn auftrag(&self, fundstellen: &HashMap<String, Fundstelle>, modelle: PathBuf) -> Auftrag {
        let paket = |(d, f): (&Vorlagendatei, &Fundstelle)| Paket {
            name: format!("{}\\{}", d.ordner, d.name),
            url: f.url.clone(),
            groesse: f.groesse,
            sha256: Some(f.sha256.clone()),
        };
        Auftrag {
            titel: self.titel.clone(),
            ordner: modelle,
            dateien: self.zu_laden(fundstellen).map(paket).collect(),
            ..Auftrag::default()
        }
    }
}

/// Sucht in einem Workflow, auch in dem, was darin zusammengefasst ist. false, wenn sich eine Datei nicht laden laesst.
fn dateien_sammeln(v: &Value, da: &Vorhandene, alle: &mut Vec<Vorlagendatei>) -> bool {
    match v {
        Value::Array(l) => l.iter().all(|w| dateien_sammeln(w, da, alle)),
        Value::Object(o) => {
            for m in v.get("properties").map_or(&[][..], |p| felder::liste(p, "models")) {
                let (ordner, name, url) = (felder::text(m, "directory"), felder::text(m, "name"), felder::text(m, "url"));
                let ordner_gut = !ordner.is_empty() && ordner.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
                if !ordner_gut || !name.ends_with(".safetensors") || !dateiname_gefahrlos(name) || !url.starts_with("https://") {
                    return false;
                }
                if alle.iter().all(|d| (d.ordner.as_str(), d.name.as_str()) != (ordner, name)) {
                    let pfad = da.get(&(gleicher_ordner(ordner), name.to_lowercase()));
                    let da = pfad.map(|p| (p.clone(), p.metadata().map_or(0, |m| m.len())));
                    alle.push(Vorlagendatei { ordner: ordner.into(), name: name.into(), url: url.into(), da });
                }
            }
            o.values().all(|w| dateien_sammeln(w, da, alle))
        }
        _ => true,
    }
}

impl BildEinstellungen {
    /// Unter dieser Adresse zeigt ComfyUI die Vorlage gleich an
    pub fn vorlage_adresse(&self, name: &str) -> String {
        format!("{}/?template={name}", self.comfy_url.trim_end_matches('/'))
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use serde_json::json;

    /// Ein ComfyUI-Ordner mit ein paar Vorlagen; ihre Dateien hat das nachgebaute Hugging Face (`huggingface::tests`)
    pub fn beispiel(comfy: &Path) {
        let ordner = comfy.join(r"python_embeded\Lib\site-packages\comfyui_workflow_templates_json\templates");
        std::fs::create_dir_all(&ordner).unwrap();
        let schreiben = |name: &str, v: Value| std::fs::write(ordner.join(name), v.to_string()).unwrap();
        let modell = |ordner: &str, name: &str, projekt: &str| {
            let url = format!("https://huggingface.co/test/{projekt}/resolve/main/{ordner}/{name}?download=true");
            json!({"directory": ordner, "name": name, "url": url})
        };
        let film = [
            modell("diffusion_models", "film.safetensors", "Film-ComfyUI"),
            modell("text_encoders", "worte.safetensors", "Film-ComfyUI"),
            modell("vae", "bild.safetensors", "Film-ComfyUI"),
        ];
        // eine Datei steht im Teilworkflow und noch einmal darunter
        schreiben(
            "video_film.json",
            json!({"nodes": [{"properties": {"models": [film[0]]}}], "definitions": {"subgraphs": [{"nodes": [
                {"properties": {"models": [film[1], film[2]]}}, {"properties": {"models": [film[1]]}}]}]}}),
        );
        schreiben(
            "video_konto.json",
            json!({"nodes": [{"properties": {"models": [modell("loras", "geheim.safetensors", "Konto-ComfyUI")]}}]}),
        );
        schreiben("bild_ohne.json", json!({"nodes": [{"properties": {"models": []}}]}));
        schreiben("bild_boese.json", json!({"nodes": [{"properties": {"models": [modell("..", "x.safetensors", "Film-ComfyUI")]}}]}));
        schreiben("bild_figur.json", json!({"nodes": [{"properties": {"models": [film[1]]}}]}));
        schreiben("bild_klein.json", json!({"nodes": [{"properties": {"models": [film[2]]}}]}));
        let eintrag = |name: &str, titel: &str, usage: u32, rest: Value| {
            let mut v = json!({"name": name, "title": titel, "description": format!("{titel} zum Testen"), "openSource": true,
                               "tags": ["Bild zu Video", "Video"], "models": ["Film"], "usage": usage, "size": 9000, "minComfyUIVersion": "0.16.4"});
            v.as_object_mut().unwrap().extend(rest.as_object().unwrap().clone());
            v
        };
        schreiben(
            "index.de.json",
            json!([
                {"type": "video", "templates": [
                    eintrag("video_konto", "Film mit Konto", 5, json!({})),
                    eintrag("video_film", "Kleiner Film", 900, json!({"tutorialUrl": "https://example.org/film"})),
                    eintrag("video_cloud", "Nur in der Cloud", 9999, json!({"openSource": false})),
                    eintrag("video_neu", "Zu neu", 9999, json!({"minComfyUIVersion": "0.99.0"})),
                    eintrag("video_weg", "Datei fehlt", 9999, json!({}))]},
                {"type": "image", "templates": [
                    eintrag("bild_ohne", "Ohne Modelle", 7, json!({})), eintrag("bild_boese", "Führt hinaus", 7, json!({})),
                    eintrag("bild_klein", "Kleines Bild", 7, json!({"io": {"outputs": [{"mediaType": "image"}]}})),
                    eintrag("bild_figur", "Figur bewegen", 6, json!({"io": {"outputs": [{"mediaType": "video"}]}}))]},
                {"type": "llm", "templates": [eintrag("video_film", "Text", 7, json!({}))]}
            ]),
        );
    }

    struct Ordner(PathBuf);

    impl Drop for Ordner {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn katalog_lesen() {
        let o = Ordner(std::env::temp_dir().join(format!("llama_control_vorlagen_{}", std::process::id())));
        let modelle = o.0.join("ComfyUI").join("models");
        let b = BildEinstellungen { comfy_ordner: o.0.to_string_lossy().into(), ..Default::default() };
        assert!(vorlagen(&BildEinstellungen::default()).unwrap_err().contains("den Ordner"));
        std::fs::create_dir_all(&modelle).unwrap();
        std::fs::write(o.0.join("ComfyUI").join("comfyui_version.py"), "__version__ = \"0.50.0\"\n").unwrap();
        assert!(vorlagen(&b).unwrap_err().contains("bringt keine Vorlagen mit"));
        beispiel(&o.0);
        let namen = |alle: &[Vorlage]| alle.iter().map(|v| v.name.clone()).collect::<Vec<_>>();
        let alle = vorlagen(&b).unwrap();
        assert_eq!(namen(&alle), ["video_film", "bild_klein", "bild_figur", "video_konto"], "nach Beliebtheit, nur was hier laeuft");
        assert_eq!((alle[1].gebiet, alle[2].gebiet), (Gebiet::Bild, Gebiet::Video), "die Figur bewegt sich");
        let film = &alle[0];
        assert_eq!(
            film.dateien.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(),
            ["film.safetensors", "worte.safetensors", "bild.safetensors"]
        );
        assert_eq!((film.gebiet, film.rest(), film.bereit()), (Gebiet::Video, 9000, false));
        assert_eq!((film.marken.join("|"), film.anleitung.as_str()), ("Bild zu Video|Film".into(), "https://example.org/film"));
        assert!(film.passt_zu("KLEIN film") && film.passt_zu("") && !film.passt_zu("klein bagger"));
        assert_eq!(b.vorlage_adresse(&film.name), "http://127.0.0.1:8188/?template=video_film");

        // der Text-Encoder liegt noch im Ordner mit dem alten Namen, das VAE in einem Unterordner
        for (pfad, bytes) in [(r"clip\Worte.safetensors", 1000), (r"vae\alt\bild.safetensors", 500)] {
            std::fs::create_dir_all(modelle.join(pfad).parent().unwrap()).unwrap();
            std::fs::write(modelle.join(pfad), vec![0; bytes]).unwrap();
        }
        let alle = vorlagen(&b).unwrap();
        assert_eq!(namen(&alle), ["bild_klein", "bild_figur", "video_film", "video_konto"], "was bereit ist, steht oben");
        let film = &alle[2];
        assert_eq!((film.rest(), film.fehlende().count()), (7500, 1));

        // geladen wird nur, was fehlt und frei zu haben ist
        let stelle = |gesperrt| Fundstelle { gesperrt, url: "u".into(), groesse: 7, sha256: "s".into(), ..Default::default() };
        let auftrag = |gesperrt| film.auftrag(&HashMap::from([(film.dateien[0].url.clone(), stelle(gesperrt))]), modelle.clone());
        assert_eq!(auftrag(false).dateien.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), [r"diffusion_models\film.safetensors"]);
        assert!(auftrag(true).dateien.is_empty() && film.auftrag(&HashMap::new(), modelle.clone()).dateien.is_empty());
    }
}
