//! Macht Anfragen anderer Programme fuer das geladene Modell passend. Claude Code, Codex und viele andere rechnen mit
//! den Modellen ihrer Anbieter; kennt die Chat-Vorlage eines Modells etwas davon nicht, lehnt llama-server alles ab.

use crate::felder;
use serde_json::{Value, json};

/// Denkstufen, von gar nicht bis am laengsten
const STUFEN: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

/// Objekt und Feld mit der Denkstufe im Format von OpenAI, Claude und Codex
const ORTE: [(&str, &str); 3] = [("", "reasoning_effort"), ("/output_config", "effort"), ("/reasoning", "effort")];

pub fn mit_denkstufe(anfrage: &Value) -> bool {
    ORTE.iter().any(|(ort, feld)| anfrage.pointer(ort).is_some_and(|o| !felder::text(o, feld).is_empty()))
}

/// Ersetzt eine Denkstufe, die das Modell ablehnt, durch die naechsthoehere, sonst durch die naechstniedrigere.
/// Schaltet das Profil das Nachdenken aus (`denken` = false), faellt sie weg. true, wenn sich etwas geaendert hat.
/// `vorlage` ist `chat_template_caps` aus den Angaben von llama-server.
pub fn denkstufe(anfrage: &mut Value, vorlage: &Value, denken: bool) -> bool {
    let mut geaendert = false;
    for (ort, feld) in ORTE {
        let Some(objekt) = anfrage.pointer_mut(ort).and_then(Value::as_object_mut) else { continue };
        let Some(stufe) = objekt.get(feld).and_then(Value::as_str) else { continue };
        if !denken {
            objekt.shift_remove(feld);
            geaendert = true;
        } else if let Some(neu) = ersatzstufe(stufe, vorlage) {
            objekt.insert(feld.into(), neu.into());
            geaendert = true;
        }
    }
    geaendert
}

/// None, wenn das Modell die Stufe annimmt
fn ersatzstufe(stufe: &str, vorlage: &Value) -> Option<&'static str> {
    let genannt = |liste: &str, s: &str| felder::liste(vorlage, liste).iter().any(|w| w == s);
    if !genannt("reasoning_effort_rejected", stufe) {
        return None;
    }
    let platz = STUFEN.iter().position(|s| *s == stufe)?;
    let geht = |s: &&&str| genannt("reasoning_effort_levels", s);
    STUFEN[platz..].iter().find(geht).or_else(|| STUFEN[..platz].iter().rev().find(geht)).copied()
}

/// Manche Vorlagen erlauben Systemtexte nur ganz am Anfang. Claude Code und Codex schicken auch spaeter welche; daraus
/// werden Hinweise vom Nutzer, wie Claude Code sie aelteren Modellen selbst schickt. true, wenn sich etwas geaendert hat.
pub fn systemtexte(anfrage: &mut Value) -> bool {
    let anweisung = anfrage.get("system").or(anfrage.get("instructions")).is_some();
    let (feld, art) = if anfrage.get("input").is_some() { ("input", "input_text") } else { ("messages", "text") };
    let Some(verlauf) = anfrage.get_mut(feld).and_then(Value::as_array_mut) else { return false };
    let mut geaendert = false;
    let mut neu: Vec<Value> = Vec::with_capacity(verlauf.len());
    for mut n in std::mem::take(verlauf) {
        let system = matches!(felder::text(&n, "role"), "system" | "developer");
        if !system || (neu.is_empty() && !anweisung) {
            neu.push(n);
            continue;
        }
        geaendert = true;
        let mut teile = teile(&n["content"], art);
        for t in &mut teile {
            t["text"] = format!("<system-reminder>\n{}\n</system-reminder>", felder::text(t, "text")).into();
        }
        // zusammenfassen: Manche Vorlagen verlangen, dass sich Nutzer und Modell abwechseln
        match neu.last_mut().filter(|v| nur_nutzertext(v)) {
            Some(davor) => {
                let mut alle = self::teile(&davor["content"], art);
                alle.append(&mut teile);
                davor["content"] = alle.into();
            }
            None => {
                n["role"] = "user".into();
                n["content"] = teile.into();
                neu.push(n);
            }
        }
    }
    *verlauf = neu;
    geaendert
}

/// Inhalt einer Nachricht als Liste, auch wenn er nur ein Text war
fn teile(inhalt: &Value, art: &str) -> Vec<Value> {
    match inhalt {
        Value::String(text) => vec![json!({"type": art, "text": text})],
        Value::Array(teile) => teile.clone(),
        _ => Vec::new(),
    }
}

/// Nachricht des Nutzers ohne Ergebnis eines Werkzeugs: Das muss direkt hinter seinem Aufruf stehen bleiben
fn nur_nutzertext(n: &Value) -> bool {
    felder::text(n, "role") == "user" && !felder::liste(n, "content").iter().any(|t| felder::text(t, "type") == "tool_result")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn denkstufen_passen_zum_modell() {
        // so meldet es llama-server fuer Qwen4
        let vorlage =
            json!({"reasoning_effort_levels": ["low", "high", "xhigh"], "reasoning_effort_rejected": ["minimal", "medium", "max"]});
        let stufe = |s: &str| ersatzstufe(s, &vorlage).unwrap_or("bleibt");
        assert_eq!([stufe("minimal"), stufe("medium"), stufe("max")], ["low", "high", "xhigh"]);
        assert_eq!([stufe("high"), stufe("none"), stufe("unbekannt")], ["bleibt"; 3]);
        assert_eq!(ersatzstufe("medium", &Value::Null), None, "aelterer llama-server ohne Angaben");

        let mut openai = json!({"model": "x", "reasoning_effort": "medium"});
        assert!(mit_denkstufe(&openai) && denkstufe(&mut openai, &vorlage, true));
        assert_eq!(openai, json!({"model": "x", "reasoning_effort": "high"}));
        let mut claude = json!({"output_config": {"effort": "max", "format": 1}});
        assert!(mit_denkstufe(&claude) && denkstufe(&mut claude, &vorlage, true));
        assert_eq!(claude, json!({"output_config": {"effort": "xhigh", "format": 1}}));
        let mut codex = json!({"reasoning": {"effort": "high", "summary": "auto"}});
        assert!(mit_denkstufe(&codex) && !denkstufe(&mut codex, &vorlage, true));
        assert!(denkstufe(&mut codex, &vorlage, false), "Nachdenken ist im Profil aus");
        assert_eq!(codex, json!({"reasoning": {"summary": "auto"}}));
        let mut ohne = json!({"model": "x", "reasoning": null});
        assert!(!mit_denkstufe(&ohne) && !denkstufe(&mut ohne, &vorlage, false));
    }

    #[test]
    fn systemtexte_nur_am_anfang() {
        let hinweis = |t: &str| format!("<system-reminder>\n{t}\n</system-reminder>");
        // Claude Code: hinter die Frage gehaengt, aber nie zwischen Werkzeugaufruf und Ergebnis
        let ergebnis = json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "1", "content": "ok"}]});
        let mut claude = json!({"system": "Regeln", "messages": [
            {"role": "user", "content": "Hallo"}, {"role": "system", "content": [{"type": "text", "text": "Montag", "cache_control": 1}]},
            {"role": "assistant", "content": "Ja"}, ergebnis, {"role": "system", "content": "Dienstag"}]});
        assert!(systemtexte(&mut claude));
        let soll = json!([
            {"role": "user", "content": [{"type": "text", "text": "Hallo"}, {"type": "text", "text": hinweis("Montag"), "cache_control": 1}]},
            {"role": "assistant", "content": "Ja"}, ergebnis, {"role": "user", "content": [{"type": "text", "text": hinweis("Dienstag")}]}]);
        assert_eq!(claude["messages"], soll);
        assert!(!systemtexte(&mut claude), "jetzt ist nichts mehr zu tun");

        // Codex: Anweisungen stehen schon oben, der Entwicklertext kommt davor
        let mut codex = json!({"instructions": "Regeln", "input": [
            {"type": "message", "role": "developer", "content": [{"type": "input_text", "text": "Rechte"}]},
            {"type": "function_call", "name": "shell"}]});
        assert!(systemtexte(&mut codex));
        let soll = json!([{"type": "message", "role": "user", "content": [{"type": "input_text", "text": hinweis("Rechte")}]},
            {"type": "function_call", "name": "shell"}]);
        assert_eq!(codex["input"], soll);

        // ein einzelner Systemtext am Anfang ist ueberall erlaubt
        let mut openai = json!({"messages": [{"role": "system", "content": "Regeln"}, {"role": "user", "content": "Hallo"}]});
        assert!(!systemtexte(&mut openai) && openai["messages"][0]["role"] == "system");
        assert!(!systemtexte(&mut json!({"input": "Hallo"})) && !systemtexte(&mut json!({"prompt": "Hallo"})));
    }
}
