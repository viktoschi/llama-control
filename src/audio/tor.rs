//! Eingang zu audio.cpp. `starten` bedient Browser und Programme, die es direkt benutzen, `annehmen` die Fragen nach
//! Stimme und Diktat an der Weiche. Beide starten audio.cpp bei Bedarf und holen ihm vorher Platz auf der Grafikkarte.

use super::bedarf;
use super::dienst::{self, auftrag, fragen, fragen_in};
use super::modelle::{self, Tonart, Tonmodell};
use crate::kern::{Art, Geteilt, Steuerung};
use crate::kodierung::url_dekodieren;
use crate::weiche::Absage;
use crate::{felder, konfig, netz, platz, system, threads};
use serde_json::{Value, json};
use std::ops::Range;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tiny_http::{Method, Request};
use ureq::Body;
use ureq::http::Response;

/// Stimmen, die Programme fuer OpenAI eingestellt haben. Hier heissen sie anders; gemeint ist dann irgendeine.
const OPENAI_STIMMEN: [&str; 13] =
    ["alloy", "ash", "ballad", "cedar", "coral", "echo", "fable", "marin", "nova", "onyx", "sage", "shimmer", "verse"];

/// Kopfzeile von Programmen, die sich sonst selbst helfen: Sie wollen nur Ton, der sofort kommt und niemandem Platz nimmt
const NUR_WENN_FREI: &str = "X-Only-On-Free-GPU";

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
        let ton = if rechnet(&pfad) { platz_holen(&name(), &wert, false, z, kern)? } else { None };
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
    // so erkennt es auch audio.cpp
    let im_fluss = modell.im_fluss && (felder::ja(&wert, "stream") || wert.get("stream_format").is_some());
    let (port, ton) = if kopf(anfrage, NUR_WENN_FREI).is_empty() {
        let port = dienst::sicherstellen(z).map_err(|e| (503, e))?;
        let ton = platz_holen(&modell.id, &angaben(&modell, im_fluss), false, z, kern)?;
        anmelden(port, &modell, im_fluss).map_err(|e| (500, e))?;
        (port, ton)
    } else {
        nur_wenn_frei(&modell, im_fluss, z)?
    };
    let ziel = match pfad.ends_with("/voices") {
        true => format!("/v1/audio/voices?model={}", modell.id),
        false => format!("/v1{}", pfad.strip_prefix("/v1").unwrap_or(pfad)),
    };
    let rumpf = ergaenzen(port, &modell, kopf(anfrage, "Content-Type"), rumpf, wert);
    Ok((weiterreichen(anfrage, port, &ziel, rumpf)?, ton))
}

/// Laedt das Modell in den Speicher; audio.cpp kennt es danach unter seinem Namen. Ist es schon so geladen, aendert sich nichts.
pub(super) fn anmelden(port: u16, modell: &Tonmodell, im_fluss: bool) -> Result<(), String> {
    auftrag(port, "/v1/models/load", &angaben(modell, im_fluss))?;
    bedarf::geladen(&modell.id, betriebsart(im_fluss));
    Ok(())
}

/// Was audio.cpp zum Laden wissen muss
pub(super) fn angaben(modell: &Tonmodell, im_fluss: bool) -> Value {
    let mut angaben = json!({"id": modell.id, "task": modell.aufgabe, "mode": betriebsart(im_fluss)});
    if modell.eigen {
        angaben["path"] = json!(modell.dateien.first());
        angaben["family"] = json!(modell.familie);
    } else {
        angaben["package_id"] = json!(modell.id);
    }
    angaben
}

/// audio.cpp liefert Ton nur dann im Fluss, wenn das Modell dafuer geladen ist
fn betriebsart(im_fluss: bool) -> &'static str {
    if im_fluss { "streaming" } else { "offline" }
}

/// Antwortet nur, wenn das Modell schon bereitsteht. Sonst laedt es im Hintergrund, und erst die naechste Anfrage hat etwas davon.
fn nur_wenn_frei(modell: &Tonmodell, im_fluss: bool, z: &Geteilt) -> Result<(u16, Option<platz::Ton>), Absage> {
    if konfig::einstellungen_laden().audio_cpu {
        return Err((503, "audio.cpp rechnet auf dem Prozessor.".into()));
    }
    if let Some((port, ton)) = platz::ton_nebenher(|| dienst::port().filter(|port| bereit(*port, modell, im_fluss))) {
        return Ok((port, Some(ton)));
    }
    let (m, z) = (modell.clone(), z.clone());
    threads::im_hintergrund(move || nebenher_laden(&m, im_fluss, &z));
    Err((503, format!("{} ist noch nicht geladen, oder die Grafikkarte ist gerade belegt.", modell.name)))
}

/// Steht das Modell so im Speicher, wie es die Anfrage braucht?
fn bereit(port: u16, modell: &Tonmodell, im_fluss: bool) -> bool {
    // waehrend audio.cpp laedt, antwortet es nicht
    let liste = fragen_in(port, "/v1/models", Duration::from_millis(300)).unwrap_or_default();
    let dieses = |m: &Value| felder::text(m, "id") == modell.id && felder::text(m, "mode") == betriebsart(im_fluss);
    felder::liste(&liste, "data").iter().any(|m| felder::ja(m, "loaded") && dieses(m))
}

/// Laedt das Modell, wenn es neben alles passt, was schon da ist
fn nebenher_laden(modell: &Tonmodell, im_fluss: bool, z: &Geteilt) {
    /// Wann es zuletzt nicht ging. Die Sperre haelt, wer gerade laedt; das reicht fuer alle.
    static GESCHEITERT: Mutex<Option<Instant>> = Mutex::new(None);
    const PAUSE: Duration = Duration::from_secs(5 * 60);
    let Ok(mut gescheitert) = GESCHEITERT.try_lock() else { return };
    if gescheitert.is_some_and(|wann| wann.elapsed() < PAUSE) {
        return;
    }
    let passt = || {
        // audio.cpp behaelt nur ein Modell; ein anderes benutzt vielleicht gerade jemand
        let anderes = dienst::im_speicher().is_some_and(|id| id != modell.id);
        (!anderes && platz::passt_daneben(|| bedarf::fehlt(&modell.id, &angaben(modell, im_fluss)))).then_some(())
    };
    let Some(((), _ton)) = platz::ton_nebenher(passt) else { return };
    z.log(format!("audio.cpp lädt {} für die nächste Anfrage", modell.name), Art::Info);
    if let Err(e) = dienst::sicherstellen(z).and_then(|port| anmelden(port, modell, im_fluss)) {
        z.log(format!("{} ließ sich nicht laden: {e}", modell.name), Art::Fehler);
        *gescheitert = Some(Instant::now());
    }
}

/// Welche Sprache wir TinyASR nennen, wenn die Anfrage keine mitbringt: die von Windows, sonst die erste des Pakets.
/// TinyASR erkennt die Sprache nicht selbst und lehnt Anfragen ohne `language` ab.
pub(super) fn standardsprache(modell: &Tonmodell) -> &str {
    let eigene = system::sprache();
    modell
        .sprachen
        .iter()
        .map(String::as_str)
        .find(|s| *s == eigene)
        .or_else(|| modell.sprachen.first().map(String::as_str))
        .unwrap_or("en")
}

/// Setzt den Namen ein, unter dem audio.cpp das Modell kennt, und bei Stimmen, was dem Programm fehlt
pub(super) fn ergaenzen(port: u16, modell: &Tonmodell, inhalt: &str, rumpf: Vec<u8>, mut wert: Value) -> Vec<u8> {
    if !wert.is_object() {
        let rumpf = formular_mit_modell(rumpf, inhalt, &modell.id);
        return if modell.familie == "tinyasr" { formular_ergaenzen(rumpf, inhalt, "language", standardsprache(modell)) } else { rumpf };
    }
    wert["model"] = json!(modell.id);
    if modell.familie == "tinyasr" && felder::text(&wert, "language").is_empty() {
        wert["language"] = json!(standardsprache(modell));
    }
    if modell.art == Tonart::Stimme {
        // Manche koennen nur am Stueck vorlesen: dann kommt der Ton eben auf einmal. Als Ereignisse („sse“) geht es gar nicht.
        if !modell.im_fluss
            && felder::text(&wert, "stream_format") == "audio"
            && let Some(felder) = wert.as_object_mut()
        {
            felder.retain(|name, _| !name.starts_with("stream"));
        }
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
pub(super) fn platz_holen(name: &str, wert: &Value, von_hand: bool, z: &Geteilt, kern: &Steuerung) -> Result<Option<platz::Ton>, Absage> {
    if konfig::einstellungen_laden().audio_cpu {
        return Ok(None);
    }
    platz::ton_beginnen(|| bedarf::fehlt(name, wert), von_hand, z, kern).map(Some)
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

fn formular_mit_modell(rumpf: Vec<u8>, inhalt: &str, id: &str) -> Vec<u8> {
    formular_setzen(rumpf, inhalt, "model", id)
}

/// Ersetzt das Feld `name` im Formular oder haengt es vorn an, wenn es fehlt
fn formular_setzen(mut rumpf: Vec<u8>, inhalt: &str, name: &str, wert: &str) -> Vec<u8> {
    let Some(grenze) = grenze(inhalt) else { return rumpf };
    let (wo, neu) = match formularfeld(&rumpf, &grenze, name) {
        Some(wo) => (wo, wert.to_string()),
        None => (0..0, format!("{grenze}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{wert}\r\n")),
    };
    rumpf.splice(wo, neu.into_bytes());
    rumpf
}

/// Haengt das Feld `name` vorn an, wenn das Formular es noch nicht hat
fn formular_ergaenzen(mut rumpf: Vec<u8>, inhalt: &str, name: &str, wert: &str) -> Vec<u8> {
    let Some(grenze) = grenze(inhalt) else { return rumpf };
    if formularfeld(&rumpf, &grenze, name).is_some() {
        return rumpf;
    }
    let neu = format!("{grenze}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{wert}\r\n");
    rumpf.splice(0..0, neu.into_bytes());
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
        assert!(anmelden(port, &modell, false).unwrap_err().contains("not installed"), "erst laden");
        auftrag(port, "/v1/ui/models/install", &json!({"id": modell.id})).unwrap();
        assert!(!bereit(port, &modell, false));
        anmelden(port, &modell, true).unwrap();
        assert_eq!((bereit(port, &modell, true), bereit(port, &modell, false)), (true, false), "nur im Fluss");
        anmelden(port, &modell, false).unwrap();
        assert_eq!((bereit(port, &modell, true), bereit(port, &modell, false)), (false, true), "umgestellt");
        assert_eq!(felder::liste(&fragen(port, "/v1/models").unwrap(), "data").len(), 1);
        let eigenes = Tonmodell { eigen: true, dateien: vec![ordner.join("meine.gguf")], ..irgendeins("meine", 1) };
        assert!(anmelden(port, &eigenes, false).unwrap_err().contains("not found"), "ohne Paket gilt der Pfad");
        std::fs::write(&eigenes.dateien[0], "").unwrap();
        anmelden(port, &eigenes, false).unwrap();
        assert!(!bereit(port, &modell, false) && bereit(port, &eigenes, false), "es behaelt nur eines");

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
        let a = ergaenzt(json!({"input": "Hi", "stream": true, "stream_format": "audio"}));
        assert!(a.get("stream").is_none() && a.get("stream_format").is_none(), "kommt dann am Stueck");
        assert!(felder::ja(&ergaenzt(json!({"input": "Hi", "stream": true})), "stream"), "Ereignisse lehnt audio.cpp ab");
        let _ = std::fs::remove_dir_all(ordner);

        let da = ["demo_01_man", "alba", "vera"].map(String::from);
        assert_eq!((stimme_waehlen(&da, Some("vera")), stimme_waehlen(&da, Some("weg"))), (Some("vera"), Some("alba")));
        assert_eq!((stimme_waehlen(&da[..1], None), stimme_waehlen(&[], None)), (Some("demo_01_man"), None));
    }

    #[test]
    fn tinyasr_bekommt_immer_eine_sprache() {
        let tiny = Tonmodell {
            id: "tinyasr_fr_de_q4_0".into(),
            familie: "tinyasr".into(),
            name: "TinyASR".into(),
            art: Tonart::Diktat,
            sprachen: vec!["fr".into(), "de".into()],
            groesse: 41_426_176,
            aufgabe: "asr".into(),
            dateien: Vec::new(),
            im_fluss: false,
            eigen: false,
        };
        let eigene = system::sprache();
        assert_eq!(standardsprache(&tiny), if eigene == "de" { "de" } else { "fr" }, "Windows-Sprache, wenn das Paket sie kann");
        let mit_eigener = Tonmodell { sprachen: vec![eigene.clone(), "zz".into()], ..tiny.clone() };
        assert_eq!(standardsprache(&mit_eigener), eigene);
        let andere: Vec<String> = ["fr", "de", "en", "it"].into_iter().filter(|s| *s != eigene).take(2).map(String::from).collect();
        let fremd = Tonmodell { sprachen: andere.clone(), ..tiny.clone() };
        assert_eq!(standardsprache(&fremd), andere[0], "sonst die erste des Pakets");

        let datei = ("name=\"file\"; filename=\"a.wav\"", "RIFF");
        let mit = ergaenzen(0, &tiny, INHALT, formular(&[datei, ("name=\"model\"", "tinyasr_fr_de_q4_0")]), Value::Null);
        let sprache = formularfeld(&mit, "--XYZ", "language").unwrap();
        assert_eq!(&mit[sprache], standardsprache(&tiny).as_bytes(), "ohne Angabe gilt die Sprache des Pakets");
        let genannt = ergaenzen(0, &tiny, INHALT, formular(&[datei, ("name=\"language\"", "fr")]), Value::Null);
        assert_eq!(&genannt[formularfeld(&genannt, "--XYZ", "language").unwrap()], b"fr", "Genanntes bleibt");

        let json_ohne =
            serde_json::from_slice::<Value>(&ergaenzen(0, &tiny, "application/json", Vec::new(), json!({"model": "x"}))).unwrap();
        assert_eq!(felder::text(&json_ohne, "language"), standardsprache(&tiny));
        let json_mit =
            serde_json::from_slice::<Value>(&ergaenzen(0, &tiny, "application/json", Vec::new(), json!({"language": "de"}))).unwrap();
        assert_eq!(felder::text(&json_mit, "language"), "de");

        let cohere =
            Tonmodell { id: "cohere_transcribe_2_nano_q8_0".into(), familie: "cohere_asr2".into(), aufgabe: "asr".into(), ..tiny.clone() };
        let unveraendert = ergaenzen(0, &cohere, INHALT, formular(&[datei]), Value::Null);
        assert!(formularfeld(&unveraendert, "--XYZ", "language").is_none(), "andere Modelle erkennen die Sprache selbst");
    }
}
