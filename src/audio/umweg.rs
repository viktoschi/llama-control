//! Umweg fuer die Downloads von audio.cpp. Unter Windows stuerzt es ab, sobald einer seiner Threads endet, der verschluesselt
//! mit Hugging Face gesprochen hat, also nach jedem Download (gesehen mit 0.9.9; der Fehler steht in Pull Request 1305 von
//! 0xShug0/audio.cpp). Deshalb fragt es hier, auf diesem PC und ohne Verschluesselung, und Llama Control holt die Antwort.

use crate::modelldownload::Wach;
use crate::{huggingface, netz, threads};
use std::io::{Error, ErrorKind, Read, Result};
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use tiny_http::{Method, Request};
use ureq::http::Response;
use ureq::{Agent, Body, BodyReader};

/// So lange darf eine Verbindung still sein
const STILLE: Duration = Duration::from_secs(60);
/// So lange geht es nach einer Unterbrechung weiter; audio.cpp wartet fuenf Minuten auf neue Daten
const GEDULD: Duration = Duration::from_secs(4 * 60);

/// Damit findet audio.cpp hierher. Wer selbst eine andere Quelle eingestellt hat, behaelt sie.
pub(super) fn umgebung() -> Vec<(&'static str, String)> {
    const QUELLE: &str = "AUDIOCPP_HF_BASE_URL";
    static PORT: LazyLock<Option<u16>> = LazyLock::new(|| {
        let port = netz::freier_port();
        let annehmen = |anfrage| threads::im_hintergrund(move || beantworten(anfrage, &huggingface::adresse()));
        netz::server("audio-download", port, annehmen).ok().map(|()| port)
    });
    match *PORT {
        // Xet, der eigene Weg von Hugging Face fuer grosse Dateien, ginge an diesem Umweg vorbei
        Some(port) if std::env::var_os(QUELLE).is_none() => {
            vec![(QUELLE, format!("http://127.0.0.1:{port}")), ("AUDIOCPP_HF_XET", "0".into())]
        }
        _ => Vec::new(),
    }
}

fn beantworten(anfrage: Request, basis: &str) {
    let ausweis = anfrage.headers().iter().find(|h| h.field.equiv("Authorization")).map(|h| h.value.to_string());
    let datei = Datei { url: format!("{basis}{}", anfrage.url()), ausweis };
    let nur_kopf = *anfrage.method() == Method::Head;
    match datei.anfragen(nur_kopf, 0) {
        Ok(auskunft) if nur_kopf => netz::zurueckgeben(anfrage, auskunft, |_| true),
        Ok(antwort) => {
            let _wach = Wach::halten();
            netz::zurueckgeben(anfrage, antwort_mit_ausdauer(antwort, datei), |_| true);
        }
        Err(e) => netz::fehler(anfrage, 502, &format!("Hugging Face ist nicht erreichbar: {e}")),
    }
}

/// Eine Datei bei Hugging Face
struct Datei {
    url: String,
    ausweis: Option<String>,
}

impl Datei {
    /// Fragt nach der Datei ab dieser Stelle oder nur nach ihren Angaben. Die stehen schon in der ersten Antwort, die zum
    /// Speicherort der Datei weiterschickt.
    fn anfragen(&self, nur_kopf: bool, ab: u64) -> std::result::Result<Response<Body>, ureq::Error> {
        static AGENT: LazyLock<Agent> = LazyLock::new(|| netz::agent(Duration::from_secs(7 * 24 * 3600)));
        let mut anfrage = if nur_kopf { AGENT.head(&self.url) } else { AGENT.get(&self.url) }.header("Accept-Encoding", "identity");
        if let Some(ausweis) = &self.ausweis {
            anfrage = anfrage.header("Authorization", ausweis);
        }
        if ab > 0 {
            anfrage = anfrage.header("Range", format!("bytes={ab}-"));
        }
        let anfrage = anfrage.config().http_status_as_error(false).max_redirects(if nur_kopf { 0 } else { 10 });
        anfrage.timeout_connect(Some(STILLE)).timeout_per_read(Some(STILLE)).build().call()
    }
}

/// Dieselbe Antwort; reisst die Verbindung ab, geht es an derselben Stelle weiter. audio.cpp selbst finge von vorn an.
fn antwort_mit_ausdauer(antwort: Response<Body>, datei: Datei) -> Response<Body> {
    let laenge = antwort.headers().get("content-length").and_then(|l| l.to_str().ok()?.parse().ok());
    let gesamt = laenge.filter(|_| antwort.status() == 200);
    antwort.map(|inhalt| Body::builder().reader(Inhalt { datei, quelle: inhalt.into_reader(), gelesen: 0, gesamt }))
}

struct Inhalt {
    datei: Datei,
    quelle: BodyReader<'static>,
    gelesen: u64,
    /// None, wenn sich nicht sagen laesst, ob schon alles da ist
    gesamt: Option<u64>,
}

impl Read for Inhalt {
    fn read(&mut self, puffer: &mut [u8]) -> Result<usize> {
        let beginn = Instant::now();
        loop {
            let grund = match self.quelle.read(puffer) {
                Ok(0) if self.gesamt.is_some_and(|g| self.gelesen < g) => Error::from(ErrorKind::UnexpectedEof),
                Ok(n) => {
                    self.gelesen += n as u64;
                    return Ok(n);
                }
                Err(e) => e,
            };
            if self.gesamt.is_none() || beginn.elapsed() > GEDULD {
                return Err(grund);
            }
            match self.datei.anfragen(false, self.gelesen) {
                Ok(weiter) if weiter.status() == 206 => self.quelle = weiter.into_body().into_reader(),
                _ => std::thread::sleep(Duration::from_secs(5)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    /// Wie Hugging Face: schickt zum Speicherort weiter; dort reisst die erste Verbindung nach 40 von 100 Bytes ab
    fn nachgebaut() -> String {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let adresse = format!("http://{}", server.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut verbindung in server.incoming().flatten() {
                let kopf: Vec<String> = BufReader::new(&verbindung).lines().map_while(|z| z.ok().filter(|z| !z.is_empty())).collect();
                let ab = kopf.iter().find_map(|z| z.to_lowercase().strip_prefix("range: ").map(String::from));
                let (code, kopf, inhalt) = match (kopf[0].split(' ').nth(1).unwrap(), ab.as_deref()) {
                    ("/modell", _) => ("302 Found", "Location: /speicher\r\nX-Linked-Size: 100\r\nContent-Length: 0", String::new()),
                    ("/speicher", None) => ("200 OK", "Content-Length: 100", "a".repeat(40)),
                    ("/speicher", Some("bytes=40-")) => ("206 Partial Content", "Content-Length: 60", "b".repeat(60)),
                    _ => ("404 Not Found", "Content-Length: 0", String::new()),
                };
                write!(verbindung, "HTTP/1.1 {code}\r\n{kopf}\r\nConnection: close\r\n\r\n{inhalt}").unwrap();
            }
        });
        adresse
    }

    #[test]
    fn angaben_und_inhalt() {
        let (quelle, port) = (nachgebaut(), TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port());
        netz::server("umweg", port, move |anfrage| beantworten(anfrage, &quelle)).unwrap();
        let agent = Agent::config_builder().http_status_as_error(false).max_redirects(0).build().new_agent();
        let hier = |pfad: &str| format!("http://127.0.0.1:{port}{pfad}");

        let auskunft = agent.head(hier("/modell")).call().unwrap();
        assert_eq!((auskunft.status().as_u16(), &auskunft.headers()["x-linked-size"]), (302, &"100".parse().unwrap()));
        assert_eq!(agent.head(hier("/speicher")).call().unwrap().headers()["content-length"], "100", "die Groesse kommt mit");

        let inhalt = agent.get(hier("/modell")).call().unwrap().body_mut().read_to_string().unwrap();
        assert_eq!(inhalt, "a".repeat(40) + &"b".repeat(60), "nach dem Abriss geht es an derselben Stelle weiter");
        assert_eq!(agent.get(hier("/fehlt")).call().unwrap().status(), 404);
    }
}
