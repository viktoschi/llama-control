//! Kleine Helfer fuer Threads und Werte, die sich mehrere teilen.

use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

/// Sperrt den Wert auch dann, wenn ein anderer Thread mitten in der Arbeit daran abgestuerzt ist
pub fn sperren<T>(wert: &Mutex<T>) -> MutexGuard<'_, T> {
    wert.lock().unwrap_or_else(|e| e.into_inner())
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
        std::thread::spawn(move || tx.send(frage()));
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
