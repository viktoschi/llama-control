//! Modelle herunterladen: Dateien mit vielen GB, die nach einem Abbruch der Verbindung, im Standby oder nach einem
//! Neustart dort weitermachen, wo sie aufgehoert haben. Es laeuft immer nur ein Sprachmodell und eine Vorlage von ComfyUI.
//!
//! Der Auftrag steht in download.json (download_comfy.json), bis das Modell in der Liste ist. Bis alles da und geprueft ist, heissen die Dateien
//! „….gguf.teil“; so haelt niemand ein halbes Modell fuer ein ganzes.

use crate::kern::{Art, Geteilt};
use crate::kodierung::hex;
use crate::konfig::{self, Empfehlung, Modell};
use crate::pakete::Paket;
use crate::speicher::{MIB, gb};
use crate::threads::{self, sperren};
use crate::{netz, system};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows_sys::Win32::System::Power::{ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState};

/// Welches Modell geladen werden soll
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Auftrag {
    /// so heisst er, solange er laeuft
    pub titel: String,
    pub ordner: PathBuf,
    /// zuerst das Modell oder sein erster Teil; der Name darf mit einem Unterordner beginnen
    pub dateien: Vec<Paket>,
    /// Name in der Liste; None = wie die Datei
    pub name: Option<String>,
    /// Empfehlung des Herstellers; None = was in der Datei steht
    pub sampling: Option<Empfehlung>,
    /// passt nicht auf die Grafikkarte: Das Profil soll den Prozessor nehmen
    pub nur_cpu: bool,
}

impl Auftrag {
    /// Die Datei, die in die Modellliste kommt
    pub fn modell(&self) -> PathBuf {
        self.ordner.join(self.dateien.first().map_or("", |d| d.name.as_str()))
    }

    /// Eintrag fuer die Modellliste, wenn alles geladen ist
    pub fn eintrag(&self, vorhandene: &[Modell]) -> Modell {
        let m = konfig::modell_aus_datei(&self.modell(), vorhandene);
        let name = self.name.clone().unwrap_or(m.name);
        Modell { name, sampling: self.sampling.clone().or(m.sampling), ..m }
    }

    fn gesamt(&self) -> u64 {
        self.dateien.iter().map(|d| d.groesse).sum()
    }

    fn ziel(&self, d: &Paket) -> PathBuf {
        self.ordner.join(&d.name)
    }

    fn halbe_datei(&self, d: &Paket) -> PathBuf {
        self.ordner.join(format!("{}.teil", d.name))
    }
}

/// Ein Auftrag und wie weit er ist; so steht er in download.json
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Merkzettel {
    auftrag: Auftrag,
    /// so viele Dateien sind vollstaendig und geprueft
    fertig: usize,
    /// so viele Bytes der naechsten sind sicher auf der Platte. Was nach einem Absturz dahinter steht, kann Muell sein.
    gesichert: u64,
    /// jemand hat angehalten, also nach einem Neustart nicht von selbst weitermachen
    angehalten: bool,
}

impl Merkzettel {
    /// Liegen alle Dateien unter ihrem richtigen Namen da?
    fn erledigt(&self) -> bool {
        let a = &self.auftrag;
        self.fertig >= a.dateien.len() && a.dateien.iter().all(|d| a.ziel(d).exists())
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub enum Lage {
    /// was gerade passiert, wenn es nicht einfach das Laden ist
    Laeuft(Option<String>),
    /// mit dem Grund, wenn es niemand von Hand war
    Angehalten(Option<String>),
    /// alles da; das Fenster muss das Modell noch in die Liste nehmen
    #[default]
    Fertig,
}

/// Was das Fenster zeigt
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stand {
    pub titel: String,
    pub lage: Lage,
    /// Bytes
    pub geladen: u64,
    pub gesamt: u64,
    /// Bytes je Sekunde; 0, solange es nichts zu messen gibt
    pub tempo: f64,
}

impl Stand {
    pub fn anteil(&self) -> f32 {
        (self.geladen as f64 / self.gesamt.max(1) as f64) as f32
    }

    /// „34 % · 10,9 von 32,0 GB · 48 MB/s · noch 8 Min.“
    pub fn text(&self) -> String {
        let gb = |bytes: u64| gb(bytes as f64 / MIB);
        let mut t = format!("{:.0} % · {} von {} GB", (self.anteil() * 100.0).floor(), gb(self.geladen), gb(self.gesamt));
        if self.tempo > 0.0 && matches!(self.lage, Lage::Laeuft(None)) {
            t += &format!(" · {:.0} MB/s", self.tempo / 1e6);
            let rest = (self.gesamt - self.geladen.min(self.gesamt)) as f64 / self.tempo;
            t += &if rest < 60.0 {
                " · gleich fertig".into()
            } else {
                format!(" · noch {}", crate::zeit::dauer(Duration::from_secs_f64(rest)))
            };
        }
        t
    }
}

#[derive(Default)]
struct Innen {
    offen: Option<Merkzettel>,
    lage: Lage,
    /// Bytes der laufenden Datei
    geladen: u64,
    tempo: Tempo,
}

/// Geglaettete Geschwindigkeit
#[derive(Default)]
struct Tempo {
    zuletzt: Option<(Instant, u64)>,
    bytes_je_s: f64,
}

impl Tempo {
    fn messen(&mut self, geladen: u64) {
        let Some((seit, vorher)) = self.zuletzt else {
            self.zuletzt = Some((Instant::now(), geladen));
            return;
        };
        let dauer = seit.elapsed().as_secs_f64();
        if dauer >= 1.0 {
            let jetzt = geladen.saturating_sub(vorher) as f64 / dauer;
            self.bytes_je_s = if self.bytes_je_s > 0.0 { 0.8 * self.bytes_je_s + 0.2 * jetzt } else { jetzt };
            self.zuletzt = Some((Instant::now(), geladen));
        }
    }
}

/// Warum eine Datei nicht fertig wurde
#[derive(Debug)]
enum Abbruch {
    Angehalten,
    /// ein neuer Versuch kann helfen
    Netz(String),
    /// ein neuer Versuch hilft nicht
    Endgueltig(String),
}

impl Abbruch {
    /// Fehler beim Schreiben oder Lesen auf der eigenen Platte
    fn platte(e: std::io::Error) -> Abbruch {
        Abbruch::Endgueltig(if e.kind() == ErrorKind::StorageFull { "Die Festplatte ist voll.".into() } else { e.to_string() })
    }
}

/// Ein Download, den sich Fenster und Arbeit teilen
#[derive(Clone)]
pub struct Download {
    innen: Arc<Mutex<Innen>>,
    halt: Arc<AtomicBool>,
    z: Geteilt,
    /// download.json
    datei: PathBuf,
}

impl Download {
    /// Mit dem Auftrag, der beim letzten Mal nicht fertig wurde; weiter geht es erst mit `wiederaufnehmen`
    pub fn neu(z: Geteilt, datei: PathBuf) -> Download {
        let offen = konfig::json_laden(&datei).filter(|m: &Merkzettel| !m.auftrag.dateien.is_empty());
        let lage = if offen.as_ref().is_some_and(Merkzettel::erledigt) { Lage::Fertig } else { Lage::Angehalten(None) };
        let geladen = offen.as_ref().map_or(0, |m| m.gesichert);
        let innen = Innen { offen, lage, geladen, tempo: Tempo::default() };
        Download { innen: Arc::new(Mutex::new(innen)), halt: Default::default(), z, datei }
    }

    /// None, wenn es nichts zu laden gibt
    pub fn stand(&self) -> Option<Stand> {
        let i = sperren(&self.innen);
        let m = i.offen.as_ref()?;
        let a = &m.auftrag;
        let geladen = a.dateien.iter().take(m.fertig).map(|d| d.groesse).sum::<u64>() + i.geladen;
        let lage = match &i.lage {
            Lage::Laeuft(_) if self.halt.load(Ordering::Relaxed) => Lage::Laeuft(Some("Wird angehalten …".into())),
            lage => lage.clone(),
        };
        Some(Stand { titel: a.titel.clone(), lage, geladen, gesamt: a.gesamt(), tempo: i.tempo.bytes_je_s })
    }

    pub fn starten(&self, auftrag: Auftrag) -> Result<(), String> {
        platz_pruefen(&auftrag)?;
        {
            let mut i = sperren(&self.innen);
            if i.offen.is_some() {
                return Err("Es läuft schon ein Download.".into());
            }
            self.z.log(format!("Download beginnt: {} ({} GB)", auftrag.titel, gb(auftrag.gesamt() as f64 / MIB)), Art::Info);
            let m = Merkzettel { auftrag, ..Default::default() };
            konfig::json_speichern(&self.datei, &m)?;
            *i = Innen { offen: Some(m), ..Default::default() };
        }
        self.loslegen();
        Ok(())
    }

    /// Nach dem Programmstart: weitermachen, wenn niemand angehalten hat
    pub fn wiederaufnehmen(&self) {
        let offen = sperren(&self.innen).offen.as_ref().is_some_and(|m| !m.angehalten);
        if offen {
            self.fortsetzen();
        }
    }

    pub fn fortsetzen(&self) {
        let steht = matches!(sperren(&self.innen).lage, Lage::Angehalten(_));
        if steht {
            self.merken(|m| m.angehalten = false);
            self.loslegen();
        }
    }

    pub fn anhalten(&self) {
        self.halt.store(true, Ordering::Relaxed);
    }

    /// Gibt einen angehaltenen Download auf und loescht, was davon schon da ist
    pub fn verwerfen(&self) {
        let mut i = sperren(&self.innen);
        if !matches!(i.lage, Lage::Angehalten(_)) {
            return;
        }
        let Some(Merkzettel { auftrag: a, .. }) = i.offen.take() else { return };
        for d in &a.dateien {
            let _ = std::fs::remove_file(a.halbe_datei(d));
        }
        // nur ein leerer Ordner laesst sich so entfernen
        let _ = std::fs::remove_dir(&a.ordner);
        let _ = std::fs::remove_file(&self.datei);
        self.z.log(format!("Download verworfen: {}", a.titel), Art::Info);
    }

    /// Ein fertiges Modell, einmal
    pub fn abholen(&self) -> Option<Auftrag> {
        let mut i = sperren(&self.innen);
        if i.lage != Lage::Fertig {
            return None;
        }
        let m = i.offen.take()?;
        let _ = std::fs::remove_file(&self.datei);
        Some(m.auftrag)
    }

    // ------------------------------------------------------------ Arbeit

    fn loslegen(&self) {
        self.halt.store(false, Ordering::Relaxed);
        self.lage(Lage::Laeuft(None));
        let d = self.clone();
        threads::im_hintergrund(move || {
            let _wach = Wach::halten();
            let arbeit = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| d.alles_laden()));
            let ergebnis = arbeit.unwrap_or_else(|_| Err(Abbruch::Endgueltig("Unerwarteter Fehler, siehe Protokoll.".into())));
            let titel = d.stand().unwrap_or_default().titel;
            // fehlte nur das Netz, geht es nach dem naechsten Programmstart von selbst weiter
            let (angehalten, grund) = match ergebnis {
                Ok(()) => {
                    d.z.log(format!("Download fertig: {titel}"), Art::Ok);
                    return d.lage(Lage::Fertig);
                }
                Err(Abbruch::Angehalten) => (true, None),
                Err(Abbruch::Netz(grund)) => (false, Some(grund)),
                Err(Abbruch::Endgueltig(grund)) => (true, Some(grund)),
            };
            d.merken(|m| m.angehalten = angehalten);
            if let Some(grund) = &grund {
                d.z.log(format!("Download angehalten: {titel}: {grund}"), Art::Warn);
            }
            d.lage(Lage::Angehalten(grund));
        });
    }

    fn lage(&self, lage: Lage) {
        let mut i = sperren(&self.innen);
        i.lage = lage;
        i.tempo = Tempo::default();
    }

    /// Auf dem Merkzettel etwas aendern, auch in der Datei
    fn merken(&self, aendern: impl FnOnce(&mut Merkzettel)) {
        let mut i = sperren(&self.innen);
        if let Some(m) = &mut i.offen {
            aendern(m);
            let _ = konfig::json_speichern(&self.datei, m);
        }
    }

    fn alles_laden(&self) -> Result<(), Abbruch> {
        let Merkzettel { auftrag: a, fertig, gesichert, .. } = sperren(&self.innen).offen.clone().unwrap_or_default();
        for ordner in a.dateien.iter().filter_map(|d| a.ziel(d).parent().map(Path::to_path_buf)) {
            std::fs::create_dir_all(ordner).map_err(Abbruch::platte)?;
        }
        // Hat inzwischen jemand eine fertige Datei geloescht, geht es bei ihr weiter
        let da = a.dateien.iter().take(fertig).take_while(|d| a.ziel(d).exists() || a.halbe_datei(d).exists()).count();
        let mut gesichert = if da == fertig { gesichert } else { 0 };
        for (i, d) in a.dateien.iter().enumerate().skip(da) {
            self.merken(|m| (m.fertig, m.gesichert) = (i, gesichert));
            self.datei_laden(d, &a.ziel(d), &a.halbe_datei(d), gesichert)?;
            gesichert = 0;
            sperren(&self.innen).geladen = 0;
            self.merken(|m| (m.fertig, m.gesichert) = (i + 1, 0));
        }
        // erst jetzt sind sie Modelldateien
        for d in &a.dateien {
            if !a.ziel(d).exists() {
                std::fs::rename(a.halbe_datei(d), a.ziel(d)).map_err(Abbruch::platte)?;
            }
        }
        Ok(())
    }

    /// Danach liegt die Datei vollstaendig und geprueft da: als `halb` oder, weil es sie schon gab, als `ziel`
    fn datei_laden(&self, d: &Paket, ziel: &Path, halb: &Path, gesichert: u64) -> Result<(), Abbruch> {
        let soll = d.sha256.as_deref().ok_or_else(|| Abbruch::Endgueltig(format!("{}: Es gibt keine Prüfsumme.", d.name)))?;
        if let Ok(vorhandene) = ziel.metadata() {
            if vorhandene.len() == d.groesse && Halb::oeffnen(self, ziel, d.groesse, false)?.summe().eq_ignore_ascii_case(soll) {
                return Ok(());
            }
            return Err(Abbruch::Endgueltig(format!("Im Ordner liegt schon eine andere Datei namens {}.", d.name)));
        }
        let mut datei = Halb::oeffnen(self, halb, gesichert.min(d.groesse), true)?;
        let mut versuch = 0;
        while datei.laenge < d.groesse {
            let vorher = datei.laenge;
            let Err(abbruch) = self.weiterladen(d, &mut datei) else { continue };
            datei.sichern(self)?;
            let Abbruch::Netz(grund) = abbruch else { return Err(abbruch) };
            // Kam seit dem letzten Mal etwas an, zaehlen die Versuche von vorn
            versuch = if datei.laenge > vorher { 1 } else { versuch + 1 };
            if versuch > VERSUCHE {
                return Err(Abbruch::Netz(grund));
            }
            self.pause(versuch, &grund)?;
        }
        datei.sichern(self)?;
        if datei.summe().eq_ignore_ascii_case(soll) {
            return Ok(());
        }
        drop(datei);
        let _ = std::fs::remove_file(halb);
        self.merken(|m| m.gesichert = 0);
        Err(Abbruch::Endgueltig("Die Prüfsumme stimmt nicht, die Datei wurde verworfen. Bitte noch einmal laden.".into()))
    }

    /// Eine Verbindung, bis zum Ende der Datei oder bis etwas dazwischenkommt
    fn weiterladen(&self, d: &Paket, datei: &mut Halb) -> Result<(), Abbruch> {
        // eine Woche insgesamt, aber nach einer Minute ohne Daten ist Schluss
        const STILLE: Duration = Duration::from_secs(60);
        let agent = netz::agent(Duration::from_secs(7 * 24 * 3600));
        let mut anfrage = agent.get(&d.url).header("Accept-Encoding", "identity");
        if datei.laenge > 0 {
            anfrage = anfrage.header("Range", format!("bytes={}-", datei.laenge));
        }
        let anfrage = anfrage.config().timeout_connect(Some(STILLE)).timeout_per_read(Some(STILLE)).build();
        let mut antwort = anfrage.call().map_err(|e| match e {
            ureq::Error::StatusCode(401 | 404 | 410) => Abbruch::Endgueltig("Die Datei ist nicht mehr öffentlich.".into()),
            ureq::Error::StatusCode(code) => Abbruch::Netz(format!("Hugging Face antwortet mit Fehler {code}.")),
            e => Abbruch::Netz(format!("Keine Verbindung: {e}")),
        })?;
        if datei.laenge > 0 && antwort.status().as_u16() != 206 {
            datei.leeren().map_err(Abbruch::platte)?; // der Server faengt von vorn an
        }
        let mut leser = antwort.body_mut().with_config().limit(u64::MAX).reader();
        let mut puffer = vec![0u8; 1 << 20];
        let (mut gesichert, mut zuletzt) = (datei.laenge, Instant::now());
        loop {
            let (n, fehler) = self.fuellen(&mut leser, &mut puffer);
            if datei.laenge + n as u64 > d.groesse {
                return Err(Abbruch::Endgueltig("Die Datei ist größer als angekündigt.".into()));
            }
            datei.schreiben(&puffer[..n]).map_err(Abbruch::platte)?;
            {
                let mut i = sperren(&self.innen);
                i.geladen = datei.laenge;
                i.tempo.messen(datei.laenge);
            }
            if datei.laenge - gesichert >= SICHERN_ALLE || zuletzt.elapsed() > Duration::from_secs(30) {
                datei.sichern(self)?;
                (gesichert, zuletzt) = (datei.laenge, Instant::now());
            }
            match fehler {
                _ if self.halt.load(Ordering::Relaxed) => return Err(Abbruch::Angehalten),
                Some(e) => return Err(Abbruch::Netz(format!("Verbindung unterbrochen: {e}."))),
                None if n == 0 && datei.laenge < d.groesse => return Err(Abbruch::Netz("Verbindung unterbrochen.".into())),
                None if n == 0 => return Ok(()),
                None => {}
            }
        }
    }

    /// Liest, bis der Puffer voll ist, nichts mehr kommt oder etwas dazwischenkommt; was bis dahin ankam, zaehlt
    fn fuellen(&self, leser: &mut impl Read, puffer: &mut [u8]) -> (usize, Option<std::io::Error>) {
        let mut n = 0;
        while n < puffer.len() && !self.halt.load(Ordering::Relaxed) {
            match leser.read(&mut puffer[n..]) {
                Ok(0) => break,
                Ok(m) => n += m,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return (n, Some(e)),
            }
        }
        (n, None)
    }

    /// Vor dem naechsten Versuch warten: 5 Sekunden, dann immer laenger, hoechstens eine Minute
    fn pause(&self, versuch: u32, grund: &str) -> Result<(), Abbruch> {
        let sekunden = if cfg!(test) { 0 } else { (5u64 << (versuch - 1).min(4)).min(60) };
        self.z.log(format!("Download: {grund} Neuer Versuch in {sekunden} s."), Art::Info);
        self.lage(Lage::Laeuft(Some(format!("{grund} Gleich geht es weiter …"))));
        let bis = Instant::now() + Duration::from_secs(sekunden);
        while Instant::now() < bis {
            if self.halt.load(Ordering::Relaxed) {
                return Err(Abbruch::Angehalten);
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        self.lage(Lage::Laeuft(None));
        Ok(())
    }
}

/// Ohne Netz ist nach etwa einer halben Stunde Schluss; „Weiterladen“ geht danach immer noch
const VERSUCHE: u32 = if cfg!(test) { 3 } else { 30 };
/// So viel geht hoechstens verloren, wenn der PC abstuerzt
const SICHERN_ALLE: u64 = 256 << 20;

/// Eine angefangene Datei und die Pruefsumme dessen, was schon darin steht
struct Halb {
    datei: File,
    sha: Sha256,
    laenge: u64,
}

impl Halb {
    /// Oeffnet die Datei und liest, was davon gilt (hoechstens `gueltig` Bytes); zum Weiterschreiben faellt der Rest weg
    fn oeffnen(d: &Download, pfad: &Path, gueltig: u64, schreiben: bool) -> Result<Halb, Abbruch> {
        let datei = File::options().read(true).write(schreiben).create(schreiben).truncate(false).open(pfad).map_err(Abbruch::platte)?;
        let laenge = datei.metadata().map_err(Abbruch::platte)?.len().min(gueltig);
        if schreiben {
            datei.set_len(laenge).map_err(Abbruch::platte)?;
        }
        let mut halb = Halb { datei, sha: Sha256::new(), laenge: 0 };
        if laenge > 0 {
            d.lage(Lage::Laeuft(Some("Was schon da ist, wird geprüft …".into())));
        }
        let mut puffer = vec![0u8; 1 << 20];
        while halb.laenge < laenge {
            if d.halt.load(Ordering::Relaxed) {
                return Err(Abbruch::Angehalten);
            }
            let n = halb.datei.read(&mut puffer).map_err(Abbruch::platte)?;
            if n == 0 {
                break;
            }
            halb.sha.update(&puffer[..n]);
            halb.laenge += n as u64;
            sperren(&d.innen).geladen = halb.laenge;
        }
        d.lage(Lage::Laeuft(None));
        Ok(halb)
    }

    fn schreiben(&mut self, stueck: &[u8]) -> std::io::Result<()> {
        self.datei.write_all(stueck)?;
        self.sha.update(stueck);
        self.laenge += stueck.len() as u64;
        Ok(())
    }

    fn leeren(&mut self) -> std::io::Result<()> {
        use std::io::Seek;
        self.datei.set_len(0)?;
        self.datei.rewind()?;
        (self.sha, self.laenge) = (Sha256::new(), 0);
        Ok(())
    }

    /// Wartet, bis alles auf der Platte steht, und merkt sich die Stelle
    fn sichern(&self, d: &Download) -> Result<(), Abbruch> {
        self.datei.sync_data().map_err(Abbruch::platte)?;
        d.merken(|m| m.gesichert = self.laenge);
        Ok(())
    }

    fn summe(&self) -> String {
        hex(&self.sha.clone().finalize())
    }
}

/// Haelt den PC wach, solange es diesen Wert gibt; der Bildschirm darf ausgehen
pub struct Wach;

impl Wach {
    pub fn halten() -> Wach {
        unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) };
        Wach
    }
}

impl Drop for Wach {
    fn drop(&mut self) {
        unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
    }
}

/// Zwei GB sollen auf der Platte frei bleiben
fn platz_pruefen(a: &Auftrag) -> Result<(), String> {
    let gebraucht = a.gesamt().div_ceil(1 << 30) + 2;
    match system::platz_gb(&a.ordner) {
        Some(frei) if frei < gebraucht => {
            Err(format!("Zu wenig Platz: Das Modell braucht {gebraucht} GB, in {} sind {frei} GB frei.", a.ordner.display()))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    /// Server, der die Datei nur stueckweise herausgibt: nach `je_verbindung` Bytes bricht er ab.
    /// Wie bei Hugging Face fuehrt ihre Adresse erst zu einer anderen; gezaehlt wird, wer dort ankommt.
    fn wackliger_server(inhalt: Vec<u8>, je_verbindung: usize, mit_bereich: bool) -> (String, Arc<AtomicUsize>) {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/m.gguf", server.local_addr().unwrap());
        let verbindungen = Arc::new(AtomicUsize::new(0));
        let zaehler = verbindungen.clone();
        std::thread::spawn(move || {
            for strom in server.incoming() {
                let mut strom = strom.unwrap();
                let mut anfrage = Vec::new();
                let mut b = [0u8; 1];
                while !anfrage.ends_with(b"\r\n\r\n") && strom.read(&mut b).is_ok_and(|n| n > 0) {
                    anfrage.push(b[0]);
                }
                let anfrage = String::from_utf8_lossy(&anfrage).to_lowercase();
                if anfrage.starts_with("get /m.gguf ") {
                    let _ = strom.write_all(b"HTTP/1.1 302 Found\r\nLocation: /cdn\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    continue;
                }
                zaehler.fetch_add(1, Ordering::Relaxed);
                let ab = anfrage.split_once("range: bytes=").and_then(|(_, r)| r.split('-').next()?.parse::<usize>().ok());
                let ab = ab.filter(|_| mit_bereich);
                let rest = &inhalt[ab.unwrap_or(0)..];
                let code = if ab.is_some() { "206 Partial Content" } else { "200 OK" };
                let _ = write!(strom, "HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", rest.len());
                let _ = strom.write_all(&rest[..rest.len().min(je_verbindung)]);
            }
        });
        (url, verbindungen)
    }

    struct Umgebung {
        ordner: PathBuf,
    }

    impl Umgebung {
        fn neu(name: &str) -> Umgebung {
            let ordner = std::env::temp_dir().join(format!("llama_control_download_{name}_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&ordner);
            Umgebung { ordner }
        }

        fn download(&self) -> Download {
            Download::neu(Geteilt::default(), self.ordner.join("download.json"))
        }

        fn auftrag(&self, dateien: Vec<Paket>) -> Auftrag {
            Auftrag { titel: "Test".into(), ordner: self.ordner.join("modell"), dateien, ..Default::default() }
        }

        fn dateien(&self) -> Vec<String> {
            let mut namen: Vec<String> = system::dateien_in(&self.ordner.join("modell")).map(|p| system::name_klein(&p)).collect();
            namen.sort();
            namen
        }
    }

    impl Drop for Umgebung {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.ordner);
        }
    }

    fn inhalt(laenge: usize) -> Vec<u8> {
        (0..laenge).map(|i| (i * 31 % 251) as u8).collect()
    }

    fn paket(name: &str, url: &str, inhalt: &[u8]) -> Paket {
        Paket { name: name.into(), url: url.into(), groesse: inhalt.len() as u64, sha256: Some(hex(&Sha256::digest(inhalt))) }
    }

    fn warten(d: &Download, bis: impl Fn(&Lage) -> bool) -> Lage {
        let beginn = Instant::now();
        loop {
            let lage = d.stand().map_or(Lage::Fertig, |s| s.lage);
            if bis(&lage) {
                return lage;
            }
            assert!(beginn.elapsed() < Duration::from_secs(20), "{lage:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn ende(d: &Download) -> Lage {
        warten(d, |l| !matches!(l, Lage::Laeuft(_)))
    }

    #[test]
    fn abgebrochene_verbindungen_setzen_fort() {
        let u = Umgebung::neu("abbruch");
        let modell = inhalt(2_500_000);
        let (url, verbindungen) = wackliger_server(modell.clone(), 1_000_000, true);
        let (klein, _) = wackliger_server(vec![1; 10], 10, true);
        let d = u.download();
        assert_eq!(d.stand(), None);
        d.starten(u.auftrag(vec![paket("m.gguf", &url, &modell), paket("b.gguf", &klein, &[1; 10])])).unwrap();
        assert!(d.starten(u.auftrag(vec![])).unwrap_err().contains("schon ein Download"));
        assert_eq!(ende(&d), Lage::Fertig);
        assert_eq!(verbindungen.load(Ordering::Relaxed), 3, "je eine Million Bytes");
        assert_eq!(d.stand().unwrap().text(), "100 % · 0,0 von 0,0 GB");
        assert_eq!(u.dateien(), ["b.gguf", "m.gguf"], "keine halben Dateien");
        assert_eq!(std::fs::read(u.ordner.join("modell").join("m.gguf")).unwrap(), modell);
        assert_eq!(d.abholen().unwrap().modell(), u.ordner.join("modell").join("m.gguf"));
        assert!(d.abholen().is_none() && d.stand().is_none() && !u.ordner.join("download.json").exists());
    }

    #[test]
    fn nach_einem_absturz_gilt_nur_das_gesicherte() {
        let u = Umgebung::neu("absturz");
        let modell = inhalt(900_000);
        let (url, verbindungen) = wackliger_server(modell.clone(), usize::MAX, true);
        let ordner = u.ordner.join("modell");
        std::fs::create_dir_all(&ordner).unwrap();
        // 500000 Bytes sind sicher, dahinter hat der Absturz Nullen hinterlassen
        std::fs::write(ordner.join("m.gguf.teil"), [&modell[..500_000], &[0; 300_000]].concat()).unwrap();
        let zettel = Merkzettel { auftrag: u.auftrag(vec![paket("m.gguf", &url, &modell)]), gesichert: 500_000, ..Default::default() };
        konfig::json_speichern(&u.ordner.join("download.json"), &zettel).unwrap();
        let d = u.download();
        assert_eq!(d.stand().unwrap().geladen, 500_000);
        assert_eq!(d.stand().unwrap().lage, Lage::Angehalten(None), "von selbst geht noch nichts los");
        d.wiederaufnehmen();
        assert_eq!(ende(&d), Lage::Fertig);
        assert_eq!((std::fs::read(ordner.join("m.gguf")).unwrap() == modell, verbindungen.load(Ordering::Relaxed)), (true, 1));
        assert_eq!(u.download().stand().unwrap().lage, Lage::Fertig, "auch nach einem Neustart");

        // Der PC ging vor dem Umbenennen aus, oder eine fertige Datei ist inzwischen weg
        for fertige_datei in [Some(&modell), None] {
            std::fs::remove_file(ordner.join("m.gguf")).unwrap();
            if let Some(inhalt) = fertige_datei {
                std::fs::write(ordner.join("m.gguf.teil"), inhalt).unwrap();
            }
            konfig::json_speichern(&u.ordner.join("download.json"), &Merkzettel { fertig: 1, ..zettel.clone() }).unwrap();
            let d = u.download();
            assert_eq!(d.stand().unwrap().lage, Lage::Angehalten(None));
            d.wiederaufnehmen();
            assert_eq!(ende(&d), Lage::Fertig);
            assert!(std::fs::read(ordner.join("m.gguf")).unwrap() == modell);
        }
        assert_eq!(verbindungen.load(Ordering::Relaxed), 2, "nur die fehlende noch einmal");

        // wurde von Hand angehalten, bleibt es dabei
        std::fs::remove_file(ordner.join("m.gguf")).unwrap();
        konfig::json_speichern(&u.ordner.join("download.json"), &Merkzettel { angehalten: true, ..zettel }).unwrap();
        let d = u.download();
        d.wiederaufnehmen();
        assert_eq!(d.stand().unwrap().lage, Lage::Angehalten(None));
    }

    #[test]
    fn server_ohne_bereiche_faengt_von_vorn_an() {
        let u = Umgebung::neu("von_vorn");
        let modell = inhalt(700_000);
        let (url, _) = wackliger_server(modell.clone(), usize::MAX, false);
        let ordner = u.ordner.join("modell");
        std::fs::create_dir_all(&ordner).unwrap();
        std::fs::write(ordner.join("m.gguf.teil"), &modell[..300_000]).unwrap();
        let zettel = Merkzettel { auftrag: u.auftrag(vec![paket("m.gguf", &url, &modell)]), gesichert: 300_000, ..Default::default() };
        konfig::json_speichern(&u.ordner.join("download.json"), &zettel).unwrap();
        let d = u.download();
        d.fortsetzen();
        assert_eq!(ende(&d), Lage::Fertig);
        assert_eq!(std::fs::read(ordner.join("m.gguf")).unwrap(), modell);
    }

    #[test]
    fn falscher_inhalt_und_fremde_dateien() {
        let u = Umgebung::neu("falsch");
        let modell = inhalt(1000);
        let (url, _) = wackliger_server(vec![9; 1000], usize::MAX, true);
        let d = u.download();
        d.starten(u.auftrag(vec![paket("m.gguf", &url, &modell)])).unwrap();
        assert!(matches!(ende(&d), Lage::Angehalten(Some(g)) if g.contains("Prüfsumme stimmt nicht")));
        assert_eq!(u.dateien(), Vec::<String>::new(), "falsche Datei darf nicht liegen bleiben");
        d.verwerfen();
        assert!(d.stand().is_none() && !u.ordner.join("modell").exists() && !u.ordner.join("download.json").exists());

        // eine andere Datei gleichen Namens bleibt unberuehrt, dieselbe wird genommen
        let ziel = u.ordner.join("modell").join("m.gguf");
        std::fs::create_dir_all(ziel.parent().unwrap()).unwrap();
        std::fs::write(&ziel, "etwas anderes").unwrap();
        d.starten(u.auftrag(vec![paket("m.gguf", &url, &modell)])).unwrap();
        assert!(matches!(ende(&d), Lage::Angehalten(Some(g)) if g.contains("schon eine andere Datei")));
        d.verwerfen();
        assert_eq!(std::fs::read(&ziel).unwrap(), b"etwas anderes");
        std::fs::write(&ziel, &modell).unwrap();
        d.starten(u.auftrag(vec![paket("m.gguf", "http://127.0.0.1:9/", &modell)])).unwrap();
        assert_eq!(ende(&d), Lage::Fertig);
    }

    /// Die Dateien einer Vorlage von ComfyUI verteilen sich auf Unterordner; was dort schon liegt, bleibt
    #[test]
    fn dateien_in_unterordnern() {
        let u = Umgebung::neu("unterordner");
        let modell = inhalt(5000);
        let (url, _) = wackliger_server(modell.clone(), usize::MAX, true);
        let vae = u.ordner.join("modell").join("vae");
        std::fs::create_dir_all(&vae).unwrap();
        std::fs::write(vae.join("fremd.safetensors"), "x").unwrap();
        let d = u.download();
        let auftrag = || u.auftrag(vec![paket(r"vae\a.safetensors", &url, &modell), paket(r"loras\b.safetensors", &url, &modell)]);
        d.starten(auftrag()).unwrap();
        assert_eq!(ende(&d), Lage::Fertig);
        d.abholen().unwrap();
        for datei in [r"vae\a.safetensors", r"loras\b.safetensors"] {
            assert_eq!(std::fs::read(u.ordner.join("modell").join(datei)).unwrap(), modell, "{datei}");
        }
        // beim Aufgeben verschwindet nur, was halb da ist
        std::fs::remove_file(vae.join("a.safetensors")).unwrap();
        let mut weg = auftrag();
        weg.dateien[0].url = "http://127.0.0.1:9/".into();
        d.starten(weg).unwrap();
        ende(&d);
        d.verwerfen();
        let rest: Vec<String> = system::dateien_in(&vae).map(|p| system::name_klein(&p)).collect();
        assert_eq!(rest, ["fremd.safetensors"]);
        assert!(u.ordner.join("modell").join(r"loras\b.safetensors").exists());
    }

    #[test]
    fn anhalten_und_kein_netz() {
        let u = Umgebung::neu("halt");
        let modell = inhalt(1000);
        let d = u.download();
        d.starten(u.auftrag(vec![paket("m.gguf", "http://127.0.0.1:9/", &modell)])).unwrap();
        assert!(matches!(ende(&d), Lage::Angehalten(Some(g)) if g.contains("Keine Verbindung")), "nach ein paar Versuchen ist Schluss");

        // ein Server, der annimmt und dann schweigt
        let stumm = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", stumm.local_addr().unwrap());
        std::thread::spawn(move || {
            let mut offen = Vec::new();
            for strom in stumm.incoming() {
                let mut strom = strom.unwrap();
                let _ = strom.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n0123456789");
                std::thread::sleep(Duration::from_millis(300));
                offen.push(strom);
                offen.clear();
            }
        });
        d.verwerfen();
        d.starten(u.auftrag(vec![paket("m.gguf", &url, &modell)])).unwrap();
        d.anhalten();
        assert_eq!(ende(&d), Lage::Angehalten(None));
        assert!(u.download().stand().is_some(), "steht fuer den naechsten Start in der Datei");
    }

    #[test]
    fn stand_in_worten() {
        const GB: u64 = 1 << 30;
        let s = Stand { titel: "x".into(), lage: Lage::Laeuft(None), geladen: 11 * GB, gesamt: 32 * GB, tempo: 48e6 };
        assert_eq!(s.text(), "34 % · 11,0 von 32,0 GB · 48 MB/s · noch 7 Min.");
        assert_eq!(Stand { lage: Lage::Angehalten(None), ..s }.text(), "34 % · 11,0 von 32,0 GB");
    }

    #[test]
    fn zu_wenig_platz() {
        let u = Umgebung::neu("platz");
        let riesig = Paket { groesse: 1 << 60, ..paket("m.gguf", "http://127.0.0.1:9/", b"") };
        assert!(u.download().starten(u.auftrag(vec![riesig])).unwrap_err().contains("Zu wenig Platz"));
    }
}
