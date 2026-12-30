//! HTTP: Zugaenge ins Internet und zu Diensten auf diesem PC, dazu der kleine Server hinter API und Weiche.
//! Er bedient Programme auf diesem PC, aber keine fremden Webseiten.

use crate::threads;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::{IpAddr, TcpStream, ToSocketAddrs};
use std::sync::mpsc::channel;
use std::time::Duration;
use ureq::config::Config;
use ureq::http::{Response, Uri};
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};
use ureq::{Agent, Body, Error};

/// Fuer Adressen im Internet; Fehlercodes (4xx/5xx) werden zu `Err`
pub fn agent(grenze: Duration) -> Agent {
    // ureq nimmt sonst Rustls und eine eigene Zertifikatsliste; eingebaut ist nur Windows-TLS mit dem Speicher von Windows
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::NativeTls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build();
    zugang(Agent::config_builder().timeout_global(Some(grenze)).user_agent("llama-control").tls_config(tls).build())
}

/// Fuer Server auf 127.0.0.1; Fehlercodes kommen als normale Antwort, damit ihre Meldung lesbar bleibt
pub fn agent_lokal(grenze: Duration) -> Agent {
    zugang(Agent::config_builder().timeout_global(Some(grenze)).http_status_as_error(false).build())
}

/// Wie `agent_lokal`, aber ohne Grenze fuer die ganze Antwort: Lange Texte brauchen ihre Zeit
pub fn agent_geduldig() -> Agent {
    zugang(Agent::config_builder().http_status_as_error(false).timeout_connect(Some(Duration::from_secs(10))).build())
}

fn zugang(einstellungen: Config) -> Agent {
    Agent::with_parts(einstellungen, DefaultConnector::default(), Namen)
}

/// Schlaegt Rechnernamen nach. ureq startet dafuer sonst bei jeder Anfrage einen neuen Thread, sogar fuer 127.0.0.1;
/// warum das nicht sein soll, steht bei `threads::im_hintergrund`.
#[derive(Debug)]
struct Namen;

impl Resolver for Namen {
    fn resolve(&self, uri: &Uri, _: &Config, grenze: NextTimeout) -> Result<ResolvedSocketAddrs, Error> {
        let ziel = uri.scheme().zip(uri.authority()).and_then(|(schema, wo)| DefaultResolver::host_and_port(schema, wo));
        let ziel = ziel.ok_or_else(|| Error::BadUri(uri.to_string()))?;
        let (tx, rx) = channel();
        threads::im_hintergrund(move || tx.send(ziel.to_socket_addrs()));
        let gefunden = rx.recv_timeout(*grenze.after).map_err(|_| Error::Timeout(grenze.reason))??;
        let mut adressen = self.empty();
        gefunden.take(16).for_each(|a| adressen.push(a)); // mehr passen nicht hinein
        if adressen.is_empty() { Err(Error::HostNotFound) } else { Ok(adressen) }
    }
}

/// Nimmt unter dieser Adresse jemand Verbindungen an? Wo niemand lauscht, versucht Windows es zwei Sekunden lang und sagt
/// erst dann ab, sogar auf 127.0.0.1. Wer lauscht, antwortet dort sofort, auch wenn er gerade rechnet.
pub fn lauscht(url: &str) -> bool {
    let ziel = url.parse::<Uri>().ok().and_then(|u| DefaultResolver::host_and_port(u.scheme()?, u.authority()?));
    let adressen = ziel.and_then(|z| z.to_socket_addrs().ok()).into_iter().flatten();
    adressen.take(2).any(|a| TcpStream::connect_timeout(&a, Duration::from_millis(300)).is_ok())
}

/// Ein Port, den gerade niemand benutzt
pub fn freier_port() -> u16 {
    let lauscher = std::net::TcpListener::bind("127.0.0.1:0");
    lauscher.and_then(|l| l.local_addr()).map_or(0, |a| a.port())
}

/// Rumpf einer Antwort als JSON
pub fn json(antwort: Result<Response<Body>, Error>) -> Result<Value, String> {
    // die Versionsliste von LiteLLM ist ueber 10 MB gross
    antwort.and_then(|mut a| a.body_mut().with_config().limit(64 * 1024 * 1024).read_json()).map_err(|e| e.to_string())
}

/// Nimmt auf 127.0.0.1 Anfragen an, in einem eigenen Thread
pub fn server(name: &str, port: u16, behandeln: impl Fn(tiny_http::Request) + Send + 'static) -> Result<(), String> {
    let server = tiny_http::Server::http(("127.0.0.1", port)).map_err(|e| e.to_string())?;
    let thread = std::thread::Builder::new().name(name.into());
    let annehmen = move |anfrage| if fremde_webseite(&anfrage) { abweisen(anfrage) } else { behandeln(anfrage) };
    thread.spawn(move || server.incoming_requests().for_each(annehmen)).map_err(|e| e.to_string())?;
    Ok(())
}

// ---------------------------------------------------------------- Fremde Webseiten

/// Ein Browser laesst jede Webseite Anfragen an diesen PC schicken, auch wenn sie die Antwort nicht lesen darf: Sie
/// koennte sonst Modelle starten und stoppen. Er nennt dabei die Herkunft der Seite; andere Programme schicken keine mit.
fn fremde_webseite(anfrage: &tiny_http::Request) -> bool {
    let kopf = |name: &'static str| anfrage.headers().iter().find(|h| h.field.equiv(name)).map(|h| h.value.as_str());
    kopf("Origin").is_some_and(|o| !herkunft_erlaubt(o)) || kopf("Host").is_some_and(|h| !name_erlaubt(h))
}

/// Seiten von diesem PC und installierte Programme (`app://…`, `chrome-extension://…`). „null“ kann jede Seite schicken.
fn herkunft_erlaubt(herkunft: &str) -> bool {
    match herkunft.split_once("://") {
        Some(("http" | "https", adresse)) => {
            let name = rechnername(adresse);
            name == "localhost" || name.ends_with(".localhost") || name.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
        }
        Some(_) => true,
        None => false,
    }
}

/// Eine Webseite kann ihren eigenen Namen auf diesen PC zeigen lassen, dann haelt der Browser beide fuer dieselbe Seite.
/// Deshalb gelten nur Adressen und Namen, die im Internet niemand anmelden kann (auch die von Docker und Tailscale).
fn name_erlaubt(host: &str) -> bool {
    const NICHT_OEFFENTLICH: [&str; 5] = [".localhost", ".local", ".lan", ".internal", ".ts.net"];
    let name = rechnername(host).to_lowercase();
    !name.contains('.') || name.parse::<IpAddr>().is_ok() || NICHT_OEFFENTLICH.iter().any(|ende| name.ends_with(ende))
}

/// „name“ aus „name:port“, „::1“ aus „[::1]:port“
fn rechnername(adresse: &str) -> &str {
    match adresse.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(v6),
        None => adresse.split(':').next().unwrap_or(adresse),
    }
}

/// In der Form, die API und Weiche fuer Fehler benutzen
fn abweisen(anfrage: tiny_http::Request) {
    let text = "Fremde Webseiten haben hier keinen Zugriff.";
    let fehler = json!({"message": text, "type": "llama_control", "code": 403});
    antworten(anfrage, 403, json!({"ok": false, "meldung": text, "error": fehler}).to_string());
}

// ---------------------------------------------------------------- Anfragen und Antworten

/// Rumpf einer Anfrage: die Bytes und, wenn es JSON ist, der Wert (sonst Null)
pub fn rumpf(anfrage: &mut tiny_http::Request) -> (Vec<u8>, Value) {
    let mut bytes = Vec::new();
    let _ = anfrage.as_reader().read_to_end(&mut bytes);
    let wert = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (bytes, wert)
}

/// Fehlermeldung in der Form, die Programme verstehen
pub fn fehler(anfrage: tiny_http::Request, code: u16, text: &str) {
    // `type` ganz oben erwarten Programme, die mit Claude reden; die anderen lesen nur `error`
    let fehler = json!({"type": "error", "error": {"message": text, "type": "llama_control", "code": code}});
    antworten(anfrage, code, fehler.to_string());
}

/// Streamt die Antwort eines Dienstes auf diesem PC Stueck fuer Stueck an das Programm zurueck, das gefragt hat.
/// `mit` waehlt nach dem Namen (klein geschrieben) die Kopfzeilen, die mitkommen.
pub fn zurueckgeben(anfrage: tiny_http::Request, antwort: Response<Body>, mit: impl Fn(&str) -> bool) {
    let code = antwort.status();
    let mut kopf = format!("HTTP/1.1 {} {}\r\n", code.as_u16(), code.canonical_reason().unwrap_or(""));
    let mut mit_vorrat = false;
    let nur_kopf = *anfrage.method() == tiny_http::Method::Head;
    for (name, wert) in antwort.headers() {
        // Laenge und Verbindung gelten nur fuer die Strecke zum Dienst; ohne Inhalt ist die Laenge eine Auskunft
        let strecke = ["transfer-encoding", "connection", "keep-alive"].contains(&name.as_str()) || (name == "content-length" && !nur_kopf);
        if !strecke
            && mit(name.as_str())
            && let Ok(wert) = wert.to_str()
        {
            kopf += &format!("{name}: {wert}\r\n");
            mit_vorrat |= name == "cache-control";
        }
    }
    if !mit_vorrat {
        kopf += "Cache-Control: no-cache\r\n";
    }
    let leer = nur_kopf || [204, 304].contains(&code.as_u16());
    let (leser, mut aus) = (antwort.into_body().into_reader(), anfrage.into_writer());
    // eigener Ausgang statt tiny_http-Antwort: tiny_http puffert Chunks bis 8 KB, das bremst das Streaming.
    // Ein Fehler heisst, dass die Gegenstelle abgebrochen hat.
    let _ = if leer {
        write!(aus, "{kopf}Connection: close\r\n\r\n").and_then(|()| aus.flush())
    } else {
        durchreichen(leser, aus, &format!("{kopf}Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n"))
    };
}

/// Schreibt alles Gelesene sofort weiter, in Stuecken nach „Transfer-Encoding: chunked“
fn durchreichen(mut leser: impl Read, mut aus: impl Write, kopf: &str) -> std::io::Result<()> {
    aus.write_all(kopf.as_bytes())?;
    let mut puffer = vec![0u8; 16 * 1024];
    while let Ok(n @ 1..) = leser.read(&mut puffer) {
        write!(aus, "{n:x}\r\n")?;
        aus.write_all(&puffer[..n])?;
        aus.write_all(b"\r\n")?;
        aus.flush()?;
    }
    aus.write_all(b"0\r\n\r\n")?;
    aus.flush()
}

pub fn antworten(anfrage: tiny_http::Request, code: u16, json: String) {
    let art = tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"application/json; charset=utf-8"[..]).unwrap();
    let _ = anfrage.respond(tiny_http::Response::from_string(json).with_status_code(code).with_header(art));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};

    #[test]
    fn antwort_in_stuecken() {
        let mut aus = Vec::new();
        durchreichen(&b"hallo"[..], &mut aus, "KOPF\r\n\r\n").unwrap();
        assert_eq!(aus, b"KOPF\r\n\r\n5\r\nhallo\r\n0\r\n\r\n");
    }

    #[test]
    fn namen_werden_zu_adressen() {
        let nachsehen = |url: &str| Namen.resolve(&url.parse().unwrap(), &Config::default(), NextTimeout::default());
        assert_eq!(nachsehen("http://127.0.0.1:8188/queue").unwrap()[0].to_string(), "127.0.0.1:8188");
        assert_eq!(nachsehen("https://[::1]").unwrap()[0].to_string(), "[::1]:443", "ohne Port gilt der uebliche");
        assert!(nachsehen("http://localhost:81").unwrap().iter().all(|a| a.ip().is_loopback() && a.port() == 81));
        assert!(matches!(nachsehen("/nur/ein/pfad"), Err(Error::BadUri(_))));
    }

    #[test]
    fn geschlossener_port_faellt_schnell_auf() {
        let lauscher = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", lauscher.local_addr().unwrap());
        assert!(lauscht(&url) && lauscht(&format!("{url}/queue")));
        drop(lauscher);
        let beginn = std::time::Instant::now();
        assert!(!lauscht(&url) && !lauscht("kein url"));
        assert!(beginn.elapsed() < Duration::from_millis(1500), "{:?}", beginn.elapsed());
    }

    #[test]
    fn webseiten_bleiben_draussen() {
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        server("test", port, |anfrage| antworten(anfrage, 200, "{}".into())).unwrap();
        // so, wie es ueber die Leitung geht; Browser lassen sich Origin und Host nicht aendern
        let code = |kopf: &str| {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            write!(s, "POST /stopp HTTP/1.1\r\n{kopf}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            let mut antwort = String::new();
            s.read_to_string(&mut antwort).unwrap();
            antwort.split(' ').nth(1).unwrap().parse::<u16>().unwrap()
        };
        let hier = format!("127.0.0.1:{port}");
        for host in [&hier, "localhost", "[::1]:8098", "host.docker.internal:8098", "gaming-pc", "pc.netz.ts.net", "192.168.1.5:8098"] {
            assert_eq!(code(&format!("Host: {host}")), 200, "Programm ueber {host}");
        }
        for host in ["boese.example", "boese.example:8098", "127.0.0.1.boese.example", "localhost.", "ts.net.boese.example"] {
            assert_eq!(code(&format!("Host: {host}")), 403, "umgeleiteter Name {host}");
        }
        for herkunft in ["http://localhost:3000", "http://127.0.0.1:8188", "http://[::1]:80", "https://a.localhost", "app://obsidian.md"] {
            assert_eq!(code(&format!("Host: {hier}\r\nOrigin: {herkunft}")), 200, "{herkunft}");
        }
        for herkunft in ["https://boese.example", "http://localhost.boese.example", "http://127.0.0.1.boese.example:80", "null"] {
            assert_eq!(code(&format!("Host: {hier}\r\nOrigin: {herkunft}")), 403, "{herkunft}");
            assert_eq!(code(&format!("Host: {hier}\r\norigin: {herkunft}")), 403, "{herkunft}, klein geschrieben");
        }
    }
}
