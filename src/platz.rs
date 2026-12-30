//! Grafikspeicher gibt es nur einmal: Sprachmodell, ComfyUI und audio.cpp teilen ihn sich. Wechsel laufen nacheinander
//! (`sperre`) und warten, bis laufende Antworten fertig sind. Wer rechnet, darf zu Ende rechnen; wer nur noch Modelle
//! haelt, gibt sie ab, wenn ein anderer den Platz braucht oder ihn laenger niemand benutzt hat.

use crate::analyse::Analyse;
use crate::grafikkarte::Grafikkarte;
use crate::kern::{Art, Befehl, Geteilt, Steuerung, Zustand};
use crate::konfig::{Modell, Profil};
use crate::speicher::Speicher;
use crate::threads::sperren;
use crate::weiche::{Absage, auto_laden};
use crate::{audio, comfy, konfig, plan};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::{Duration, Instant};

/// immer nur ein Wechsel zur selben Zeit
static SPERRE: Mutex<()> = Mutex::new(());
/// Antworten, die der llama-server gerade ueber die Weiche schreibt
static ANTWORTEN: Laufende = Laufende::neu();
/// Auftraege, an denen audio.cpp gerade auf der Grafikkarte rechnet
static TOENE: Laufende = Laufende::neu();
/// Bildmodell des laufenden oder letzten Auftrags, und ob ComfyUI gerade rechnet
static COMFY_MODELL: Mutex<Option<(String, bool)>> = Mutex::new(None);
/// so lange wartet ein Wechsel hoechstens auf laufende Antworten
const WARTEN_AUF_ANTWORTEN: Duration = Duration::from_secs(20 * 60);
/// so lange wartet eine Anfrage hoechstens, bis ein anderer auf der Grafikkarte fertig ist
pub const WARTEN_AUF_ANDERE: Duration = Duration::from_secs(10 * 60);

pub static COMFY: Gast = Gast::neu("ComfyUI", comfy_beobachten, comfy::freigeben);
pub static AUDIO: Gast = Gast::neu("audio.cpp", || TOENE.zahl() > 0, audio::freigeben);
static GAESTE: [&Gast; 2] = [&COMFY, &AUDIO];

// ---------------------------------------------------------------- Laufende Antworten

/// Zaehlt, was gerade laeuft; ein Wechsel wartet, bis es nichts mehr ist
struct Laufende {
    zahl: Mutex<usize>,
    geaendert: Condvar,
}

/// Solange dieser Wert lebt, gilt die Antwort als laufend (auch bei Abbruch der Gegenstelle wird er frei)
pub struct Laufend<'a>(&'a Laufende);

impl Laufende {
    const fn neu() -> Laufende {
        Laufende { zahl: Mutex::new(0), geaendert: Condvar::new() }
    }

    fn zahl(&self) -> usize {
        *sperren(&self.zahl)
    }

    fn beginnen(&self) -> Laufend<'_> {
        *sperren(&self.zahl) += 1;
        self.geaendert.notify_all();
        Laufend(self)
    }

    /// true, sobald nichts mehr laeuft; false nach Ablauf der Frist
    fn abwarten(&self, frist: Duration) -> bool {
        self.bis(|zahl| zahl == 0, frist)
    }

    /// true, sobald etwas laeuft; false nach Ablauf der Frist
    fn erwarten(&self, frist: Duration) -> bool {
        self.bis(|zahl| zahl > 0, frist)
    }

    fn bis(&self, passt: impl Fn(usize) -> bool, frist: Duration) -> bool {
        let warten = self.geaendert.wait_timeout_while(sperren(&self.zahl), frist, |zahl| !passt(*zahl));
        let (zahl, _) = warten.unwrap_or_else(PoisonError::into_inner);
        passt(*zahl)
    }
}

impl Drop for Laufend<'_> {
    fn drop(&mut self) {
        *sperren(&self.0.zahl) -= 1;
        self.0.geaendert.notify_all();
    }
}

/// Ab hier schreibt das Sprachmodell; nur mit gehaltener Sperre, dann kommt kein Wechsel dazwischen
pub fn antwort_beginnen() -> Laufend<'static> {
    ANTWORTEN.beginnen()
}

// ---------------------------------------------------------------- Wechsel

/// Wartet, bis kein anderer mehr wechselt
pub fn sperre() -> MutexGuard<'static, ()> {
    sperren(&SPERRE)
}

/// Haelt alles an, wenn gerade nichts rechnet und nichts gewechselt wird
pub fn ruhe() -> Option<MutexGuard<'static, ()>> {
    let sperre = SPERRE.try_lock().ok()?;
    (ANTWORTEN.zahl() + TOENE.zahl() == 0).then_some(sperre)
}

/// Haelt alles fuer laengere Arbeiten an: wartet, bis nichts mehr rechnet und nichts mehr wechselt.
/// None, wenn `abbruch` vorher Schluss macht.
pub fn anhalten(abbruch: impl Fn() -> bool) -> Option<MutexGuard<'static, ()>> {
    while !abbruch() {
        if let Some(sperre) = ruhe() {
            return Some(sperre);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    None
}

/// Vor jedem Wechsel (mit gehaltener Sperre): erlaubt? Dann laufende Antworten zu Ende schreiben lassen.
pub fn wechsel_vorbereiten(wofuer: &str, z: &Geteilt) -> Result<(), Absage> {
    let erlaubt = || {
        if auto_laden() {
            return Ok(());
        }
        // 400 statt 503: Programme versuchen es sonst immer wieder
        Err((400, format!("{wofuer}: automatisches Laden ist in Llama Control ausgeschaltet.")))
    };
    erlaubt()?;
    antworten_abwarten(wofuer, z)?;
    erlaubt() // kann inzwischen ausgeschaltet worden sein
}

/// Laesst laufende Antworten zu Ende schreiben (mit gehaltener Sperre)
fn antworten_abwarten(wofuer: &str, z: &Geteilt) -> Result<(), Absage> {
    let n = ANTWORTEN.zahl();
    if n == 0 {
        return Ok(());
    }
    z.log(format!("Weiche: {wofuer} wartet auf {n} laufende Antwort(en)"), Art::Info);
    if ANTWORTEN.abwarten(WARTEN_AUF_ANTWORTEN) {
        return Ok(());
    }
    Err((503, format!("{wofuer}: das geladene Modell ist seit 20 Minuten beschäftigt.")))
}

/// Entlaedt das Sprachmodell, damit etwas anderes rechnen kann (mit gehaltener Sperre)
pub fn sprachmodell_entladen(wofuer: &str, z: &Geteilt, kern: &Steuerung) -> Result<(), Absage> {
    if !z.lesen().laeuft {
        return Ok(());
    }
    z.log(format!("Weiche: Sprachmodell wird für {wofuer} entladen"), Art::Info);
    let entladen = kern.ausfuehren(Befehl::Stopp, Duration::from_secs(60));
    entladen.map(|_| ()).map_err(|m| (503, format!("Sprachmodell lässt sich nicht entladen: {m}")))
}

// ---------------------------------------------------------------- ComfyUI und audio.cpp

/// Ein Programm, das neben dem Sprachmodell auf der Grafikkarte rechnet
pub struct Gast {
    name: &'static str,
    rechnet: fn() -> bool,
    freigeben: fn(),
    /// Ende der letzten Arbeit; None, wenn es seinen Grafikspeicher schon abgegeben hat
    zuletzt: Mutex<Option<Instant>>,
}

impl Gast {
    const fn neu(name: &'static str, rechnet: fn() -> bool, freigeben: fn()) -> Gast {
        Gast { name, rechnet, freigeben, zuletzt: Mutex::new(None) }
    }

    /// Haelt es noch Modelle, die ein Start wegraeumen wuerde?
    fn haelt(&self) -> bool {
        sperren(&self.zuletzt).is_some()
    }

    /// Es rechnet gleich oder hat eben gerechnet
    pub fn benutzt(&self) {
        *sperren(&self.zuletzt) = Some(Instant::now());
    }

    /// Es laeuft nicht mehr, sein Speicher ist frei
    pub fn beendet(&self) {
        *sperren(&self.zuletzt) = None;
    }

    /// Gibt seinen Grafikspeicher ab
    pub fn abgeben(&self) {
        // erst hinsehen: Sonst gaelte das letzte Bild spaeter als neues
        (self.rechnet)();
        self.beendet();
        (self.freigeben)();
    }

    /// Gibt ihn ab, ausser es rechnet gerade
    pub fn raeumen(&self, wofuer: &str, z: &Geteilt) {
        if (self.rechnet)() || !self.haelt() {
            return;
        }
        self.abgeben();
        z.log(format!("{} gibt für {wofuer} den Grafikspeicher frei", self.name), Art::Info);
    }

    /// Lange nicht benutzt?
    fn ruht(&self, dauer: Duration) -> bool {
        !(self.rechnet)() && sperren(&self.zuletzt).is_some_and(|t| t.elapsed() >= dauer)
    }
}

/// Vor dem Start eines Sprachmodells: alle sollen Platz machen, ausser sie rechnen gerade
pub fn raeumen(z: &Geteilt) {
    GAESTE.iter().for_each(|g| g.raeumen("das Sprachmodell", z));
}

/// Haelt jemand noch Modelle, die ein Start wegraeumen wuerde?
pub fn haelt_jemand() -> bool {
    GAESTE.iter().any(|g| g.haelt())
}

/// Wer gerade rechnet, wenn das Modell daneben schlechter liefe als danach. `jetzt` nennt das geladene Modell, dessen
/// Speicher ein Wechsel frei macht.
pub fn im_weg(modell: &Modell, profil: &Profil, jetzt: &Zustand) -> Option<&'static str> {
    if profil.modus == "cpu" {
        return None;
    }
    let gast = GAESTE.iter().find(|g| (g.rechnet)())?;
    let analyse = Analyse::lesen(modell).ok()?;
    let speicher = Speicher::jetzt().ohne_modell(jetzt.modell_gpu, jetzt.modell_ram);
    plan::besser_allein(modell, &analyse, profil, plan::messungen_laden().get(&modell.id), &speicher).then_some(gast.name)
}

/// Nach der Ruhezeit den Grafikspeicher zurueckholen, den ComfyUI und audio.cpp noch halten; alle halbe Minute aufrufen
pub fn ruhezeit(z: &Geteilt) {
    let minuten = konfig::einstellungen_laden().comfy_entladen_nach_min as u64;
    for gast in GAESTE {
        if minuten == 0 || !gast.ruht(Duration::from_secs(minuten * 60)) {
            continue;
        }
        let Some(_ruhe) = ruhe() else { return };
        gast.abgeben();
        z.log(format!("{} gibt den Grafikspeicher frei ({minuten} min nicht benutzt)", gast.name), Art::Info);
    }
}

// ---------------------------------------------------------------- ComfyUI

/// Auch Bilder mitzaehlen, die jemand in ComfyUI selbst rechnet. true, solange es rechnet.
pub fn comfy_beobachten() -> bool {
    /// Nummer des letzten bekannten Auftrags
    static GESEHEN: Mutex<Option<String>> = Mutex::new(None);
    let Some(jetzt) = comfy::auftraege() else {
        // ohne Auskunft lieber annehmen, dass es noch Modelle haelt
        sperren(&COMFY.zuletzt).get_or_insert_with(Instant::now);
        return false;
    };
    let mut gesehen = sperren(&GESEHEN);
    if jetzt.rechnet || (jetzt.letzter.is_some() && *gesehen != jetzt.letzter) {
        COMFY.benutzt();
        *gesehen = jetzt.letzter;
    }
    *sperren(&COMFY_MODELL) = jetzt.modell.map(|name| (name, jetzt.rechnet));
    jetzt.rechnet
}

/// Bildmodell, das ComfyUI gerade geladen hat, und ob es rechnet
pub fn comfy_modell(speicher: &Speicher) -> Option<(String, bool)> {
    /// So viel belegt Windows selbst hoechstens (MiB). Ist nicht mehr belegt, wurde das Modell anderswo entladen,
    /// etwa in ComfyUI; das meldet es nicht.
    const OHNE_MODELL_MIB: f64 = 2_000.0;
    let (name, rechnet) = sperren(&COMFY_MODELL).clone()?;
    let leer = speicher.gpu_gesamt > 0.0 && speicher.gpu_belegt < OHNE_MODELL_MIB;
    (rechnet || (COMFY.haelt() && !leer)).then_some((name, rechnet))
}

// ---------------------------------------------------------------- audio.cpp

/// Solange dieser Wert lebt, rechnet audio.cpp; danach haelt es sein Modell noch eine Weile
pub struct Ton(#[allow(dead_code)] Laufend<'static>);

impl Drop for Ton {
    fn drop(&mut self) {
        AUDIO.benutzt();
    }
}

/// Bevor audio.cpp auf der Grafikkarte rechnet: Fehlt ihm Platz, macht erst ComfyUI welchen, dann das Sprachmodell.
/// `bedarf_mib` wird mit gehaltener Sperre gefragt; vorher koennte ihm ein Wechsel das Modell noch wegnehmen. Will es jemand
/// `von_hand`, gilt der Schalter fuer das automatische Laden nicht.
pub fn ton_beginnen(bedarf_mib: impl Fn() -> f64, von_hand: bool, z: &Geteilt, kern: &Steuerung) -> Result<Ton, Absage> {
    const WOFUER: &str = "Ton mit audio.cpp";
    let beginn = Instant::now();
    let mut gemeldet = false;
    loop {
        let sperre = sperre();
        let bedarf = bedarf_mib();
        let passt = || reicht(bedarf);
        if !passt() {
            COMFY.raeumen(AUDIO.name, z);
        }
        if !passt() && (COMFY.rechnet)() && beginn.elapsed() < WARTEN_AUF_ANDERE {
            drop(sperre);
            if !std::mem::replace(&mut gemeldet, true) {
                z.log("audio.cpp wartet, bis ComfyUI fertig ist", Art::Info);
            }
            std::thread::sleep(Duration::from_secs(2));
            continue;
        }
        if !passt() && z.lesen().laeuft {
            if von_hand {
                antworten_abwarten(WOFUER, z)?
            } else {
                wechsel_vorbereiten(WOFUER, z)?
            }
            sprachmodell_entladen(AUDIO.name, z, kern)?;
        }
        return Ok(Ton(TOENE.beginnen()));
    }
}

/// Rechnet audio.cpp auf der Grafikkarte? Wartet hoechstens `frist` darauf.
pub fn ton_erwarten(frist: Duration) -> bool {
    TOENE.erwarten(frist)
}

/// Reicht der freie Grafikspeicher? Ohne NVIDIA-Karte verraet ihn niemand, dann gilt ja.
fn reicht(bedarf_mib: f64) -> bool {
    let s = Speicher::jetzt();
    s.gpu_gesamt == 0.0 || s.gpu_frei >= bedarf_mib
}

/// Platz fuer audio.cpp, ohne zu warten und ohne dass jemand seinen hergeben muss. `frage` sagt mit gehaltener Sperre, ob es
/// losgehen kann; None, wenn nicht oder wenn gerade jemand wechselt.
pub fn ton_nebenher<T>(frage: impl FnOnce() -> Option<T>) -> Option<(T, Ton)> {
    /// Wer nur nachsieht, haelt die Sperre ein paar Millisekunden, ein Wechsel Minuten
    const GEDULD: Duration = Duration::from_millis(50);
    let beginn = Instant::now();
    let _sperre = loop {
        match SPERRE.try_lock() {
            Ok(sperre) => break sperre,
            Err(TryLockError::Poisoned(e)) => break e.into_inner(),
            Err(TryLockError::WouldBlock) if beginn.elapsed() >= GEDULD => return None,
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(5)),
        }
    };
    frage().map(|antwort| (antwort, Ton(TOENE.beginnen())))
}

/// Passt es neben alles, was schon auf der Grafikkarte liegt? Rechnet dort ein fremdes Programm, etwa ein Spiel, gilt nein.
pub fn passt_daneben(bedarf_mib: impl FnOnce() -> f64) -> bool {
    /// Prozent. Fenster und Videos bleiben meist darunter; Spiele mit begrenzter Bildrate liegen oft nur bei der Haelfte.
    const FREMDE_ARBEIT: u32 = 30;
    let fremde = ANTWORTEN.zahl() == 0 && Grafikkarte::jetzt().is_some_and(|karte| karte.last >= FREMDE_ARBEIT);
    !fremde && reicht(bedarf_mib())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn wechsel_wartet_auf_antworten() {
        let l = Laufende::neu();
        assert!(l.abwarten(Duration::ZERO) && !l.erwarten(Duration::from_millis(20)));
        let (a, b) = (l.beginnen(), l.beginnen());
        drop(a);
        assert!(!l.abwarten(Duration::from_millis(20)) && l.erwarten(Duration::ZERO), "eine Antwort laeuft noch");
        std::thread::scope(|s| {
            s.spawn(move || {
                std::thread::sleep(Duration::from_millis(50));
                drop(b);
            });
            assert!(l.abwarten(Duration::from_secs(10)));
        });
        assert_eq!(l.zahl(), 0);
    }

    #[test]
    fn nebenher_wartet_nicht() {
        let sperre = sperre();
        let beginn = Instant::now();
        let gefragt = std::thread::spawn(|| ton_nebenher(|| Some(1)).is_some());
        assert!(!gefragt.join().unwrap() && beginn.elapsed() < Duration::from_secs(5), "ein Wechsel laeuft");
        drop(sperre);
        assert!(ton_nebenher(|| None::<u16>).is_none());
        let (port, ton) = ton_nebenher(|| Some(7u16)).unwrap();
        assert!(port == 7 && TOENE.zahl() > 0 && ruhe().is_none(), "gilt als Arbeit, bis es fertig ist");
        drop(ton);
        assert!(AUDIO.haelt());
    }

    #[test]
    fn gast_macht_platz() {
        static RECHNET: AtomicUsize = AtomicUsize::new(1);
        static FREIGEGEBEN: AtomicUsize = AtomicUsize::new(0);
        static GAST: Gast = Gast::neu("Test", || RECHNET.load(Ordering::Relaxed) > 0, || _ = FREIGEGEBEN.fetch_add(1, Ordering::Relaxed));
        let z = Geteilt::default();
        GAST.raeumen("nichts", &z);
        GAST.benutzt();
        GAST.raeumen("nichts", &z);
        assert!(GAST.haelt() && !GAST.ruht(Duration::ZERO) && FREIGEGEBEN.load(Ordering::Relaxed) == 0, "wer rechnet, bleibt");
        RECHNET.store(0, Ordering::Relaxed);
        assert!(GAST.ruht(Duration::ZERO) && !GAST.ruht(Duration::from_secs(60)));
        GAST.raeumen("einen Test", &z);
        GAST.raeumen("einen Test", &z);
        assert_eq!((GAST.haelt(), FREIGEGEBEN.load(Ordering::Relaxed)), (false, 1), "nur einmal");
        assert!(z.lesen().protokoll.back().unwrap().ganz().ends_with("Test gibt für einen Test den Grafikspeicher frei"));
    }
}
