//! LiteLLM erst starten, wenn es jemand braucht. Auf seinem Port lauscht dann Llama Control selbst: Mit den ersten Daten
//! startet es LiteLLM auf einem freien Port und reicht von da an alles durch, Byte fuer Byte. Fragt lange niemand,
//! beendet es LiteLLM wieder; solange noch eine Antwort aussteht, bleibt es.

use super::{pid, port_belegt, sperre, starten_und_abwarten, stoppen};
use crate::kern::{Art, Geteilt};
use crate::threads::{self, sperren};
use serde_json::json;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// So lange ohne Anfrage bleibt LiteLLM noch
pub const RUHE: Duration = Duration::from_secs(30 * 60);
/// So lange darf sich ein Programm nach dem Verbinden mit seiner Anfrage Zeit lassen
const ERSTE_DATEN: Duration = Duration::from_secs(60);

static EINGANG: Mutex<Option<Eingang>> = Mutex::new(None);
static VERKEHR: Verkehr = Verkehr::neu();

/// Der offene Port; mit ihm endet der Thread, der dort annimmt
struct Eingang {
    port: u16,
    zu: Arc<AtomicBool>,
}

impl Drop for Eingang {
    fn drop(&mut self) {
        self.zu.store(true, Ordering::Relaxed);
        // weckt den Thread, der auf die naechste Verbindung wartet
        let _ = TcpStream::connect_timeout(&([127, 0, 0, 1], self.port).into(), Duration::from_secs(1));
    }
}

/// Wartet Llama Control statt LiteLLM auf Anfragen?
pub fn wartet() -> bool {
    sperren(&EINGANG).is_some()
}

/// Nimmt auf diesem Port Verbindungen an; None schliesst ihn wieder
pub(super) fn einrichten(port: Option<u16>, z: &Geteilt) -> Result<(), String> {
    let mut eingang = sperren(&EINGANG);
    if eingang.as_ref().map(|e| e.port) == port {
        return Ok(());
    }
    *eingang = None;
    let Some(port) = port else { return Ok(()) };
    if let Some(wer) = port_belegt(port) {
        return Err(format!("LiteLLM: Port {port} ist von {wer} belegt."));
    }
    let lauscher = TcpListener::bind(("127.0.0.1", port)).map_err(|e| format!("LiteLLM: Port {port} geht nicht auf: {e}"))?;
    let zu = Arc::new(AtomicBool::new(false));
    let (z, ende) = (z.clone(), zu.clone());
    let annehmen = move || {
        for kunde in lauscher.incoming().flatten().take_while(|_| !ende.load(Ordering::Relaxed)) {
            let z = z.clone();
            threads::im_hintergrund(move || verbinden(kunde, &VERKEHR, || server(&z)));
        }
    };
    std::thread::Builder::new().name("litellm-eingang".into()).spawn(annehmen).map_err(|e| e.to_string())?;
    *eingang = Some(Eingang { port, zu });
    Ok(())
}

/// Verbindung zu LiteLLM; startet es, wenn es nicht laeuft
fn server(z: &Geteilt) -> Option<TcpStream> {
    let port = {
        let _sperre = sperre();
        starten_und_abwarten(z)?
    };
    // Ein eben erst von Hand gestartetes LiteLLM lauscht noch nicht
    let beginn = Instant::now();
    while pid().is_some() && beginn.elapsed() < Duration::from_secs(120) {
        if let Ok(server) = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(500)) {
            return Some(server);
        }
    }
    None
}

/// Alle paar Sekunden aufrufen: beendet LiteLLM, wenn es lange niemand gebraucht hat
pub fn ruhezeit(z: &Geteilt) {
    if !wartet() || pid().is_none() || !VERKEHR.ruht(RUHE) {
        return;
    }
    let _sperre = sperre();
    // inzwischen kann eine Anfrage gekommen sein
    if VERKEHR.ruht(RUHE) {
        stoppen();
        z.log(format!("LiteLLM beendet ({} min ohne Anfrage), die nächste startet es wieder", RUHE.as_secs() / 60), Art::Info);
    }
}

/// LiteLLM startet auch von Hand oder zur Probe: Die Ruhezeit zaehlt ab da
pub(super) fn benutzt() {
    *sperren(&VERKEHR.zuletzt) = Some(Instant::now());
}

// ---------------------------------------------------------------- Durchreichen

/// Wann zuletzt Daten flossen, und auf wie viele Antworten noch jemand wartet
struct Verkehr {
    zuletzt: Mutex<Option<Instant>>,
    offen: AtomicUsize,
}

impl Verkehr {
    const fn neu() -> Verkehr {
        Verkehr { zuletzt: Mutex::new(None), offen: AtomicUsize::new(0) }
    }

    fn ruht(&self, dauer: Duration) -> bool {
        self.offen.load(Ordering::Relaxed) == 0 && sperren(&self.zuletzt).is_none_or(|t| t.elapsed() >= dauer)
    }
}

/// Eine Verbindung. Kam zuletzt etwas vom Programm, steht die Antwort noch aus.
struct Verbindung<'a> {
    verkehr: &'a Verkehr,
    offen: AtomicBool,
}

impl Verbindung<'_> {
    fn daten(&self, anfrage: bool) {
        *sperren(&self.verkehr.zuletzt) = Some(Instant::now());
        match (self.offen.swap(anfrage, Ordering::Relaxed), anfrage) {
            (false, true) => _ = self.verkehr.offen.fetch_add(1, Ordering::Relaxed),
            (true, false) => _ = self.verkehr.offen.fetch_sub(1, Ordering::Relaxed),
            _ => {}
        }
    }
}

impl Drop for Verbindung<'_> {
    fn drop(&mut self) {
        self.daten(false);
    }
}

/// Reicht eine Verbindung durch, bis eine Seite sie beendet. `server` holt erst mit den ersten Daten die Gegenstelle:
/// Wer nur nachsieht, ob der Port offen ist, startet nichts.
fn verbinden(mut kunde: TcpStream, verkehr: &'static Verkehr, server: impl FnOnce() -> Option<TcpStream>) {
    let _ = kunde.set_read_timeout(Some(ERSTE_DATEN));
    if !matches!(kunde.peek(&mut [0]), Ok(1)) {
        return;
    }
    let _ = kunde.set_read_timeout(None);
    let verbindung = Arc::new(Verbindung { verkehr, offen: AtomicBool::new(false) });
    verbindung.daten(true);
    let Some(mut server) = server() else { return absagen(&mut kunde) };
    let (Ok(mut hin_von), Ok(mut hin_nach)) = (kunde.try_clone(), server.try_clone()) else { return };
    for s in [&kunde, &server] {
        // kleine Stuecke einer Antwort sofort weitergeben
        let _ = s.set_nodelay(true);
    }
    let hin = verbindung.clone();
    threads::im_hintergrund(move || {
        kopieren(&mut hin_von, &mut hin_nach, || hin.daten(true));
        // das Programm ist fertig oder weg; LiteLLM darf noch zu Ende schreiben
        let _ = hin_nach.shutdown(Shutdown::Write);
    });
    kopieren(&mut server, &mut kunde, || verbindung.daten(false));
    for s in [&kunde, &server] {
        let _ = s.shutdown(Shutdown::Both);
    }
}

/// Schreibt alles Gelesene sofort weiter, bis eine Seite zumacht
fn kopieren(von: &mut TcpStream, nach: &mut TcpStream, gelesen: impl Fn()) {
    let mut puffer = vec![0u8; 16 * 1024];
    while let Ok(n @ 1..) = von.read(&mut puffer) {
        gelesen();
        if nach.write_all(&puffer[..n]).is_err() {
            return;
        }
    }
}

/// Sagt dem Programm, warum es keine Antwort gibt
fn absagen(kunde: &mut TcpStream) {
    let text = "LiteLLM startet nicht. Der Grund steht in Llama Control im Reiter LiteLLM unter „Protokoll“.";
    let rumpf = json!({"error": {"message": text, "type": "llama_control", "code": 503}}).to_string();
    let kopf = "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json; charset=utf-8\r\nConnection: close";
    let _ = write!(kunde, "{kopf}\r\nContent-Length: {}\r\n\r\n{rumpf}", rumpf.len());
    let _ = kunde.shutdown(Shutdown::Write);
    // noch lesen, was unterwegs ist: Sonst bricht Windows die Verbindung ab, bevor die Absage ankommt
    let _ = kunde.set_read_timeout(Some(Duration::from_millis(200)));
    let mut rest = [0u8; 4096];
    while let Ok(1..) = kunde.read(&mut rest) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    /// Ein Programm, das fragt, und der Rest dahinter
    fn verbindung(verkehr: &'static Verkehr, server: impl FnOnce() -> Option<TcpStream> + Send + 'static) -> TcpStream {
        let lauscher = TcpListener::bind("127.0.0.1:0").unwrap();
        let programm = TcpStream::connect(lauscher.local_addr().unwrap()).unwrap();
        let (kunde, _) = lauscher.accept().unwrap();
        std::thread::spawn(move || verbinden(kunde, verkehr, server));
        programm
    }

    fn bald(bedingung: impl Fn() -> bool) -> bool {
        (0..200).any(|_| {
            std::thread::sleep(Duration::from_millis(10));
            bedingung()
        })
    }

    #[test]
    fn reicht_durch_und_merkt_offene_antworten() {
        static V: Verkehr = Verkehr::neu();
        let lauscher = TcpListener::bind("127.0.0.1:0").unwrap();
        let ziel = lauscher.local_addr().unwrap();
        let mut programm = verbindung(&V, move || TcpStream::connect(ziel).ok());
        lauscher.set_nonblocking(true).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert!(lauscher.accept().is_err() && V.ruht(Duration::ZERO), "ohne Daten startet nichts");

        lauscher.set_nonblocking(false).unwrap();
        programm.write_all(b"frage").unwrap();
        let (mut litellm, _) = lauscher.accept().unwrap();
        let mut puffer = [0u8; 5];
        litellm.read_exact(&mut puffer).unwrap();
        assert_eq!(&puffer, b"frage");
        assert!(!V.ruht(Duration::ZERO), "die Antwort steht noch aus");

        litellm.write_all(b"hallo").unwrap();
        programm.read_exact(&mut puffer).unwrap();
        assert_eq!(&puffer, b"hallo");
        assert!(bald(|| V.ruht(Duration::ZERO)) && !V.ruht(Duration::from_secs(60)));

        // LiteLLM macht zu: auch das Programm erfaehrt es
        drop(litellm);
        assert_eq!(programm.read(&mut puffer).unwrap_or(0), 0);
    }

    #[test]
    fn abgebrochene_frage_haelt_nichts_auf() {
        static V: Verkehr = Verkehr::neu();
        let lauscher = TcpListener::bind("127.0.0.1:0").unwrap();
        let ziel = lauscher.local_addr().unwrap();
        let mut programm = verbindung(&V, move || TcpStream::connect(ziel).ok());
        programm.write_all(b"frage").unwrap();
        let (mut litellm, _) = lauscher.accept().unwrap();
        drop(programm);
        let mut alles = Vec::new();
        litellm.read_to_end(&mut alles).unwrap();
        drop(litellm);
        assert_eq!(alles, b"frage");
        assert!(bald(|| V.ruht(Duration::ZERO)), "niemand wartet mehr");
    }

    #[test]
    fn absage_wenn_litellm_nicht_startet() {
        static V: Verkehr = Verkehr::neu();
        let mut programm = verbindung(&V, || None);
        programm.write_all(b"GET / HTTP/1.1\r\n\r\n").unwrap();
        let mut antwort = String::new();
        programm.read_to_string(&mut antwort).unwrap();
        assert!(antwort.starts_with("HTTP/1.1 503") && antwort.contains("LiteLLM startet nicht"), "{antwort}");
        assert!(bald(|| V.ruht(Duration::ZERO)));
    }

    #[test]
    fn eingang_geht_auf_und_zu() {
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let z = Geteilt::default();
        einrichten(Some(port), &z).unwrap();
        assert!(wartet() && TcpStream::connect(("127.0.0.1", port)).is_ok());
        einrichten(Some(port), &z).unwrap();
        einrichten(None, &z).unwrap();
        assert!(!wartet());
        let (tx, rx) = channel();
        // der Port ist gleich wieder frei
        std::thread::spawn(move || tx.send(bald(|| TcpListener::bind(("127.0.0.1", port)).is_ok())));
        assert!(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    }
}
