//! Schreibt ins Protokoll, was sonst niemand bemerkt: wann der PC im Standby war, wenn Windows den Programmen kaum noch
//! Speicher geben kann, und wenn Llama Control selbst viel mehr reserviert als bisher. Letzteres liegt meist am
//! Grafiktreiber, etwa wenn staendig neue Threads starten (siehe `threads::im_hintergrund`); mit der Uhrzeit und den
//! Zeilen davor laesst sich der Ausloeser finden.

use crate::kern::Geteilt;
use crate::protokoll::Art;
use crate::speicher::{self, Speicher, Zusage, gb};
use crate::{fenster, zeit};
use std::time::{Duration, SystemTime};

const TAKT: Duration = Duration::from_secs(60);
/// Um so viel muss sich der eigene Speicher aendern (MiB)
const SPRUNG: f64 = 200.0;

pub fn starten(z: Geteilt) {
    std::thread::spawn(move || {
        let mut bisher = speicher::eigener();
        let mut knapp = false;
        loop {
            let beginn = SystemTime::now();
            std::thread::sleep(TAKT);
            if let Some(dauer) = standby(beginn, SystemTime::now()) {
                z.log(format!("Der PC war {} im Standby", zeit::dauer(dauer)), Art::Info);
            }
            let speicher = z.lesen().speicher;
            let eigener = speicher::eigener();
            if (eigener - bisher).abs() >= SPRUNG {
                z.log(meldung(bisher, eigener, &speicher), Art::Info);
                bisher = eigener;
            }
            let bisher_knapp = knapp;
            knapp = wird_knapp(&speicher.zusage, bisher_knapp);
            if knapp && !bisher_knapp {
                let rest = gb(speicher.zusage.frei + speicher.zusage.wachstum);
                z.log(
                    format!("Windows kann allen Programmen zusammen nur noch {rest} GB geben. Brauchen sie mehr, stürzen sie ab."),
                    Art::Warn,
                );
            }
        }
    });
}

/// Fast nichts mehr zu vergeben? Entwarnung gibt es erst mit etwas Abstand, sonst stuende es immer wieder im Protokoll.
fn wird_knapp(z: &Zusage, bisher: bool) -> bool {
    z.frei > 0.0 && z.frei + z.wachstum < if bisher { 4096.0 } else { 1536.0 }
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
    fn knapper_speicher_faellt_einmal_auf() {
        let mit = |frei, wachstum| Zusage { frei, wachstum, volles_laufwerk: None };
        assert!(wird_knapp(&mit(1_000.0, 0.0), false) && !wird_knapp(&mit(1_000.0, 9_000.0), false), "die Datei kann noch wachsen");
        assert!(!wird_knapp(&mit(3_000.0, 0.0), false) && wird_knapp(&mit(3_000.0, 0.0), true));
        assert!(!wird_knapp(&mit(5_000.0, 0.0), true));
        assert!(!wird_knapp(&Zusage::default(), false), "unbekannt");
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
