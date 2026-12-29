//! Schreibt ins Protokoll, was sonst niemand bemerkt: wann der PC im Standby war, und wenn Llama Control selbst viel
//! mehr Speicher reserviert als bisher. Letzteres liegt meist am Grafiktreiber, etwa wenn staendig neue Threads starten
//! (siehe `threads::im_hintergrund`); mit der Uhrzeit und den Zeilen davor laesst sich der Ausloeser finden.

use crate::kern::Geteilt;
use crate::protokoll::Art;
use crate::speicher::{self, Speicher, gb};
use crate::{fenster, zeit};
use std::time::{Duration, SystemTime};

const TAKT: Duration = Duration::from_secs(60);
/// Um so viel muss sich der eigene Speicher aendern (MiB)
const SPRUNG: f64 = 200.0;

pub fn starten(z: Geteilt) {
    std::thread::spawn(move || {
        let mut bisher = speicher::eigener();
        loop {
            let beginn = SystemTime::now();
            std::thread::sleep(TAKT);
            if let Some(dauer) = standby(beginn, SystemTime::now()) {
                z.log(format!("Der PC war {} im Standby", zeit::dauer(dauer)), Art::Info);
            }
            let eigener = speicher::eigener();
            if (eigener - bisher).abs() >= SPRUNG {
                z.log(meldung(bisher, eigener, &z.lesen().speicher), Art::Info);
                bisher = eigener;
            }
        }
    });
}

/// Wie lange der PC waehrend eines Takts geschlafen hat: `sleep` steht im Standby still, die Uhr nicht
fn standby(beginn: SystemTime, ende: SystemTime) -> Option<Duration> {
    let zusaetzlich = ende.duration_since(beginn).ok()?.checked_sub(TAKT)?;
    (zusaetzlich > Duration::from_secs(90)).then_some(zusaetzlich)
}

fn meldung(bisher: f64, eigener: f64, s: &Speicher) -> String {
    let fenster = if fenster::sichtbar() { "offen" } else { "geschlossen" };
    let gpu = format!("{} von {} GB", gb(s.gpu_belegt), gb(s.gpu_gesamt));
    format!("Llama Control reserviert jetzt {eigener:.0} MB statt {bisher:.0} MB (Fenster {fenster}, Grafikspeicher belegt: {gpu})")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standby_faellt_auf() {
        let beginn = SystemTime::now();
        let nach = |sekunden| standby(beginn, beginn + Duration::from_secs(sekunden));
        assert_eq!(nach(60), None);
        assert_eq!(nach(75), None, "nur ausgelastet");
        assert_eq!(nach(3660), Some(Duration::from_secs(3600)));
        assert_eq!(standby(beginn, beginn - Duration::from_secs(5)), None, "Uhr zurueckgestellt");
    }

    #[test]
    fn eigener_speicher() {
        let vorher = speicher::eigener();
        let viel = vec![1u8; 300 * 1024 * 1024];
        let jetzt = speicher::eigener();
        assert!(jetzt - vorher > SPRUNG && jetzt < 20_000.0, "{vorher} {jetzt} {}", viel[9]);
        assert!(meldung(110.4, 2252.0, &Speicher::default()).contains("jetzt 2252 MB statt 110 MB"));
    }
}
