//! Weiche: Eingang (Standard http://127.0.0.1:8098/v1) fuer LiteLLM, Claude Code, Codex und andere Programme.
//!   GET  /health, /v1/models
//!   POST /v1/chat/completions, /v1/completions  → laedt das verlangte Modell bei Bedarf, reicht an llama-server weiter
//!   POST /v1/messages, /v1/messages/count_tokens → dasselbe im Format von Claude
//!   POST /v1/responses                         → dasselbe im neueren Format von OpenAI, das Codex benutzt
//!   POST /v1/images/generations                → Bild ueber ComfyUI (FLUX); das Sprachmodell wird dafuer entladen
//!   POST /v1/embeddings, /v1/rerank           → Hilfsmodelle auf der CPU, neben dem Sprachmodell
//!   POST /v1/audio/speech, /v1/audio/transcriptions → Stimme und Diktat ueber audio.cpp
//!   POST /nutzung                              → Verbrauchsmeldungen von LiteLLM
//! Wer dafuer die Grafikkarte bekommt, regelt `platz`. Automatisches Laden laesst sich abschalten.

use crate::comfy::{self, Auftrag, BildModell};
use crate::hilfsmodelle::{self, Aufgabe};
use crate::kern::{Art, Befehl, Geteilt, Steuerung, Zustand};
use crate::konfig::Modell;
use crate::speicher::{self, Speicher};
use crate::{analyse, anpassung, audio, felder, konfig, litellm, netz, nutzung, platz, startbefehl, system, threads, zeit};
use serde_json::{Value, json};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use ureq::Body;
use ureq::http::Response;

/// Kopfzeile, mit der LiteLLM seine Verbrauchsmeldungen ausweist; der Schluessel gilt bis zum Programmende
pub const MELDE_KOPF: &str = "x-llama-control";
pub static MELDE_SCHLUESSEL: LazyLock<String> = LazyLock::new(|| system::zufall_hex(16));
static AUTO_LADEN: LazyLock<AtomicBool> = LazyLock::new(|| AtomicBool::new(konfig::einstellungen_laden().auto_wechsel));

/// Warum eine Anfrage nicht geht: HTTP-Code und Meldung
pub type Absage = (u16, String);

// ---------------------------------------------------------------- Automatisches Laden

/// Duerfen Anfragen Modelle laden, wechseln und Bilder rechnen?
pub fn auto_laden() -> bool {
    AUTO_LADEN.load(Ordering::Relaxed)
}

pub fn auto_laden_setzen(an: bool, z: &Geteilt) {
    AUTO_LADEN.store(an, Ordering::Relaxed);
    konfig::einstellungen_aendern(|e| e.auto_wechsel = an);
    let text = if an { "Automatisches Laden ist an" } else { "Automatisches Laden ist aus: Anfragen laden kein Modell mehr" };
    z.log(text, Art::Info);
}

// ---------------------------------------------------------------- Server

pub fn starten(port: u16, z: Geteilt, kern: Steuerung) -> Result<(), String> {
    let zr = z.clone();
    netz::server("weiche", port, move |anfrage| {
        let (z, kern) = (z.clone(), kern.clone());
        // nicht hier: Antworten koennen minutenlang streamen
        threads::im_hintergrund(move || behandeln(anfrage, &z, &kern));
    })?;
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_secs(30));
            platz::ruhezeit(&zr);
            litellm::bedarf::ruhezeit(&zr);
        }
    });
    Ok(())
}

fn behandeln(mut anfrage: tiny_http::Request, z: &Geteilt, kern: &Steuerung) {
    let pfad = anfrage.url().split('?').next().unwrap_or("").trim_end_matches('/').to_string();
    let ohne_v1 = pfad.strip_prefix("/v1").unwrap_or(&pfad);
    let antwort = match (anfrage.method().as_str(), ohne_v1) {
        ("GET", "" | "/health") => Ok(json!({"status": "ok"})),
        ("GET", "/models") => Ok(modellliste()),
        ("POST", "/chat/completions" | "/completions" | "/messages" | "/messages/count_tokens" | "/responses") => {
            return unterhaltung(anfrage, &format!("/v1{ohne_v1}"), z, kern);
        }
        ("POST", "/embeddings") => return hilfsmodell(anfrage, Aufgabe::Embedding, z),
        ("POST", "/rerank" | "/reranking") => return hilfsmodell(anfrage, Aufgabe::Reranker, z),
        ("POST", "/images/generations") => bild_erzeugen(&netz::rumpf(&mut anfrage).1, z, kern),
        ("POST", "/audio/speech" | "/audio/transcriptions") | ("GET", "/audio/voices") => return audio::annehmen(anfrage, z, kern),
        ("POST", "/nutzung") => verbrauch_eintragen(&mut anfrage),
        _ => Err((404, "Unbekannter Pfad.".into())),
    };
    match antwort {
        Ok(wert) => netz::antworten(anfrage, 200, wert.to_string()),
        Err((code, text)) => netz::fehler(anfrage, code, &text),
    }
}

/// Laeuft auf der CPU und braucht deshalb keine Ruecksicht auf das Sprachmodell zu nehmen
fn hilfsmodell(mut anfrage: tiny_http::Request, aufgabe: Aufgabe, z: &Geteilt) {
    let (rumpf, wert) = netz::rumpf(&mut anfrage);
    match hilfsmodelle::sicherstellen(aufgabe, ohne_vorsatz(felder::text(&wert, "model")), z) {
        Ok(port) => zurueckgeben(anfrage, fragen(port, aufgabe.pfad(), &rumpf)),
        Err((code, text)) => netz::fehler(anfrage, code, &text),
    }
}

fn verbrauch_eintragen(anfrage: &mut tiny_http::Request) -> Result<Value, Absage> {
    let erlaubt = anfrage.headers().iter().any(|h| h.field.equiv(MELDE_KOPF) && h.value.as_str() == MELDE_SCHLUESSEL.as_str());
    if !erlaubt {
        return Err((403, "Nur für LiteLLM.".into()));
    }
    nutzung::eintragen(&netz::rumpf(anfrage).1);
    Ok(json!({"ok": true}))
}

fn modellliste() -> Value {
    let lokale = konfig::modelle_laden().modelle;
    let sprachmodelle = lokale.iter().filter(|m| m.vorhanden()).map(|m| {
        let f = analyse::faehigkeiten(m);
        let kontext = konfig::kontext_beim_start(m);
        json!({
            "id": m.id, "object": "model", "owned_by": "llama-control", "name": m.anzeige(),
            "context_length": kontext, "max_model_len": kontext,
            "capabilities": {"tools": f.werkzeuge, "reasoning": f.denken, "vision": m.mmproj.is_some()},
        })
    });
    let bilder = comfy::angebotene_modelle();
    let bildmodelle = bilder
        .iter()
        .map(|b| json!({"id": b.id, "object": "model", "owned_by": "llama-control", "name": b.name, "mode": "image_generation"}));
    let hilfsmodelle = hilfsmodelle::alle();
    let hilfsmodelle = hilfsmodelle.iter().map(|m| {
        let art = if m.aufgabe == Aufgabe::Embedding { "embedding" } else { "rerank" };
        json!({"id": m.id, "object": "model", "owned_by": "llama-control", "name": m.id, "mode": art})
    });
    let toene = audio::angebotene();
    let toene =
        toene.iter().map(|m| json!({"id": m.id, "object": "model", "owned_by": "llama-control", "name": m.name, "mode": m.art.litellm()}));
    json!({"object": "list", "data": sprachmodelle.chain(bildmodelle).chain(hilfsmodelle).chain(toene).collect::<Vec<_>>()})
}

/// „lokal/qwen4“ und „qwen4“ meinen dasselbe
fn ohne_vorsatz(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name)
}

// ---------------------------------------------------------------- Sprachmodelle

/// Frage an das Sprachmodell; llama-server versteht die Formate von OpenAI, Claude und Codex selbst.
fn unterhaltung(mut anfrage: tiny_http::Request, pfad: &str, z: &Geteilt, kern: &Steuerung) {
    let (rumpf, mut wert) = netz::rumpf(&mut anfrage);
    // haelt das Modell geladen, bis die Antwort ganz durchgereicht ist
    let _laufend = match sprachmodell_bereit(&wert, z, kern) {
        Ok(laufend) => laufend,
        Err((code, text)) => return netz::fehler(anfrage, code, &text),
    };
    let jetzt = z.lesen();
    let denken = !jetzt.befehl.contains("--reasoning off");
    // unveraendert bleibt die Anfrage Zeichen fuer Zeichen, wie sie kam
    let mut antwort = match anpassung::mit_denkstufe(&wert) && anpassung::denkstufe(&mut wert, &vorlage(jetzt.port), denken) {
        true => fragen(jetzt.port, pfad, wert.to_string().as_bytes()),
        false => fragen(jetzt.port, pfad, &rumpf),
    };
    if antwort.as_ref().is_ok_and(|a| a.status().as_u16() >= 400) && anpassung::systemtexte(&mut wert) {
        antwort = fragen(jetzt.port, pfad, wert.to_string().as_bytes());
    }
    zurueckgeben(anfrage, antwort);
}

/// Was die Chat-Vorlage des geladenen Modells kann
fn vorlage(port: u16) -> Value {
    let angaben = netz::agent_lokal(Duration::from_secs(5)).get(&format!("http://127.0.0.1:{port}/props")).call();
    netz::json(angaben).map(|mut a| a["chat_template_caps"].take()).unwrap_or_default()
}

/// Claude Code und Codex fragen nebenher auch nach Modellen ihrer Anbieter, etwa fuer Ueberschriften
fn vom_anbieter(id: &str) -> bool {
    ["claude", "gpt-", "codex"].iter().any(|anbieter| id.starts_with(anbieter))
}

/// Das geladene Modell, sonst das zuletzt benutzte
fn ersatzmodell(z: &Geteilt) -> Option<Modell> {
    let finden = |id: Option<String>| konfig::modell_finden(&id?).ok();
    finden(z.lesen().modell_id).or_else(|| finden(konfig::einstellungen_laden().modell))
}

/// Wartet, bis das verlangte Modell im llama-server bereit ist; laedt es bei Bedarf.
/// Die Antwort gilt ab hier als laufend, noch bevor die Sperre frei wird: kein Wechsel kommt dazwischen.
fn sprachmodell_bereit(anfrage: &Value, z: &Geteilt, kern: &Steuerung) -> Result<platz::Laufend<'static>, Absage> {
    let Some(name) = anfrage.get("model").and_then(Value::as_str) else {
        return Err((400, "Feld `model` fehlt.".into()));
    };
    let id = ohne_vorsatz(name);
    let unbekannt = || (404, format!("Unbekanntes Modell `{id}`."));
    let verlangt = konfig::modell_finden(id).ok();
    if verlangt.is_none() && !vom_anbieter(id) {
        return Err(unbekannt());
    }
    let mut _sperre = platz::sperre();
    // erst jetzt nachsehen: Bis eben kann noch ein Wechsel gelaufen sein
    let modell = verlangt.or_else(|| ersatzmodell(z)).ok_or_else(unbekannt)?;
    let id = modell.id.as_str();
    let geladen = |jetzt: &Zustand| jetzt.laeuft && jetzt.modell_id.as_deref() == Some(id);
    let beginn = Instant::now();
    let mut gemeldet = false;
    while auto_laden()
        && !geladen(&z.lesen())
        && let Some(wer) = platz::im_weg(&modell, &konfig::profil_zuletzt(&modell), &z.lesen())
    {
        if beginn.elapsed() > platz::WARTEN_AUF_ANDERE {
            return Err((503, format!("{wer} rechnet seit 10 Minuten, und `{id}` passt nicht daneben. Versuch es später noch einmal.")));
        }
        if !std::mem::replace(&mut gemeldet, true) {
            z.log(format!("Weiche: {} wartet, bis {wer} fertig ist", modell.anzeige()), Art::Info);
        }
        // Wer das geladene Modell fragt, soll inzwischen drankommen
        drop(_sperre);
        std::thread::sleep(Duration::from_secs(2));
        _sperre = platz::sperre();
    }
    if !geladen(&z.lesen()) {
        platz::wechsel_vorbereiten(&format!("Laden von {}", modell.anzeige()), z)?;
        z.log(format!("Weiche: lade {id} für eine Anfrage"), Art::Info);
        let wechsel = Befehl::Wechsel { modell: id.to_string(), profil: None };
        kern.ausfuehren(wechsel, Duration::from_secs(120)).map_err(|m| (503, format!("Laden von `{id}` fehlgeschlagen: {m}")))?;
    } else if z.lesen().schlaeft {
        // gleich wacht es auf und braucht den Platz wieder, den es solange abgegeben hat
        platz::raeumen(z);
    }
    let beginn = Instant::now();
    while beginn.elapsed() < Duration::from_secs(600) {
        let jetzt = z.lesen();
        if jetzt.laeuft && jetzt.bereit && jetzt.modell_id.as_deref() == Some(id) {
            return Ok(platz::antwort_beginnen());
        }
        if !jetzt.laeuft {
            return Err((503, format!("`{id}` ist beim Laden beendet worden (siehe Protokoll).")));
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Err((503, format!("`{id}` wurde in 10 Minuten nicht bereit.")))
}

fn fragen(port: u16, pfad: &str, rumpf: &[u8]) -> Result<Response<Body>, ureq::Error> {
    netz::agent_geduldig().post(&format!("http://127.0.0.1:{port}{pfad}")).header("Content-Type", "application/json").send(rumpf)
}

fn zurueckgeben(anfrage: tiny_http::Request, antwort: Result<Response<Body>, ureq::Error>) {
    match antwort {
        // was llama-server sonst noch dazuschreibt, gilt fuer seinen eigenen Port
        Ok(a) => netz::zurueckgeben(anfrage, a, |kopf| kopf == "content-type"),
        Err(e) => netz::fehler(anfrage, 502, &format!("llama-server nicht erreichbar: {e}")),
    }
}

// ---------------------------------------------------------------- Bilder

fn bild_erzeugen(anfrage: &Value, z: &Geteilt, kern: &Steuerung) -> Result<Value, Absage> {
    let b = comfy::einstellungen_laden();
    let id = ohne_vorsatz(felder::text(anfrage, "model"));
    // Das Bildwerkzeug laeuft in llama-server selbst: den darf hier niemand beenden
    let im_chat = felder::ja(anfrage, "im_chat");
    let wahl = konfig::einstellungen_laden().bilder_chat_modell;
    let id = if im_chat && b.bildmodelle.iter().any(|m| m.id == wahl) { wahl.as_str() } else { id };
    let passt = |m: &&BildModell| id.is_empty() || m.id == id || ohne_vorsatz(&litellm::name_bild(m)) == id;
    let m = b.bildmodelle.iter().find(passt).ok_or_else(|| (404, format!("Unbekanntes Bildmodell `{id}`.")))?;
    let auftrag = auftrag_lesen(anfrage, m)?;

    let _sperre = platz::sperre();
    platz::AUDIO.raeumen("ein Bild", z);
    if im_chat {
        platz_abwarten(z)?;
    } else {
        platz::wechsel_vorbereiten(&format!("Bild mit {}", m.name), z)?;
        platz::sprachmodell_entladen("ein Bild", z, kern)?;
    }
    platz::COMFY.benutzt();
    let daten = comfy::sicherstellen(&b, z).and_then(|()| comfy::rechnen(&b, m, &auftrag, z)).map_err(|e| (500, e));
    if im_chat {
        platz::COMFY.raeumen("das Sprachmodell", z); // es will gleich weiterreden
    } else {
        platz::COMFY.benutzt();
    }
    let daten = daten?;
    Ok(json!({"created": zeit::unixzeit().as_secs(), "data": daten}))
}

/// So viel Grafikspeicher braucht ein Bildmodell mit Text-Encoder und Rechenpuffer etwa
pub const BILD_PLATZ_MIB: f64 = 10_000.0;

/// Wartet, bis neben dem Chat genug Grafikspeicher frei ist: Das Sprachmodell schlaeft nach einer Pause von selbst ein.
/// Andere Programme werden nie verdraengt.
fn platz_abwarten(z: &Geteilt) -> Result<(), Absage> {
    let beginn = Instant::now();
    loop {
        let s = Speicher::jetzt();
        if s.gpu_gesamt == 0.0 || s.gpu_frei >= BILD_PLATZ_MIB {
            return Ok(());
        }
        if beginn.elapsed() > Duration::from_secs(startbefehl::SCHLAF_NACH_S + 45) {
            let text = "Auf der Grafikkarte sind nur {} GB frei, für ein Bild braucht es etwa {}. Benutzt gerade ein anderes Programm die Grafikkarte?";
            let text = text.replacen("{}", &speicher::gb(s.gpu_frei), 1).replacen("{}", &speicher::gb(BILD_PLATZ_MIB), 1);
            z.log(format!("Bild im Chat: {text}"), Art::Warn);
            return Err((503, text));
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// Prompt, Groesse, Anzahl und Seed aus der Anfrage; was fehlt, kommt vom Bildmodell
fn auftrag_lesen(anfrage: &Value, m: &BildModell) -> Result<Auftrag, Absage> {
    let mut prompt = felder::text(anfrage, "prompt").trim().to_string();
    if prompt.is_empty() {
        return Err((400, "Feld `prompt` fehlt.".into()));
    }
    let schon_drin = prompt.to_lowercase().contains(&m.vorspann.trim().trim_end_matches(',').to_lowercase());
    if !schon_drin {
        prompt = format!("{}{prompt}", m.vorspann);
    }
    let pixel = |t: &str| t.trim().parse::<u32>().ok().map(|p| p.clamp(256, 2048) / 16 * 16);
    let groesse = felder::text(anfrage, "size").split_once('x').and_then(|(b, h)| Some((pixel(b)?, pixel(h)?)));
    let (breite, hoehe) = groesse.unwrap_or((m.breite, m.hoehe));
    let zufall = || zeit::unixzeit().as_nanos() as u64 % 1_000_000_000_000;
    Ok(Auftrag {
        prompt,
        breite,
        hoehe,
        anzahl: felder::zahl(anfrage, "n").unwrap_or(1).clamp(1, 4) as u32,
        seed: felder::zahl(anfrage, "seed").unwrap_or_else(zufall),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bildauftrag_aus_der_anfrage() {
        let m = BildModell { breite: 1024, hoehe: 768, vorspann: "stil, ".into(), ..Default::default() };
        let a = auftrag_lesen(&json!({"prompt": " Katze ", "size": "777 x 9999", "n": 9, "seed": 7}), &m).unwrap();
        assert_eq!((a.prompt.as_str(), a.breite, a.hoehe, a.anzahl, a.seed), ("stil, Katze", 768, 2048, 4, 7));
        let a = auftrag_lesen(&json!({"prompt": "Katze im STIL", "size": "gross"}), &m).unwrap();
        assert_eq!((a.prompt.as_str(), a.breite, a.hoehe, a.anzahl), ("Katze im STIL", 1024, 768, 1));
        assert!(auftrag_lesen(&json!({"prompt": " "}), &m).is_err());
        let ohne = BildModell::default();
        assert_eq!(auftrag_lesen(&json!({"prompt": "x"}), &ohne).unwrap().prompt, "x");
    }
}
