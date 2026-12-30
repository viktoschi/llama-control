//! Die Welt, in der die Aufgaben spielen: Dateien, Kalender, Kontakte und die Werkzeuge dafuer. Es gibt sie nur im
//! Speicher, nichts davon beruehrt den PC.

use crate::felder;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// So viele Zeilen gibt es je Aufruf hoechstens
const ZEILEN: usize = 200;
const TREFFER: usize = 50;

#[derive(Debug, Clone, PartialEq)]
pub struct Termin {
    pub titel: String,
    /// JJJJ-MM-TT
    pub tag: String,
    /// HH:MM
    pub uhr: String,
    pub minuten: u64,
}

#[derive(Default)]
pub struct Welt {
    /// Pfad → Inhalt
    pub dateien: BTreeMap<String, String>,
    pub termine: BTreeMap<u64, Termin>,
    /// Kennung und Name
    pub kontakte: Vec<(&'static str, &'static str)>,
    /// Kennung des Kontakts und Text
    pub gesendet: Vec<(String, String)>,
    /// was das Modell zurueckgefragt hat
    pub frage: Option<String>,
}

type Angaben = &'static [(&'static str, &'static str)];

/// Name, Zweck und Angaben; so viele davon, von vorn gezaehlt, muessen dabei sein
const WERKZEUGE: [(&str, &str, Angaben, usize); 12] = [
    ("list_files", "Lists what is in a folder.", &[("folder", "leave empty for the top folder")], 0),
    (
        "search_text",
        "Finds files whose name contains the text, and lines that contain it. Plain text, upper and lower case are the same.",
        &[("text", "what to look for"), ("folder", "search only here")],
        1,
    ),
    ("read_file", "Shows a text file, up to 200 lines at a time.", &[("path", "file"), ("first_line", "where to start, default 1")], 1),
    ("write_file", "Saves a text file. Replaces the file if it exists.", &[("path", "file"), ("content", "the whole new content")], 2),
    ("move_file", "Moves or renames a file. Missing folders are created.", &[("path", "file"), ("new_path", "new place or name")], 2),
    ("calendar_list", "Shows the events between two days, both included.", &[("from", "YYYY-MM-DD"), ("to", "YYYY-MM-DD")], 2),
    (
        "calendar_add",
        "Adds an event.",
        &[("title", "title"), ("date", "YYYY-MM-DD"), ("time", "start, HH:MM"), ("minutes", "length, default 60")],
        3,
    ),
    (
        "calendar_change",
        "Changes an event. What is left out stays as it is.",
        &[("id", "event"), ("title", "new title"), ("date", "YYYY-MM-DD"), ("time", "HH:MM"), ("minutes", "length")],
        1,
    ),
    ("calendar_delete", "Deletes an event.", &[("id", "event")], 1),
    ("find_contact", "Finds people in the address book.", &[("name", "whole name or a part of it")], 1),
    ("send_message", "Sends a message to one person.", &[("contact", "id from find_contact"), ("text", "message")], 2),
    ("ask_user", "Asks the user something and ends your turn.", &[("question", "question")], 1),
];

/// Die Werkzeuge in der Form, die `/v1/chat/completions` erwartet
pub fn werkzeuge() -> Value {
    let beschreiben = |(name, zweck, angaben, pflicht): &(&str, &str, Angaben, usize)| {
        let feld = |(feld, was): &(&str, &str)| {
            let art = if matches!(*feld, "id" | "minutes" | "first_line") { "integer" } else { "string" };
            (feld.to_string(), json!({"type": art, "description": was}))
        };
        let felder: Map<String, Value> = angaben.iter().map(feld).collect();
        let pflicht: Vec<&str> = angaben[..*pflicht].iter().map(|a| a.0).collect();
        json!({"type": "function", "function": {
            "name": name, "description": zweck, "parameters": {"type": "object", "properties": felder, "required": pflicht},
        }})
    };
    WERKZEUGE.iter().map(beschreiben).collect()
}

impl Welt {
    /// Fuehrt einen Aufruf aus. Was nicht geht, erfaehrt das Modell als Text.
    pub fn rufen(&mut self, name: &str, a: &Value) -> String {
        let Some((.., angaben, pflicht)) = WERKZEUGE.iter().find(|w| w.0 == name) else {
            return format!("Error: there is no tool called {name}");
        };
        let fehlt: Vec<&str> = angaben[..*pflicht].iter().map(|x| x.0).filter(|f| a.get(f).is_none_or(Value::is_null)).collect();
        if !fehlt.is_empty() {
            return format!("Error: missing {}", fehlt.join(", "));
        }
        let ergebnis = match name {
            "list_files" => self.auflisten(felder::text(a, "folder")),
            "search_text" => self.suchen(felder::text(a, "text"), felder::text(a, "folder")),
            "read_file" => self.lesen(felder::text(a, "path"), ganzzahl(a, "first_line").unwrap_or(1).max(1) as usize),
            "write_file" => {
                self.dateien.insert(self.pfad(felder::text(a, "path")), felder::text(a, "content").into());
                Ok("saved".into())
            }
            "move_file" => self.verschieben(felder::text(a, "path"), felder::text(a, "new_path")),
            "calendar_list" => Ok(self.termine_zeigen(felder::text(a, "from"), felder::text(a, "to"))),
            "calendar_add" => self.termin_neu(a),
            "calendar_change" => self.termin_aendern(a),
            "calendar_delete" => {
                let weg = ganzzahl(a, "id").and_then(|id| self.termine.remove(&id));
                weg.map(|t| format!("deleted: {}", t.titel)).ok_or("no such event".into())
            }
            "find_contact" => Ok(self.kontakte_finden(felder::text(a, "name"))),
            "send_message" => self.senden(felder::text(a, "contact"), felder::text(a, "text")),
            _ => {
                self.frage = Some(felder::text(a, "question").into());
                Ok(String::new())
            }
        };
        ergebnis.unwrap_or_else(|e| format!("Error: {e}"))
    }

    // ------------------------------------------------------------ Dateien

    /// „.\Ordner\Datei“ → „Ordner/Datei“; gibt es die Datei schon, in ihrer Schreibweise
    fn pfad(&self, roh: &str) -> String {
        let p = roh.trim().replace('\\', "/");
        let p = p.trim_start_matches(['.', '/', '~']).trim_end_matches('/');
        self.dateien.keys().find(|k| k.to_lowercase() == p.to_lowercase()).map_or(p, String::as_str).into()
    }

    /// Alle Dateien unter diesem Ordner, mit dem Rest ihres Pfads
    fn unter(&self, ordner: &str) -> impl Iterator<Item = (&str, &str, &str)> {
        let o = self.pfad(ordner);
        let o = if o.is_empty() { o } else { o + "/" };
        self.dateien.iter().filter_map(move |(k, inhalt)| {
            let gleich = k.get(..o.len()).is_some_and(|anfang| anfang.to_lowercase() == o.to_lowercase());
            gleich.then(|| (k.as_str(), &k[o.len()..], inhalt.as_str()))
        })
    }

    fn auflisten(&self, ordner: &str) -> Result<String, String> {
        let eintrag = |rest: &str| rest.split_once('/').map_or(rest.to_string(), |(unterordner, _)| format!("{unterordner}/"));
        let eintraege: BTreeSet<String> = self.unter(ordner).map(|(_, rest, _)| eintrag(rest)).collect();
        if eintraege.is_empty() {
            return Err(format!("there is no folder {ordner}"));
        }
        Ok(Vec::from_iter(eintraege).join("\n"))
    }

    fn suchen(&self, was: &str, ordner: &str) -> Result<String, String> {
        let was = was.to_lowercase();
        let mut treffer = Vec::new();
        for (k, rest, inhalt) in self.unter(ordner) {
            if rest.to_lowercase().contains(&was) {
                treffer.push(k.to_string());
            }
            let zeilen = inhalt.lines().enumerate().filter(|(_, zeile)| zeile.to_lowercase().contains(&was));
            treffer.extend(zeilen.map(|(i, zeile)| format!("{k}, line {}: {zeile}", i + 1)));
        }
        match treffer.len() {
            0 => Ok("nothing found".into()),
            n if n > TREFFER => Ok(format!("{}\n[{} more]", treffer[..TREFFER].join("\n"), n - TREFFER)),
            _ => Ok(treffer.join("\n")),
        }
    }

    fn lesen(&self, datei: &str, ab: usize) -> Result<String, String> {
        let inhalt = self.dateien.get(&self.pfad(datei)).ok_or_else(|| format!("there is no file {datei}"))?;
        let zeilen: Vec<&str> = inhalt.lines().collect();
        let teil: Vec<&str> = zeilen.iter().skip(ab - 1).take(ZEILEN).copied().collect();
        if teil.len() == zeilen.len() {
            return Ok(inhalt.clone());
        }
        Ok(format!("{}\n[lines {ab} to {} of {}]", teil.join("\n"), ab - 1 + teil.len(), zeilen.len()))
    }

    fn verschieben(&mut self, von: &str, nach: &str) -> Result<String, String> {
        let von = self.pfad(von);
        if !self.dateien.contains_key(&von) {
            return Err(format!("there is no file {von}"));
        }
        let mut ziel = self.pfad(nach);
        if nach.ends_with(['/', '\\']) || self.unter(nach).next().is_some() {
            // ein Ordner: Die Datei behaelt ihren Namen
            let name = von.rsplit('/').next().unwrap_or(&von);
            ziel = if ziel.is_empty() { name.into() } else { format!("{ziel}/{name}") };
        }
        if self.dateien.contains_key(&ziel) {
            return Err(format!("{ziel} already exists"));
        }
        let inhalt = self.dateien.remove(&von).unwrap_or_default();
        self.dateien.insert(ziel.clone(), inhalt);
        Ok(format!("moved to {ziel}"))
    }

    // ------------------------------------------------------------ Kalender und Kontakte

    fn termine_zeigen(&self, von: &str, bis: &str) -> String {
        let mut termine: Vec<_> = self.termine.iter().filter(|(_, t)| (von..=bis).contains(&t.tag.as_str())).collect();
        termine.sort_by_key(|(_, t)| (&t.tag, &t.uhr));
        let zeilen: Vec<String> =
            termine.iter().map(|(id, t)| format!("id {id}: {} {}, {} min, {}", t.tag, t.uhr, t.minuten, t.titel)).collect();
        if zeilen.is_empty() { "no events".into() } else { zeilen.join("\n") }
    }

    fn termin_neu(&mut self, a: &Value) -> Result<String, String> {
        let (tag, uhr) = (tag(felder::text(a, "date"))?, uhr(felder::text(a, "time"))?);
        let id = self.termine.keys().last().map_or(1, |id| id + 1);
        let titel = felder::text(a, "title").to_string();
        self.termine.insert(id, Termin { titel, tag, uhr, minuten: ganzzahl(a, "minutes").unwrap_or(60) });
        Ok(format!("added, id {id}"))
    }

    fn termin_aendern(&mut self, a: &Value) -> Result<String, String> {
        let angabe = |feld: &str| Some(felder::text(a, feld)).filter(|t| !t.is_empty());
        let (tag, uhr) = (angabe("date").map(tag).transpose()?, angabe("time").map(uhr).transpose()?);
        let t = ganzzahl(a, "id").and_then(|id| self.termine.get_mut(&id)).ok_or("no such event")?;
        t.titel = angabe("title").map_or(t.titel.clone(), String::from);
        t.tag = tag.unwrap_or(t.tag.clone());
        t.uhr = uhr.unwrap_or(t.uhr.clone());
        t.minuten = ganzzahl(a, "minutes").unwrap_or(t.minuten);
        Ok(format!("changed: {} {}, {} min, {}", t.tag, t.uhr, t.minuten, t.titel))
    }

    fn kontakte_finden(&self, name: &str) -> String {
        let name = name.to_lowercase();
        let passt = |n: &str| name.split_whitespace().any(|teil| n.to_lowercase().contains(teil));
        let gefunden: Vec<String> = self.kontakte.iter().filter(|k| passt(k.1)).map(|(id, n)| format!("{id}: {n}")).collect();
        if gefunden.is_empty() { "nobody found".into() } else { gefunden.join("\n") }
    }

    fn senden(&mut self, kontakt: &str, text: &str) -> Result<String, String> {
        if !self.kontakte.iter().any(|k| k.0 == kontakt) {
            return Err(format!("there is no contact with the id {kontakt}"));
        }
        self.gesendet.push((kontakt.into(), text.into()));
        Ok("sent".into())
    }
}

/// Manche Modelle schreiben Zahlen in Anfuehrungszeichen
fn ganzzahl(a: &Value, feld: &str) -> Option<u64> {
    felder::zahl(a, feld).or_else(|| felder::text(a, feld).parse().ok())
}

fn tag(text: &str) -> Result<String, String> {
    let teile: Vec<u32> = text.split('-').filter_map(|t| t.parse().ok()).collect();
    let [jahr, monat, tag] = teile[..] else { return Err("the date must look like 2027-01-31".into()) };
    let tage = match monat {
        2 if jahr % 4 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => 0,
    };
    if tag == 0 || tag > tage { Err(format!("{text} does not exist")) } else { Ok(format!("{jahr:04}-{monat:02}-{tag:02}")) }
}

fn uhr(text: &str) -> Result<String, String> {
    let zeit = text.split_once(':').and_then(|(h, m)| Some((h.parse::<u32>().ok()?, m.get(..2)?.parse::<u32>().ok()?)));
    match zeit {
        Some((h @ 0..24, m @ 0..60)) => Ok(format!("{h:02}:{m:02}")),
        _ => Err("the time must look like 09:30".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn welt() -> Welt {
        let datei = |pfad: &str, inhalt: &str| (pfad.to_string(), inhalt.to_string());
        let lang = (1..=250).map(|i| format!("Zeile {i}\n")).collect::<String>();
        let dateien = [datei("post/neu.txt", "Hallo Welt\nBis dann\n"), datei("post/alt/a.txt", "Tschüss"), datei("lang.txt", &lang)];
        Welt { dateien: dateien.into(), kontakte: vec![("k1", "Mara Feld"), ("k2", "Jonas Reuter")], ..Welt::default() }
    }

    #[test]
    fn dateien() {
        let mut w = welt();
        let mut r = |name: &str, a: Value| w.rufen(name, &a);
        assert_eq!(r("list_files", json!({})), "lang.txt\npost/");
        assert_eq!(r("list_files", json!({"folder": ".\\Post\\"})), "alt/\nneu.txt");
        assert!(r("list_files", json!({"folder": "fehlt"})).starts_with("Error"));
        assert_eq!(r("search_text", json!({"text": "welt"})), "post/neu.txt, line 1: Hallo Welt");
        assert_eq!(r("search_text", json!({"text": "NEU", "folder": "post"})), "post/neu.txt");
        assert!(r("search_text", json!({"text": "Zeile"})).ends_with("[200 more]"));
        assert_eq!(r("read_file", json!({"path": "/post/neu.txt"})), "Hallo Welt\nBis dann\n");
        assert!(r("read_file", json!({"path": "lang.txt"})).ends_with("Zeile 200\n[lines 1 to 200 of 250]"));
        assert_eq!(r("read_file", json!({"path": "lang.txt", "first_line": "249"})), "Zeile 249\nZeile 250\n[lines 249 to 250 of 250]");
        assert_eq!(r("move_file", json!({"path": "post/neu.txt", "new_path": "post/alt"})), "moved to post/alt/neu.txt");
        assert_eq!(r("move_file", json!({"path": "lang.txt", "new_path": "a/b/kurz.txt"})), "moved to a/b/kurz.txt");
        assert!(r("move_file", json!({"path": "post/alt/a.txt", "new_path": "post/alt/neu.txt"})).contains("already exists"));
        assert_eq!(r("write_file", json!({"path": "neu/x.txt", "content": ""})), "saved");
        assert_eq!(r("read_file", json!({"path": "neu/x.txt"})), "");
        assert!(r("write_file", json!({"path": "x"})).contains("missing content") && r("loeschen", json!({})).contains("no tool"));
    }

    #[test]
    fn kalender_und_nachrichten() {
        let mut w = welt();
        let mut r = |name: &str, a: Value| w.rufen(name, &a);
        assert_eq!(r("calendar_add", json!({"title": "Kino", "date": "2027-03-05", "time": "9:30"})), "added, id 1");
        assert!(r("calendar_add", json!({"title": "?", "date": "2027-04-31", "time": "10:00"})).contains("does not exist"));
        assert!(r("calendar_add", json!({"title": "?", "date": "morgen", "time": "10:00"})).contains("must look like"));
        assert!(r("calendar_add", json!({"title": "?", "date": "2027-04-30", "time": "25:00"})).contains("must look like"));
        assert_eq!(r("calendar_change", json!({"id": "1", "time": "20:15"})), "changed: 2027-03-05 20:15, 60 min, Kino");
        assert_eq!(r("calendar_list", json!({"from": "2027-03-01", "to": "2027-03-05"})), "id 1: 2027-03-05 20:15, 60 min, Kino");
        assert_eq!(r("calendar_list", json!({"from": "2027-03-06", "to": "2027-03-07"})), "no events");
        assert_eq!(r("calendar_delete", json!({"id": 1})), "deleted: Kino");
        assert!(r("calendar_change", json!({"id": 1})).starts_with("Error"));
        assert_eq!(r("find_contact", json!({"name": "mara"})), "k1: Mara Feld");
        assert_eq!(r("send_message", json!({"contact": "k1", "text": "Hallo"})), "sent");
        assert!(r("send_message", json!({"contact": "Mara", "text": "Hallo"})).starts_with("Error"));
        assert_eq!((w.gesendet.len(), w.termine.len()), (1, 0));
    }

    #[test]
    fn werkzeuge_vollstaendig_beschrieben() {
        let alle = werkzeuge();
        let eines = &alle[6]["function"];
        assert_eq!((alle.as_array().unwrap().len(), eines["name"].as_str()), (12, Some("calendar_add")));
        assert_eq!(eines["parameters"]["required"], json!(["title", "date", "time"]));
        assert_eq!(eines["parameters"]["properties"]["minutes"]["type"], "integer");
    }
}
