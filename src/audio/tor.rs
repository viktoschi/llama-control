//! Eingang zu audio.cpp. `starten` bedient Browser und Programme, die es direkt benutzen, `annehmen` die Fragen nach
//! Stimme und Diktat an der Weiche. Beide starten audio.cpp bei Bedarf und holen ihm vorher Platz auf der Grafikkarte.

use super::dienst::{self, auftrag, fragen};
use super::modelle::{self, Tonart, Tonmodell};
use crate::kern::{Geteilt, Steuerung};
use crate::kodierung::url_dekodieren;
use crate::weiche::Absage;
use crate::{felder, konfig, netz, platz, system, threads};
use serde_json::{Value, json};
use std::ops::Range;
use std::path::Path;
use tiny_http::{Method, Request};
use ureq::Body;
use ureq::http::Response;

/// Stimmen, die Programme fuer OpenAI eingestellt haben. Hier heissen sie anders; gemeint ist dann irgendeine.
const OPENAI_STIMMEN: [&str; 13] =
    ["alloy", "ash", "ballad", "cedar", "coral", "echo", "fable", "marin", "nova", "onyx", "sage", "shimmer", "verse"];

/// Was eine Anfrage vor dem Weiterreichen braucht: die Antwort von audio.cpp und, solange sie laeuft, der Platz dafuer
type Beantwortet = Result<(Response<Body>, Option<platz::Ton>), Absage>;

// ---------------------------------------------------------------- Direkt: Oberflaeche und alle Schnittstellen

/// Nimmt Browser und Programme unter der eigenen Adresse von audio.cpp an
pub fn starten(z: Geteilt, kern: Steuerung) -> Result<(), String> {
    netz::server("audio", konfig::einstellungen_laden().audio_port, move |anfrage| {
        let (z, kern) = (z.clone(), kern.clone());
        threads::im_hintergrund(move || direkt(anfrage, &z, &kern));
    })
}

/// Reicht alles unveraendert weiter
fn direkt(mut anfrage: Request, z: &Geteilt, kern: &Steuerung) {
    let (rumpf, wert) = netz::rumpf(&mut anfrage);
    let pfad = pfad(&anfrage).to_string();
    let antwort = port_dafuer(anfrage.method(), &pfad, z).and_then(|port| {
        let name = || modellname(&anfrage, &rumpf, &wert);
        let ton = if rechnet(&pfad) { platz_holen(port, &name(), &wert, false, z, kern)? } else { None };
        Ok((weiterreichen(&anfrage, port, anfrage.url(), rumpf)?, ton))
    });
    if *anfrage.method() == Method::Post && pfad.starts_with("/v1/ui/models") {
        let z = z.clone();
        threads::im_hintergrund(move || dienst::aenderungen_abwarten(&z));
    }
    zurueckgeben(anfrage, antwort);
}

fn zurueckgeben(anfrage: Request, antwort: Beantwortet) {
    match antwort {
        // der Platz bleibt, bis die Antwort ganz durch ist
        Ok((antwort, _ton)) => netz::zurueckgeben(anfrage, antwort, |_| true),
        Err((code, text)) => netz::fehler(anfrage, code, &text),
    }
}

/// Port von audio.cpp; startet es, wenn jemand etwas von ihm will. Eine offene Seite fragt immer weiter nach dem Stand,
/// davon allein laeuft ein gestopptes nicht wieder an.
fn port_dafuer(methode: &Method, pfad: &str, z: &Geteilt) -> Result<u16, Absage> {
    let nur_nachsehen = *methode == Method::Get && pfad != "/" && !pfad.starts_with("/v1/audio/");
    match dienst::port() {
        Some(port) => Ok(port),
        None if nur_nachsehen => Err((503, "audio.cpp läuft nicht. Lade die Seite neu, dann startet es.".into())),
        None => dienst::sicherstellen(z).map_err(|e| (503, e)),
    }
}

/// Hinter diesen Pfaden laedt oder rechnet ein Modell
fn rechnet(pfad: &str) -> bool {
    let arbeit = ["/v1/audio/", "/v1/tasks/run", "/v1/tasks/stream", "/v1/tasks/batch", "/v1/batches/", "/v1/recipes/run"];
    pfad == "/v1/models/load" || arbeit.iter().any(|a| pfad.starts_with(a))
}

// ---------------------------------------------------------------- Ueber die Weiche: Stimme und Diktat wie bei OpenAI

/// Meldet das verlangte Modell bei audio.cpp an und ergaenzt, was Programme nicht wissen koennen
pub fn annehmen(mut anfrage: Request, z: &Geteilt, kern: &Steuerung) {
    let (rumpf, wert) = netz::rumpf(&mut anfrage);
    let antwort = sprechen_oder_schreiben(&anfrage, rumpf, wert, z, kern);
    zurueckgeben(anfrage, antwort);
}

fn sprechen_oder_schreiben(anfrage: &Request, rumpf: Vec<u8>, wert: Value, z: &Geteilt, kern: &Steuerung) -> Beantwortet {
    let pfad = pfad(anfrage);
    let art = if pfad.ends_with("/transcriptions") { Tonart::Diktat } else { Tonart::Stimme };
    let name = modellname(anfrage, &rumpf, &wert);
    // „audio/chatterbox“ und „chatterbox“ meinen dasselbe
    let name = name.rsplit('/').next().unwrap_or("");
    let geladen = dienst::im_speicher();
    let finden = || modelle::finden(&modelle::alle(), art, name, geladen.as_deref());
    let modell = finden().or_else(|_| {
        // vielleicht gerade erst im Browser heruntergeladen
        modelle::neu_lesen();
        finden()
    });
    let modell = modell.map_err(|e| (404, e))?;
    let port = dienst::sicherstellen(z).map_err(|e| (503, e))?;
    let ton = platz_holen(port, &modell.id, &Value::Null, false, z, kern)?;
    anmelden(port, &modell).map_err(|e| (500, e))?;
    let ziel = match pfad.ends_with("/voices") {
        true => format!("/v1/audio/voices?model={}", modell.id),
        false => format!("/v1{}", pfad.strip_prefix("/v1").unwrap_or(pfad)),
    };
    let rumpf = ergaenzen(port, &modell, kopf(anfrage, "Content-Type"), rumpf, wert);
    Ok((weiterreichen(anfrage, port, &ziel, rumpf)?, ton))
}

/// Laedt das Modell in den Speicher; audio.cpp kennt es danach unter seinem Namen. Ist es schon geladen, aendert sich nichts.
pub(super) fn anmelden(port: u16, modell: &Tonmodell) -> Result<(), String> {
    let mut angaben = json!({"id": modell.id, "task": modell.aufgabe, "mode": "offline"});
    if modell.eigen {
        angaben["path"] = json!(modell.dateien.first());
        angaben["family"] = json!(modell.familie);
    } else {
        angaben["package_id"] = json!(modell.id);
    }
    auftrag(port, "/v1/models/load", &angaben).map(|_| ())
}

/// Setzt den Namen ein, unter dem audio.cpp das Modell kennt, und bei Stimmen, was dem Programm fehlt
pub(super) fn ergaenzen(port: u16, modell: &Tonmodell, inhalt: &str, rumpf: Vec<u8>, mut wert: Value) -> Vec<u8> {
    if !wert.is_object() {
        return formular_mit_modell(rumpf, inhalt, &modell.id);
    }
    wert["model"] = json!(modell.id);
    if modell.art == Tonart::Stimme {
        if wert.get("voice_ref").is_none()
            && let Some(stimme) = ersatzstimme(port, &modell.id, felder::text(&wert, "voice"))
        {
            wert["voice"] = json!(stimme);
        }
        // Chatterbox liest sonst alles englisch vor, die anderen erkennen die Sprache oder koennen nur eine
        let sprache = system::sprache();
        if modell.familie == "chatterbox" && felder::text(&wert, "language").is_empty() && modell.sprachen.contains(&sprache) {
            wert["language"] = json!(sprache);
        }
    }
    wert.to_string().into_bytes()
}

/// Womit ein Modell vorlesen kann
pub(super) fn stimmen(port: u16, modell: &str) -> Vec<String> {
    let liste = fragen(port, &format!("/v1/audio/voices?model={modell}")).unwrap_or_default();
    felder::liste(&liste, "voices").iter().filter_map(Value::as_str).map(String::from).collect()
}

/// Die Stimme aus dem Fenster, wenn das Programm keine nennt oder eine von OpenAI
fn ersatzstimme(port: u16, modell: &str, verlangt: &str) -> Option<String> {
    if !verlangt.is_empty() && !OPENAI_STIMMEN.contains(&verlangt) {
        return None;
    }
    let stimmen = stimmen(port, modell);
    if stimmen.iter().any(|s| s == verlangt) {
        return None;
    }
    let gewaehlt = konfig::einstellungen_laden().stimmen.remove(modell);
    stimme_waehlen(&stimmen, gewaehlt.as_deref()).map(String::from)
}

/// Welche Stimme gilt: die gewaehlte, wenn es sie noch gibt, sonst lieber eine eigene des Modells als eine der Aufnahmen, die
/// audio.cpp mitbringt
pub fn stimme_waehlen<'a>(stimmen: &'a [String], gewaehlt: Option<&str>) -> Option<&'a str> {
    let gewaehlte = stimmen.iter().find(|s| Some(s.as_str()) == gewaehlt);
    gewaehlte.or_else(|| stimmen.iter().find(|s| !s.starts_with("demo_"))).or(stimmen.first()).map(String::as_str)
}

// ---------------------------------------------------------------- Platz auf der Grafikkarte

/// Solange der Rueckgabewert lebt, bleibt der Platz fuer audio.cpp. Rechnet es auf dem Prozessor, ist nichts zu tun.
/// `von_hand`: Jemand hat es angeklickt, dann gilt der Schalter fuer das automatische Laden nicht.
pub(super) fn platz_holen(
    port: u16,
    name: &str,
    wert: &Value,
    von_hand: bool,
    z: &Geteilt,
    kern: &Steuerung,
) -> Result<Option<platz::Ton>, Absage> {
    if konfig::einstellungen_laden().audio_cpu {
        return Ok(None);
    }
    let fehlt = || {
        let liste = fragen(port, "/v1/models").unwrap_or_default();
        bedarf_mib(felder::liste(&liste, "data"), &modelle::alle(), name, wert)
    };
    platz::ton_beginnen(fehlt, von_hand, z, kern).map(Some)
}

/// Grafikspeicher, den das Modell noch braucht, grob geschaetzt: die Gewichte, ein Viertel dazu und 1,5 GB zum Rechnen.
/// `wert` ist die Anfrage; beim Laden steht der Pfad darin.
fn bedarf_mib(angemeldet: &[Value], pakete: &[Tonmodell], name: &str, wert: &Value) -> f64 {
    let gewichte = |id: &str, eintrag: &Value| {
        let paket = pakete.iter().find(|m| m.id == id).map(|m| m.groesse);
        paket.unwrap_or_else(|| groesse(Path::new(felder::text(eintrag, "path")))) as f64 / 1_048_576.0
    };
    let eintrag = angemeldet.iter().find(|m| felder::text(m, "id") == name).unwrap_or(wert);
    if felder::ja(eintrag, "loaded") {
        return 0.0;
    }
    let bedarf = match gewichte(name, eintrag) {
        0.0 => 4_000.0,
        mib => mib * 1.25 + 1_500.0,
    };
    // es behaelt nur ein Modell, das bisherige macht vorher Platz
    let geladen = angemeldet.iter().filter(|m| felder::ja(m, "loaded"));
    let wird_frei: f64 = geladen.map(|m| gewichte(felder::text(m, "id"), m)).sum();
    (bedarf - wird_frei).max(0.0)
}

/// Bytes einer Datei oder aller Dateien eines Ordners
fn groesse(pfad: &Path) -> u64 {
    let bytes = |p: &Path| p.metadata().map_or(0, |m| m.len());
    if pfad.is_dir() { system::dateien_unter(pfad).iter().map(|p| bytes(p)).sum() } else { bytes(pfad) }
}

// ---------------------------------------------------------------- Anfragen lesen und weiterreichen

fn pfad(anfrage: &Request) -> &str {
    let pfad = anfrage.url().split('?').next().unwrap_or("");
    if pfad == "/" { pfad } else { pfad.trim_end_matches('/') }
}

fn kopf<'a>(anfrage: &'a Request, name: &'static str) -> &'a str {
    anfrage.headers().iter().find(|h| h.field.equiv(name)).map_or("", |h| h.value.as_str())
}

/// Nach welchem Modell gefragt ist: Es steht im JSON, im Formular oder in der Adresse
fn modellname(anfrage: &Request, rumpf: &[u8], wert: &Value) -> String {
    let im_json = ["model", "package_id", "id"].map(|feld| felder::text(wert, feld));
    if let Some(name) = im_json.into_iter().find(|n| !n.is_empty()) {
        return name.to_string();
    }
    let im_formular = grenze(kopf(anfrage, "Content-Type")).and_then(|g| formularfeld(rumpf, &g, "model"));
    if let Some(wo) = im_formular {
        return String::from_utf8_lossy(&rumpf[wo]).trim().to_string();
    }
    let werte = anfrage.url().split_once('?').map_or("", |(_, w)| w);
    werte.split('&').find_map(|w| w.strip_prefix("model=")).map(url_dekodieren).unwrap_or_default()
}

fn weiterreichen(anfrage: &Request, port: u16, ziel: &str, rumpf: Vec<u8>) -> Result<Response<Body>, Absage> {
    let mut neu = ureq::http::Request::builder().method(anfrage.method().as_str()).uri(format!("http://127.0.0.1:{port}{ziel}"));
    for h in anfrage.headers() {
        let name = h.field.as_str().as_str().to_lowercase();
        // diese gelten nur fuer die Strecke bis hier
        if !["host", "content-length", "transfer-encoding", "connection", "accept-encoding", "expect"].contains(&name.as_str()) {
            neu = neu.header(name, h.value.as_str());
        }
    }
    let neu = neu.header("accept-encoding", "identity").body(rumpf).map_err(|e| (400, e.to_string()))?;
    netz::agent_geduldig().run(neu).map_err(|e| (502, format!("audio.cpp nicht erreichbar: {e}")))
}

// ---------------------------------------------------------------- Formulare (multipart/form-data)

/// Trennzeile aus „multipart/form-data; boundary=…“
fn grenze(inhalt: &str) -> Option<String> {
    let grenze = inhalt.split_once("boundary=")?.1.split(';').next()?.trim().trim_matches('"');
    (!grenze.is_empty()).then(|| format!("--{grenze}"))
}

/// Wo im Rumpf der Wert dieses Felds steht
fn formularfeld(rumpf: &[u8], grenze: &str, name: &str) -> Option<Range<usize>> {
    let suchen = |was: &str, ab: usize| rumpf[ab..].windows(was.len()).position(|w| w == was.as_bytes()).map(|p| p + ab);
    let (gesucht, naechste) = (format!("name=\"{name}\""), format!("\r\n{grenze}"));
    let mut teil = suchen(grenze, 0)? + grenze.len();
    loop {
        let kopf_ende = suchen("\r\n\r\n", teil)?;
        let ende = suchen(&naechste, kopf_ende + 4)?;
        let kopf = String::from_utf8_lossy(&rumpf[teil..kopf_ende]);
        if kopf.split([';', '\r', '\n']).any(|k| k.trim() == gesucht) {
            return Some(kopf_ende + 4..ende);
        }
        teil = ende + naechste.len();
    }
}

fn formular_mit_modell(mut rumpf: Vec<u8>, inhalt: &str, id: &str) -> Vec<u8> {
    let Some(grenze) = grenze(inhalt) else { return rumpf };
    let (wo, neu) = match formularfeld(&rumpf, &grenze, "model") {
        Some(wo) => (wo, id.to_string()),
        None => (0..0, format!("{grenze}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\n{id}\r\n")),
    };
    rumpf.splice(wo, neu.into_bytes());
    rumpf
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::tests::irgendeins;

    const INHALT: &str = "multipart/form-data; boundary=XYZ";

    fn formular(felder: &[(&str, &str)]) -> Vec<u8> {
        let teil = |(kopf, wert): &(&str, &str)| format!("--XYZ\r\nContent-Disposition: form-data; {kopf}\r\n\r\n{wert}\r\n");
        (felder.iter().map(teil).collect::<String>() + "--XYZ--\r\n").into_bytes()
    }

    #[test]
    fn modell_im_formular() {
        let ton = ("name=\"file\"; filename=\"name=\"model\".wav\"", "RIFF\r\n\r\n--XY");
        let mit = formular(&[ton, ("name=\"model\"", "whisper-1"), ("name=\"language\"", "de")]);
        assert_eq!(&mit[formularfeld(&mit, "--XYZ", "model").unwrap()], b"whisper-1");
        assert_eq!(&mit[formularfeld(&mit, "--XYZ", "language").unwrap()], b"de");
        assert_eq!(formularfeld(&mit, "--XYZ", "fehlt"), None);
        let neu = formular(&[ton, ("name=\"model\"", "cohere"), ("name=\"language\"", "de")]);
        assert_eq!(formular_mit_modell(mit, INHALT, "cohere"), neu);
        let ohne = formular_mit_modell(formular(&[ton]), "multipart/form-data; boundary=\"XYZ\"; charset=x", "cohere");
        assert_eq!(ohne, formular(&[("name=\"model\"", "cohere"), ton]));
        assert_eq!(formular_mit_modell(b"roh".into(), "audio/wav", "cohere"), b"roh");
    }

    #[test]
    fn platzbedarf() {
        let angemeldet = [json!({"id": "a", "loaded": true}), json!({"id": "b", "loaded": false})];
        let bedarf = |name| bedarf_mib(&angemeldet, &[irgendeins("a", 1000), irgendeins("b", 2000)], name, &Value::Null);
        assert_eq!((bedarf("a"), bedarf("b"), bedarf("c")), (0.0, 3000.0, 3000.0), "a wird frei");
        assert_eq!(bedarf_mib(&[], &[irgendeins("b", 2000)], "b", &Value::Null), 4000.0);
        let datei = std::env::temp_dir().join(format!("llama_control_ton_{}", std::process::id()));
        std::fs::write(&datei, vec![0u8; 1_048_576]).unwrap();
        let laden = json!({"id": "neu", "path": datei.to_string_lossy()});
        assert_eq!(bedarf_mib(&[], &[], "neu", &laden), 1501.25, "beim Laden steht der Pfad in der Anfrage");
        std::fs::remove_file(&datei).unwrap();
    }

    #[test]
    fn nur_arbeit_braucht_platz() {
        for pfad in ["/v1/audio/speech", "/v1/audio/transcriptions/details", "/v1/tasks/run", "/v1/models/load"] {
            assert!(rechnet(pfad), "{pfad}");
        }
        for pfad in ["/", "/health", "/v1/models", "/v1/tasks/unload_all_models", "/v1/ui/models/install"] {
            assert!(!rechnet(pfad), "{pfad}");
        }
    }

    /// Anmelden, ergaenzen und weiterreichen gegen einen nachgebauten audio.cpp
    #[test]
    fn stimme_und_diktat_wie_bei_openai() {
        let port = netz::freier_port();
        let ordner = std::env::temp_dir().join(format!("llama_control_tor_{}", std::process::id()));
        crate::attrappe::audio(port, ordner.clone());
        let modell = irgendeins("chatterbox_q8_0", 1);
        assert!(anmelden(port, &modell).unwrap_err().contains("not installed"), "erst laden");
        auftrag(port, "/v1/ui/models/install", &json!({"id": modell.id})).unwrap();
        anmelden(port, &modell).unwrap();
        anmelden(port, &modell).unwrap();
        assert_eq!(felder::liste(&fragen(port, "/v1/models").unwrap(), "data").len(), 1);
        let eigenes = Tonmodell { eigen: true, dateien: vec![ordner.join("meine.gguf")], ..irgendeins("meine", 1) };
        assert!(anmelden(port, &eigenes).unwrap_err().contains("not found"), "ohne Paket gilt der Pfad");
        std::fs::write(&eigenes.dateien[0], "").unwrap();
        anmelden(port, &eigenes).unwrap();

        let ergaenzt = |wert: Value| {
            let rumpf = wert.to_string().into_bytes();
            serde_json::from_slice::<Value>(&ergaenzen(port, &modell, "application/json", rumpf, wert)).unwrap()
        };
        let a = ergaenzt(json!({"model": "tts-1", "input": "Hallo", "voice": "alloy"}));
        assert_eq!((felder::text(&a, "model"), felder::text(&a, "voice")), ("chatterbox_q8_0", "vera"), "eigene Stimme zuerst");
        assert_eq!(felder::text(&a, "language"), system::sprache());
        let a = ergaenzt(json!({"model": "x", "input": "Hi", "voice": "demo_01_man", "language": "en"}));
        assert_eq!((felder::text(&a, "voice"), felder::text(&a, "language")), ("demo_01_man", "en"), "Genanntes bleibt");
        assert_eq!(felder::text(&ergaenzt(json!({"input": "Hi", "voice": "gibtsnicht"})), "voice"), "gibtsnicht");
        assert!(ergaenzt(json!({"input": "Hi", "voice_ref": "a.wav"})).get("voice").is_none());
        let _ = std::fs::remove_dir_all(ordner);

        let da = ["demo_01_man", "alba", "vera"].map(String::from);
        assert_eq!((stimme_waehlen(&da, Some("vera")), stimme_waehlen(&da, Some("weg"))), (Some("vera"), Some("alba")));
        assert_eq!((stimme_waehlen(&da[..1], None), stimme_waehlen(&[], None)), (Some("demo_01_man"), None));
    }
}
