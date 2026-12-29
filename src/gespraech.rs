//! Gespraech mit dem Sprachmodell ueber die Weiche, ohne Oberflaeche. Die Antwort kommt Stueck fuer Stueck an; gezeichnet
//! wird sie vom Schnellchat.

use crate::threads::{self, sperren};
use crate::{analyse, felder, konfig, netz};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq)]
pub struct Nachricht {
    pub vom_modell: bool,
    pub text: String,
}

/// Was das Modell gerade macht
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Schritt {
    /// es laedt oder liest noch
    Wartet,
    Denkt,
    Schreibt,
}

#[derive(Debug, Clone, Default)]
pub struct Stand {
    pub verlauf: Vec<Nachricht>,
    /// None = fertig
    pub schritt: Option<Schritt>,
    pub fehler: Option<String>,
    /// eine Frage ohne Antwort, zurueck ins Eingabefeld
    zurueck: Option<String>,
    /// zaehlt Fragen und Abbrueche: Daran merkt eine ueberholte Antwort, dass sie nichts mehr schreiben darf
    runde: u64,
}

#[derive(Clone)]
pub struct Gespraech {
    stand: Arc<Mutex<Stand>>,
    adresse: String,
    /// es gibt etwas Neues zu zeichnen
    melden: Arc<dyn Fn() + Send + Sync>,
}

impl Gespraech {
    /// `port`: Weiche
    pub fn neu(port: u16, melden: impl Fn() + Send + Sync + 'static) -> Gespraech {
        let adresse = format!("http://127.0.0.1:{port}/v1/chat/completions");
        Gespraech { stand: Default::default(), adresse, melden: Arc::new(melden) }
    }

    pub fn stand(&self) -> Stand {
        sperren(&self.stand).clone()
    }

    /// Frage stellen; die Antwort erscheint nach und nach im Verlauf
    pub fn fragen(&self, modell: &str, frage: &str, denken: bool) {
        let mut s = sperren(&self.stand);
        s.runde += 1;
        s.fehler = None;
        s.schritt = Some(Schritt::Wartet);
        s.verlauf.push(Nachricht { vom_modell: false, text: frage.trim().into() });
        let nachricht = |n: &Nachricht| json!({"role": if n.vom_modell { "assistant" } else { "user" }, "content": n.text});
        let anfrage = json!({
            "model": modell, "stream": true, "chat_template_kwargs": {"enable_thinking": denken},
            "messages": s.verlauf.iter().map(nachricht).collect::<Vec<_>>(),
        });
        let (g, runde) = (self.clone(), s.runde);
        threads::im_hintergrund(move || {
            let ergebnis = g.antwort_lesen(runde, &anfrage);
            g.aendern(runde, |s| {
                s.beenden();
                s.fehler = ergebnis.err().or_else(|| s.zurueck.is_some().then(|| "Das Modell hat nichts geantwortet.".into()));
            });
        });
    }

    /// Antwort abbrechen; was schon dasteht, bleibt
    pub fn anhalten(&self) {
        let mut s = sperren(&self.stand);
        s.runde += 1;
        s.beenden();
    }

    /// Neues Gespraech
    pub fn vergessen(&self) {
        let mut s = sperren(&self.stand);
        *s = Stand { runde: s.runde + 1, ..Default::default() };
    }

    /// Frage, die ohne Antwort blieb
    pub fn zurueck(&self) -> Option<String> {
        sperren(&self.stand).zurueck.take()
    }

    /// Ein Gespraech vorgeben, fuer die Ansichten
    #[cfg(debug_assertions)]
    pub fn vorgeben(&self, verlauf: Vec<Nachricht>, schritt: Option<Schritt>, fehler: Option<String>) {
        *sperren(&self.stand) = Stand { verlauf, schritt, fehler, ..Default::default() };
    }

    fn antwort_lesen(&self, runde: u64, anfrage: &Value) -> Result<(), String> {
        let antwort = netz::agent_geduldig().post(&self.adresse).send_json(anfrage);
        let antwort = antwort.map_err(|_| "Llama Control antwortet nicht.")?;
        let code = antwort.status().as_u16();
        if code >= 400 {
            let antwort = netz::json(Ok(antwort)).unwrap_or_default();
            return Err(antwort["error"]["message"].as_str().map_or(format!("Fehler {code}"), String::from));
        }
        for zeile in BufReader::new(antwort.into_body().into_reader()).lines() {
            let zeile = zeile.map_err(|e| format!("Die Verbindung ist abgebrochen: {e}"))?;
            let Some(daten) = zeile.strip_prefix("data: ") else { continue };
            if daten == "[DONE]" {
                break;
            }
            let Ok(stueck) = serde_json::from_str::<Value>(daten) else { continue };
            if let Some(meldung) = stueck["error"]["message"].as_str() {
                return Err(meldung.into());
            }
            let neu = &stueck["choices"][0]["delta"];
            let (text, gedanke) = (felder::text(neu, "content"), felder::text(neu, "reasoning_content"));
            // abgebrochen: Mit der Verbindung hoert auch das Modell auf
            if !self.aendern(runde, |s| s.anhaengen(text, gedanke)) {
                break;
            }
        }
        Ok(())
    }

    /// false, wenn diese Runde vorbei ist
    fn aendern(&self, runde: u64, aendern: impl FnOnce(&mut Stand)) -> bool {
        let mut s = sperren(&self.stand);
        if s.runde != runde {
            return false;
        }
        aendern(&mut s);
        drop(s);
        (self.melden)();
        true
    }
}

impl Stand {
    fn anhaengen(&mut self, text: &str, gedanke: &str) {
        let letzte = self.verlauf.last_mut().filter(|n| n.vom_modell);
        // viele Modelle fangen mit Leerzeilen an
        let text = if letzte.is_some() { text } else { text.trim_start() };
        if text.is_empty() {
            if !gedanke.is_empty() {
                self.schritt = Some(Schritt::Denkt);
            }
            return;
        }
        match letzte {
            Some(n) => n.text += text,
            None => self.verlauf.push(Nachricht { vom_modell: true, text: text.into() }),
        }
        self.schritt = Some(Schritt::Schreibt);
    }

    /// Eine Frage ohne Antwort bleibt nicht im Verlauf: Manche Modelle verlangen, dass sich beide abwechseln
    fn beenden(&mut self) {
        self.schritt = None;
        if let Some(frage) = self.verlauf.pop_if(|n| !n.vom_modell) {
            self.zurueck = Some(frage.text);
        }
    }
}

// ---------------------------------------------------------------- Welches Modell antwortet

#[derive(Debug, Clone, PartialEq)]
pub struct Modellstand {
    pub id: String,
    pub name: String,
    /// kann vor der Antwort nachdenken
    pub denkt: bool,
    pub lage: Lage,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Lage {
    Bereit,
    /// Prozent
    Laedt(u64),
    /// die erste Frage laedt es
    Aus,
}

/// Das geladene Modell, sonst das zuletzt benutzte
pub fn modellstand() -> Result<Modellstand, String> {
    let api = format!("http://127.0.0.1:{}/status", konfig::modelle_laden().api_port);
    let status = netz::json(netz::agent_lokal(Duration::from_secs(3)).get(&api).call()).map_err(|_| "Llama Control antwortet nicht.")?;
    let geladen = Some(felder::text(&status, "modell")).filter(|id| !id.is_empty() && felder::ja(&status, "laeuft"));
    if geladen.is_none() && !felder::ja(&status, "auto_laden") {
        return Err("Es ist kein Modell geladen, und „Bei Anfragen laden“ ist aus.".into());
    }
    let id = geladen.map(String::from).or(konfig::einstellungen_laden().modell).ok_or("Noch kein Modell ausgewählt.")?;
    let modell = konfig::modell_finden(&id)?;
    let lage = match geladen {
        Some(_) if !felder::ja(&status, "bereit") => Lage::Laedt(felder::zahl(&status, "fortschritt").unwrap_or(0)),
        // schlafend hat es den Speicher freigegeben
        Some(_) if !felder::ja(&status, "schlaeft") => Lage::Bereit,
        _ => Lage::Aus,
    };
    Ok(Modellstand { name: modell.anzeige().into(), denkt: analyse::faehigkeiten(&modell).denken, id, lage })
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::io::Write;

    /// Nachgebaute Weiche: Auf „Fehler“ kommt einer, sonst wiederholt sie die letzte Frage in Stuecken. Gibt den Port
    /// zurueck und schreibt mit, was gefragt wurde.
    pub fn nachgebaut() -> (u16, Arc<Mutex<Vec<Value>>>) {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let (port, gefragt) = (server.server_addr().to_ip().unwrap().port(), Arc::new(Mutex::new(Vec::new())));
        let liste = gefragt.clone();
        std::thread::spawn(move || {
            for mut anfrage in server.incoming_requests() {
                let a = netz::rumpf(&mut anfrage).1;
                let frage = a["messages"].as_array().and_then(|n| n.last()).map_or("", |n| felder::text(n, "content")).to_string();
                sperren(&liste).push(a);
                if frage == "Fehler" {
                    netz::antworten(anfrage, 503, json!({"error": {"message": "Kein Platz."}}).to_string());
                    continue;
                }
                std::thread::spawn(move || {
                    let mut aus = anfrage.into_writer();
                    let _ = write!(aus, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n");
                    let mut stueck = |delta: Value| {
                        let _ = write!(aus, "data: {}\n\n", json!({"choices": [{"index": 0, "delta": delta}]}));
                        let _ = aus.flush();
                    };
                    stueck(json!({"role": "assistant", "content": null}));
                    stueck(json!({"reasoning_content": "Hm"}));
                    if frage != "Nichts" {
                        stueck(json!({"content": "\n\n"}));
                        stueck(json!({"content": "Du sagst: "}));
                        if frage == "Ewig" {
                            std::thread::sleep(Duration::from_secs(1));
                        }
                        stueck(json!({"content": frage}));
                    }
                    let _ = write!(aus, "data: [DONE]\n\n");
                    let _ = aus.flush();
                });
            }
        });
        (port, gefragt)
    }

    fn warten(g: &Gespraech, bis: impl Fn(&Stand) -> bool) -> Stand {
        let beginn = std::time::Instant::now();
        while !bis(&g.stand()) {
            assert!(beginn.elapsed() < Duration::from_secs(10), "{:?}", g.stand());
            std::thread::sleep(Duration::from_millis(5));
        }
        g.stand()
    }

    #[test]
    fn frage_und_antwort() {
        let (port, gefragt) = nachgebaut();
        let g = Gespraech::neu(port, || {});
        g.fragen("m", " Hallo \n", false);
        assert_eq!(g.stand().verlauf[0], Nachricht { vom_modell: false, text: "Hallo".into() });
        let s = warten(&g, |s| s.schritt.is_none());
        assert_eq!((s.verlauf[1].text.as_str(), s.fehler), ("Du sagst: Hallo", None));

        // das Modell bekommt den ganzen Verlauf
        g.fragen("m", "Und?", true);
        warten(&g, |s| s.schritt.is_none());
        let zweite = sperren(&gefragt)[1].clone();
        let rollen: Vec<_> = zweite["messages"].as_array().unwrap().iter().map(|n| felder::text(n, "role").to_string()).collect();
        assert_eq!(rollen, ["user", "assistant", "user"]);
        assert_eq!((&zweite["model"], &zweite["chat_template_kwargs"]["enable_thinking"]), (&json!("m"), &json!(true)));

        // ohne Antwort kommt die Frage zurueck, der Verlauf bleibt abwechselnd
        for (frage, grund) in [("Fehler", "Kein Platz."), ("Nichts", "Das Modell hat nichts geantwortet.")] {
            g.fragen("m", frage, false);
            let s = warten(&g, |s| s.schritt.is_none());
            assert_eq!((s.verlauf.len(), s.fehler.as_deref(), g.zurueck().as_deref()), (4, Some(grund), Some(frage)));
        }
        g.vergessen();
        assert!(g.stand().verlauf.is_empty() && g.stand().fehler.is_none());
        assert!(Gespraech::neu(9, || {}).antwort_lesen(0, &Value::Null).unwrap_err().contains("antwortet nicht"));
    }

    #[test]
    fn abgebrochen_schreibt_nichts_mehr() {
        let (port, _) = nachgebaut();
        let g = Gespraech::neu(port, || {});
        g.fragen("m", "Ewig", false);
        let s = warten(&g, |s| s.schritt == Some(Schritt::Schreibt));
        assert_eq!(s.verlauf[1].text, "Du sagst: ");
        g.anhalten();
        g.fragen("m", "Neu", false);
        warten(&g, |s| s.schritt.is_none());
        // so lange, bis auch der Rest der ersten Antwort angekommen waere
        std::thread::sleep(Duration::from_millis(1200));
        let texte: Vec<_> = g.stand().verlauf.into_iter().map(|n| n.text).collect();
        assert_eq!(texte, ["Ewig", "Du sagst: ", "Neu", "Du sagst: Neu"]);
    }
}
