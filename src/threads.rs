//! Kleine Helfer fuer Threads und Werte, die sich mehrere teilen.

use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

/// Sperrt den Wert auch dann, wenn ein anderer Thread mitten in der Arbeit daran abgestuerzt ist
pub fn sperren<T>(wert: &Mutex<T>) -> MutexGuard<'_, T> {
    wert.lock().unwrap_or_else(|e| e.into_inner())
}

type Arbeit = Box<dyn FnOnce() + Send>;

/// Threads, die gerade nichts zu tun haben
static WARTENDE: Mutex<Vec<Sender<Arbeit>>> = Mutex::new(Vec::new());

/// Erledigt etwas im Hintergrund, moeglichst in einem Thread, der schon da ist. Ein neuer ist teuer: Sobald das Fenster
/// einmal gezeichnet hat, behaelt der OpenGL-Treiber von NVIDIA fuer jeden rund 70 KB bis zum Programmende (gemessen mit
/// 610.88). Bei den paar Anfragen, die der Kern alle zwei Sekunden stellt, waren das 500 MB in der Stunde.
pub fn im_hintergrund<T>(arbeit: impl FnOnce() -> T + Send + 'static) {
    let mut arbeit: Arbeit = Box::new(move || drop(arbeit()));
    if let Some(wartender) = sperren(&WARTENDE).pop() {
        let Err(zurueck) = wartender.send(arbeit) else { return };
        arbeit = zurueck.0;
    }
    let (tx, rx) = channel();
    let _ = tx.send(arbeit);
    let _ = std::thread::Builder::new().name("hintergrund".into()).spawn(move || {
        for arbeit in &rx {
            arbeit();
            sperren(&WARTENDE).push(tx.clone());
        }
    });
}

/// Eine Frage, deren Antwort im Hintergrund geholt wird, damit das Fenster nicht stockt. Eine neue ersetzt die alte.
#[derive(Default)]
pub enum Abfrage<T> {
    /// nichts gefragt
    #[default]
    Leer,
    Laeuft(Receiver<Result<T, String>>),
    Fertig(Result<T, String>),
}

impl<T: Send + 'static> Abfrage<T> {
    pub fn starten(frage: impl FnOnce() -> Result<T, String> + Send + 'static) -> Abfrage<T> {
        let (tx, rx) = channel();
        im_hintergrund(move || tx.send(frage()));
        Abfrage::Laeuft(rx)
    }

    /// Ist die Antwort da? Einmal je Bild aufrufen.
    pub fn abholen(&mut self) {
        let Abfrage::Laeuft(rx) = self else { return };
        match rx.try_recv() {
            Ok(antwort) => *self = Abfrage::Fertig(antwort),
            Err(TryRecvError::Disconnected) => *self = Abfrage::Fertig(Err("Unerwarteter Fehler, siehe Protokoll.".into())),
            Err(TryRecvError::Empty) => {}
        }
    }

    pub fn laeuft(&self) -> bool {
        matches!(self, Abfrage::Laeuft(_))
    }
}

/// Fuehrt `arbeit` sofort und danach alle `stunden` aus; nach einem Fehler (false, etwa noch kein Netz) schon nach
/// zehn Minuten wieder
pub fn regelmaessig(stunden: u64, mut arbeit: impl FnMut() -> bool + Send + 'static) {
    if cfg!(test) {
        return; // Tests sehen nicht im Internet nach
    }
    std::thread::spawn(move || {
        loop {
            let pause = Duration::from_secs(if arbeit() { stunden * 3600 } else { 600 });
            let beginn = SystemTime::now();
            while let Some(schlaf) = naechster_schlaf(beginn, SystemTime::now(), pause) {
                std::thread::sleep(schlaf);
            }
        }
    });
}

/// Wie lange bis zum Ende der Pause noch schlafen? Hoechstens eine Minute am Stueck: Im Standby steht `sleep` still,
/// die Uhr nicht. None = die Pause ist um, auch wenn jemand die Uhr zurueckgestellt hat.
fn naechster_schlaf(beginn: SystemTime, jetzt: SystemTime, pause: Duration) -> Option<Duration> {
    let rest = pause.checked_sub(jetzt.duration_since(beginn).ok()?)?;
    (!rest.is_zero()).then(|| rest.min(Duration::from_secs(60)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abfrage_endet_immer() {
        let warten = |mut a: Abfrage<u32>| {
            while a.laeuft() {
                a.abholen();
            }
            a
        };
        assert!(matches!(warten(Abfrage::starten(|| Ok(7))), Abfrage::Fertig(Ok(7))));
        assert!(matches!(warten(Abfrage::starten(|| panic!("Test"))), Abfrage::Fertig(Err(_))));
    }

    #[test]
    fn threads_werden_wieder_benutzt() {
        let (tx, rx) = channel();
        let threads: std::collections::HashSet<_> = (0..200)
            .map(|_| {
                let tx = tx.clone();
                im_hintergrund(move || tx.send(std::thread::current().id()));
                rx.recv().unwrap()
            })
            .collect();
        // einer meldet sich erst kurz nach der Antwort wieder frei, daher sind es ein paar
        assert!(threads.len() < 50, "{} Threads fuer 200 kurze Arbeiten", threads.len());
    }

    #[test]
    fn pausen_gehen_nach_der_uhr() {
        let beginn = SystemTime::now();
        let tag = Duration::from_secs(24 * 3600);
        let nach = |sekunden| naechster_schlaf(beginn, beginn + Duration::from_secs(sekunden), tag);
        assert_eq!(nach(0), Some(Duration::from_secs(60)));
        assert_eq!(nach(24 * 3600 - 5), Some(Duration::from_secs(5)));
        assert_eq!(nach(24 * 3600), None);
        assert_eq!(nach(30 * 3600), None, "der PC hat geschlafen");
        assert_eq!(naechster_schlaf(beginn, beginn - Duration::from_secs(1), tag), None, "Uhr zurueckgestellt");
    }
}
