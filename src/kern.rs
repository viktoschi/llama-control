//! Kern: eigener Thread, der den llama-server startet, stoppt, beobachtet und
//! den gemeinsamen Zustand fuer Oberflaeche, Infobereich und API pflegt.
//! Laeuft unabhaengig davon, ob das Fenster sichtbar ist.
//!
//! `Geteilt` ist der Zustand zum Lesen, `Steuerung` nimmt Befehle an, `Kern` selbst sieht nur dieser Thread.

use crate::analyse::Analyse;
use crate::fenster::Fenster;
use crate::grafikkarte::Grafikkarte;
use crate::konfig::{self, Modell, Profil};
use crate::plan::{self, Ampel, Messung, Vorhersage};
pub use crate::protokoll::Art;
use crate::protokoll::{self, Zeile};
use crate::speicher::{self, Speicher, gb};
use crate::vorgang::Ergebnis;
use crate::{felder, llamacpp, netz, platz, prozess, startbefehl, system, threads};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------- Zustand

#[derive(Debug, Clone, Default)]
pub struct Zustand {
    pub laeuft: bool,
    /// das Modell ist geladen und antwortet
    pub bereit: bool,
    /// nach einer Pause hat llama-server das Modell entladen; die naechste Anfrage laedt es wieder
    pub schlaeft: bool,
    pub pid: Option<u32>,
    pub port: u16,
    pub modell_id: Option<String>,
    pub modell_name: Option<String>,
    /// Modell und Profil, wenn der laufende llama-server von hier gestartet wurde
    pub eigen: Option<(String, Profil)>,
    /// so viele Befehle hat der Kern schon ausgefuehrt; daran merkt der Vergleich, dass jemand dazwischenkommt
    pub befehle: u64,
    /// beim Laden: Prozent und vergangene Sekunden
    pub fortschritt: u8,
    pub sekunden: u64,
    /// so lange dauert das Laden dieses Modells ueblicherweise; 0 = unbekannt
    pub laden_s: f64,
    pub speicher: Speicher,
    /// None ohne NVIDIA-Karte
    pub karte: Option<Grafikkarte>,
    /// davon belegt das Modell (MiB)
    pub modell_ram: f64,
    pub modell_gpu: f64,
    /// Token je Sekunde beim Lesen der Eingabe und beim Schreiben der Antwort
    pub tok_prompt: f64,
    pub tok_ausgabe: f64,
    /// Sekunden, bis das unbenutzte Modell entladen wird (None = wird es nicht)
    pub entladen_in: Option<u64>,
    pub protokoll: VecDeque<Zeile>,
    /// letzter Aufruf von llama-server
    pub befehl: String,
    pub api_meldung: Option<String>,
    pub api_port: u16,
    /// dunkles Design (der Infobereich zeigt dafuer einen Haken)
    pub dunkel: bool,
    /// zaehlt hoch bei jeder Aenderung, damit der Infobereich nur bei Bedarf neu zeichnet
    pub stand: u64,
}

impl Zustand {
    /// Zeile im Fenster; in die Datei schreibt `Geteilt::log`
    pub fn zeile(&mut self, zeile: Zeile) {
        self.protokoll.push_back(zeile);
        while self.protokoll.len() > protokoll::ZEILEN {
            self.protokoll.pop_front();
        }
        self.stand += 1;
    }

    pub fn kurztext(&self) -> String {
        let name = self.modell_name.as_deref().unwrap_or("Modell");
        match (self.laeuft, self.bereit) {
            (true, true) if self.schlaeft => format!("{name} schläft (Port {})", self.port),
            (true, true) => format!("{name} läuft (Port {})", self.port),
            (true, false) => format!("{name} lädt … {} %", self.fortschritt),
            _ => format!("Gestoppt – Port {} frei", self.port),
        }
    }
}

/// Der Zustand, den sich alle Threads teilen
#[derive(Clone, Default)]
pub struct Geteilt(Arc<Mutex<Zustand>>);

impl Geteilt {
    /// Kopie des jetzigen Stands
    pub fn lesen(&self) -> Zustand {
        threads::sperren(&self.0).clone()
    }

    pub fn aendern(&self, aendern: impl FnOnce(&mut Zustand)) {
        aendern(&mut threads::sperren(&self.0));
    }

    /// Zeile ins Protokoll, im Fenster und in der Datei
    pub fn log(&self, text: impl Into<String>, art: Art) {
        let zeile = Zeile::neu(&text.into(), art);
        protokoll::schreiben(&zeile);
        self.aendern(|z| z.zeile(zeile));
    }
}

// ---------------------------------------------------------------- Befehle

#[derive(Debug)]
pub enum Befehl {
    /// Profil = None: zuletzt benutztes Profil des Modells
    Start {
        modell: String,
        profil: Option<Profil>,
    },
    Stopp,
    Neustart,
    /// das laufende Modell beenden, dann dieses starten
    Wechsel {
        modell: String,
        profil: Option<Profil>,
    },
    /// wie Wechsel, aber nur zum Messen: gilt nicht als zuletzt benutzt und startet nur, wenn es passt
    Probe {
        modell: String,
        profil: Profil,
    },
    Ende,
}

struct Auftrag {
    befehl: Befehl,
    antwort: Option<Sender<Ergebnis>>,
}

/// Damit geben die anderen Threads dem Kern Befehle
#[derive(Clone)]
pub struct Steuerung(Sender<Auftrag>);

impl Steuerung {
    /// Befehl abgeben, ohne zu warten; ein Fehler steht im Protokoll
    pub fn senden(&self, befehl: Befehl) {
        let _ = self.0.send(Auftrag { befehl, antwort: None });
    }

    /// Befehl ausfuehren lassen und das Ergebnis abwarten. Der Zustand ist dann schon auf dem neuen Stand.
    pub fn ausfuehren(&self, befehl: Befehl, frist: Duration) -> Ergebnis {
        let (tx, rx) = channel();
        self.0.send(Auftrag { befehl, antwort: Some(tx) }).map_err(|_| "Steuerung beendet.")?;
        rx.recv_timeout(frist).unwrap_or_else(|_| Err("Zeitüberschreitung in der Steuerung.".into()))
    }

    /// Beendet den Kern-Thread und den eigenen llama-server; der Empfaenger meldet, wenn es geschehen ist
    pub fn beenden(&self) -> Receiver<Ergebnis> {
        let (tx, rx) = channel();
        let _ = self.0.send(Auftrag { befehl: Befehl::Ende, antwort: Some(tx) });
        rx
    }

    /// Nimmt Befehle nur entgegen; die Funktion gibt den naechsten heraus
    #[cfg(test)]
    pub fn aufzeichnen() -> (Steuerung, impl Fn() -> Option<Befehl>) {
        let (tx, rx) = channel::<Auftrag>();
        (Steuerung(tx), move || rx.try_recv().ok().map(|a| a.befehl))
    }

    /// Statt des Kerns beantwortet diese Funktion die Befehle
    #[cfg(test)]
    pub fn nachgebaut(ausfuehren: impl Fn(Befehl) -> Ergebnis + Send + 'static) -> Steuerung {
        let (tx, rx) = channel::<Auftrag>();
        std::thread::spawn(move || {
            for Auftrag { befehl, antwort } in rx {
                let ergebnis = ausfuehren(befehl);
                antwort.map(|a| a.send(ergebnis));
            }
        });
        Steuerung(tx)
    }

    /// Ohne Kern dahinter, fuer die Bilder der Oberflaeche
    #[cfg(debug_assertions)]
    pub fn ohne_kern() -> Steuerung {
        Steuerung(channel().0)
    }
}

// ---------------------------------------------------------------- Kern

/// Ein Start: Modell-id, Profil und wie dieses Profil dabei gespeichert war
#[derive(Clone)]
struct Lauf {
    modell: String,
    profil: Profil,
    gespeichert: Option<Profil>,
}

impl Lauf {
    fn neu(modell: &Modell, profil: Profil) -> Lauf {
        Lauf { modell: modell.id.clone(), gespeichert: konfig::profil_gespeichert(&modell.id, &profil.name), profil }
    }

    /// Profil fuer einen Neustart: Hat jemand das gespeicherte seit dem Start geaendert, gilt das. Sonst bleibt das laufende,
    /// darin koennen Werte aus dem Fenster stehen, die nicht gespeichert sind.
    fn profil_jetzt(&self, gespeichert: Option<Profil>) -> Profil {
        gespeichert.filter(|p| self.gespeichert.as_ref() != Some(p)).unwrap_or_else(|| self.profil.clone())
    }
}

struct Kern {
    z: Geteilt,
    rx: Receiver<Auftrag>,
    fenster: Fenster,
    /// selbst gestarteter llama-server; ein fremder wird nur am Port erkannt
    kind: Option<Child>,
    gestartet: Option<Instant>,
    /// womit er laeuft
    aktiv: Option<Lauf>,
    zuletzt: Option<Lauf>,
    vorhersage: Vorhersage,
    /// Bildteil auf der GPU, wie geplant (MiB)
    bild_mib: f64,
    /// was beim Start von der SSD kommt (MiB)
    laden_mib: f64,
    /// Speicherwerte dieses Starts sind schon gemerkt
    gemessen: bool,
    /// letzte Anfrage und der Tokenzaehler dabei
    benutzt: Instant,
    zaehler: f64,
    /// belegter Grafikspeicher, bevor das Modell lief
    gpu_basis: f64,
    /// Grafikspeicher des Modells beim Bereitwerden. Waechst die Belegung spaeter, sind das andere Programme.
    gpu_modell: Option<f64>,
    agent: ureq::Agent,
}

/// Startprotokoll von llama-server
pub fn log_pfad() -> PathBuf {
    konfig::log_pfad("start.log")
}

pub fn starten(fenster: Fenster) -> (Geteilt, Steuerung) {
    let (tx, rx) = channel();
    let z = Geteilt::default();
    z.aendern(|z| {
        z.port = 8080;
        z.protokoll = protokoll::fortsetzen();
    });
    let mut kern = Kern {
        z: z.clone(),
        rx,
        fenster,
        kind: None,
        gestartet: None,
        aktiv: None,
        zuletzt: None,
        vorhersage: Vorhersage::Aus,
        bild_mib: 0.0,
        laden_mib: 0.0,
        gemessen: true,
        benutzt: Instant::now(),
        zaehler: 0.0,
        gpu_basis: 0.0,
        gpu_modell: None,
        agent: netz::agent_lokal(Duration::from_millis(1200)),
    };
    std::thread::Builder::new().name("kern".into()).spawn(move || kern.lauf()).expect("Kern-Thread");
    (z, Steuerung(tx))
}

impl Kern {
    /// Befehle ausfuehren, sobald sie kommen; dazwischen regelmaessig nachsehen, was der Server macht
    fn lauf(&mut self) {
        let mut pause = Duration::ZERO;
        loop {
            match self.rx.recv_timeout(pause) {
                Ok(Auftrag { befehl: Befehl::Ende, antwort }) => {
                    // der selbst gestartete llama-server geht mit der Steuerung; wartende Aufrufer erfahren es
                    let ergebnis = self.ausfuehren(Befehl::Ende);
                    if let Some(a) = antwort {
                        let _ = a.send(ergebnis);
                    }
                    return;
                }
                Err(RecvTimeoutError::Disconnected) => {
                    let _ = self.ausfuehren(Befehl::Ende);
                    return;
                }
                Ok(Auftrag { befehl, antwort }) => {
                    let ergebnis = self.ausfuehren(befehl);
                    // erst nachsehen, dann antworten: wer wartet, findet schon den neuen Zustand vor
                    self.pruefen();
                    if let Some(a) = antwort {
                        let _ = a.send(ergebnis);
                    }
                }
                Err(RecvTimeoutError::Timeout) => self.pruefen(),
            }
            self.fenster.wecken();
            let z = self.z.lesen();
            pause = Duration::from_millis(if z.laeuft && !z.bereit { 700 } else { 2000 });
        }
    }

    fn log(&self, text: impl Into<String>, art: Art) {
        self.z.log(text, art);
    }

    fn port(&self) -> u16 {
        self.aktiv.as_ref().or(self.zuletzt.as_ref()).map_or(8080, |l| l.profil.port)
    }

    fn kind_laeuft(&mut self) -> bool {
        self.kind.as_mut().is_some_and(|k| matches!(k.try_wait(), Ok(None)))
    }

    // ------------------------------------------------------------ Befehle ausfuehren

    fn ausfuehren(&mut self, b: Befehl) -> Ergebnis {
        let ergebnis = match b {
            Befehl::Start { modell, profil } => self.start(&modell, profil, false),
            Befehl::Stopp => self.stopp(),
            Befehl::Neustart => self.neustart(),
            Befehl::Wechsel { modell, profil } => self.wechsel(&modell, profil, false),
            Befehl::Probe { modell, profil } => self.wechsel(&modell, Some(profil), true),
            Befehl::Ende => self.server_beenden(),
        };
        self.z.aendern(|z| z.befehle += 1);
        if let Err(e) = &ergebnis {
            self.log(e, Art::Fehler);
        }
        ergebnis
    }

    fn start(&mut self, modell_id: &str, profil: Option<Profil>, probe: bool) -> Ergebnis {
        let modell = konfig::modell_finden(modell_id)?;
        let profil = profil.unwrap_or_else(|| konfig::profil_zuletzt(&modell));
        if let Some(pid) = system::port_pid(profil.port) {
            let name = system::prozess_name(pid).unwrap_or_else(|| "?".into());
            return Err(format!("Port {} ist schon besetzt (PID {pid}, {name}).", profil.port));
        }
        self.nichts_im_weg(&modell, &profil)?;
        let ordner = konfig::llama_ordner();
        let server = llamacpp::server_finden().ok_or_else(|| format!("llama-server.exe nicht gefunden unter {}.", ordner.display()))?;
        // jedes Mal frisch lesen (unter 0,1 s), damit geaenderte Dateien sofort gelten
        let mut analyse = Analyse::lesen(&modell).map_err(|e| format!("Modell nicht lesbar: {e}"))?;
        if let (Vorhersage::Dflash, fest) = Vorhersage::gewuenscht(&analyse, &profil)
            && llamacpp::kennt_dflash2() == Some(false)
        {
            if fest {
                let name = Vorhersage::Dflash.name(&analyse);
                return Err(format!(
                    "Für {name} ist dein llama.cpp zu alt. Aktualisiere es oder wähle unter „Schneller decodieren“ etwas anderes."
                ));
            }
            // „Auto“ nimmt dann MTP
            analyse.dflash = None;
        }
        if profil.modus != "cpu" {
            platz::raeumen(&self.z);
        }
        let speicher = Speicher::jetzt();
        // erst jetzt ist weg, was ComfyUI und audio.cpp belegt haben; sonst fehlt es spaeter in der Messung des Modells
        self.gpu_basis = speicher.gpu_belegt;
        let messungen = plan::messungen_laden();
        let messung = messungen.get(modell_id);
        let plan = plan::planen(&modell, &analyse, &profil, messung, &speicher);
        if probe && plan.ampel() == Ampel::Rot {
            return Err("Passt nicht in den freien Speicher.".into());
        }
        let argumente = startbefehl::bauen(&modell, &analyse, &profil, &plan, &konfig::einstellungen_laden());
        let text = startbefehl::als_text(&server, &argumente);
        self.log(format!("Starte {} ({}, Profil {})", modell.anzeige(), plan.modus, profil.name), Art::Ok);
        self.log(startbefehl::ohne_schluessel(&text), Art::Info);
        if let Some(hinweis) = plan.zusage_hinweis() {
            self.log(hinweis, Art::Warn);
        }

        let log = log_pfad();
        let _ = std::fs::create_dir_all(log.parent().unwrap_or(Path::new(".")));
        let log = std::fs::File::create(&log).map_err(|e| format!("Startprotokoll nicht schreibbar: {e}"))?;
        let mut befehl = system::befehl(&server);
        befehl.args(&argumente).current_dir(ordner);
        let kind = prozess::ausgabe_nach(&mut befehl, log)?.spawn().map_err(|e| format!("Start fehlgeschlagen: {e}"))?;
        if let Err(e) = prozess::an_steuerung_binden(&kind) {
            self.log(e, Art::Warn);
        }
        self.log(format!("Prozess-PID {}", kind.id()), Art::Info);

        let meldung = format!("{} startet auf Port {}.", modell.anzeige(), profil.port);
        self.z.aendern(|z| {
            z.befehl = text;
            z.port = profil.port;
            z.laden_s = messung.map_or(0.0, |m| m.laden_s);
        });
        self.laden_mib = analyse.gewichte_mib() + analyse.dflash.as_ref().map_or(0.0, |z| z.mib);
        self.kind = Some(kind);
        self.gestartet = Some(Instant::now());
        self.gemessen = false;
        (self.vorhersage, self.bild_mib) = (plan.vorhersage, plan.bild_gpu_mib());
        self.aktiv = Some(Lauf::neu(&modell, profil.clone()));
        if !probe {
            konfig::einstellungen_aendern(|e| {
                e.profil_je_modell.insert(modell.id.clone(), profil.name);
                e.modell = Some(modell.id);
            });
            self.zuletzt = self.aktiv.clone();
        }
        Ok(meldung)
    }

    fn stopp(&mut self) -> Ergebnis {
        let port = self.port();
        let pid = system::port_pid(port);
        let kind_laeuft = self.kind_laeuft();
        if pid.is_none() && !kind_laeuft {
            self.aktiv = None;
            return Ok("Es läuft kein Server.".into());
        }
        if let Some(pid) = pid {
            let name = system::prozess_name(pid).unwrap_or_default();
            if !name.to_lowercase().contains("llama") {
                return Err(format!("Auf Port {port} sitzt {name} (PID {pid}) – nicht beendet."));
            }
            self.log(format!("Beende {name} (PID {pid}) auf Port {port}"), Art::Warn);
            system::beenden(pid, false);
        }
        if let Some(mut k) = self.kind.take().filter(|_| kind_laeuft) {
            system::beenden(k.id(), true);
            let _ = k.kill();
            let _ = k.wait();
        }
        self.aktiv = None;
        self.gestartet = None;
        Ok("Server beendet.".into())
    }

    /// Beendet beim Programmende den selbst gestarteten llama-server; fremde Prozesse auf dem Port bleiben unberuehrt
    fn server_beenden(&mut self) -> Ergebnis {
        let laeuft = self.kind_laeuft();
        let Some(mut k) = self.kind.take().filter(|_| laeuft) else {
            self.aktiv = None;
            self.gestartet = None;
            return Ok("Es läuft kein Server.".into());
        };
        system::beenden(k.id(), true);
        let _ = k.kill();
        let _ = k.wait();
        self.aktiv = None;
        self.gestartet = None;
        self.z.aendern(|z| {
            z.laeuft = false;
            z.bereit = false;
            z.pid = None;
            z.entladen_in = None;
            z.stand += 1;
        });
        Ok("Server beendet.".into())
    }

    fn neustart(&mut self) -> Ergebnis {
        let lauf = self.aktiv.clone().or_else(|| self.zuletzt.clone()).ok_or("Kein Modell zum Neustarten bekannt.")?;
        let profil = lauf.profil_jetzt(konfig::profil_gespeichert(&lauf.modell, &lauf.profil.name));
        self.wechsel(&lauf.modell, Some(profil), false)
    }

    /// Solange ComfyUI oder audio.cpp rechnet, laege ein Modell zum Teil im Arbeitsspeicher oder passte gar nicht
    fn nichts_im_weg(&self, modell: &Modell, profil: &Profil) -> Result<(), String> {
        let Some(wer) = platz::im_weg(modell, profil, &self.z.lesen()) else { return Ok(()) };
        Err(format!("{wer} rechnet gerade und belegt die Grafikkarte. Starte {}, sobald es fertig ist.", modell.anzeige()))
    }

    fn wechsel(&mut self, modell: &str, profil: Option<Profil>, probe: bool) -> Ergebnis {
        // vorher fragen: Sonst waere das laufende Modell beendet und das neue liefe nicht
        let neu = konfig::modell_finden(modell)?;
        self.nichts_im_weg(&neu, &profil.clone().unwrap_or_else(|| konfig::profil_zuletzt(&neu)))?;
        let port = self.port();
        self.stopp()?;
        for _ in 0..24 {
            if system::port_pid(port).is_none() {
                return self.start(modell, profil, probe);
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        Err("Port wurde nicht rechtzeitig frei.".into())
    }

    // ------------------------------------------------------------ Beobachten

    /// Server, Speicher und Tempo feststellen und in den gemeinsamen Zustand schreiben
    fn pruefen(&mut self) {
        self.ende_bemerken();
        let port = self.port();
        let pid = system::port_pid(port);
        let laeuft = pid.is_some() || self.kind_laeuft();
        let (modell_datei, bereit, schlaeft) = if pid.is_some() { self.server_fragen(port) } else { Default::default() };
        let (modell_id, modell_name) = self.modell_erkennen(modell_datei, laeuft);
        let speicher = Speicher::jetzt();
        let karte = Grafikkarte::jetzt();
        let modell_gpu = self.gpu_anteil(laeuft, speicher.gpu_belegt);
        let (tok_prompt, tok_ausgabe) = self.tempo(port, bereit);
        if bereit && !self.gemessen {
            self.gemessen = true;
            self.benutzt = Instant::now();
            self.gpu_modell = Some(modell_gpu + 300.0); // kleine Puffer kommen bei den ersten Anfragen dazu
            self.messung_merken(modell_gpu);
        }
        let entladen_in = match self.ruhe_noch(bereit) {
            Some(0) if self.entladen(&modell_name) => return,
            rest => rest.filter(|s| *s > 0),
        };

        let fortschritt = if laeuft && !bereit { self.ladefortschritt() } else { 0 };
        let sekunden = self.gestartet.map_or(0, |g| g.elapsed().as_secs());
        let modell_ram = pid.map_or(0.0, speicher::ram_von_prozess);
        let pid = pid.or_else(|| self.kind.as_ref().map(Child::id));
        let selbst = self.kind_laeuft();
        let eigen = self.aktiv.as_ref().filter(|_| selbst).map(|l| (l.modell.clone(), l.profil.clone()));
        self.z.aendern(|z| {
            if (z.laeuft, z.bereit, z.schlaeft, &z.modell_id, z.fortschritt) != (laeuft, bereit, schlaeft, &modell_id, fortschritt) {
                z.stand += 1;
            }
            z.laeuft = laeuft;
            z.bereit = bereit;
            z.schlaeft = schlaeft;
            z.pid = pid;
            z.port = port;
            z.modell_id = modell_id;
            z.modell_name = modell_name;
            z.eigen = eigen;
            z.fortschritt = fortschritt;
            z.sekunden = sekunden;
            z.speicher = speicher;
            z.karte = karte;
            z.modell_ram = modell_ram;
            z.modell_gpu = modell_gpu;
            z.tok_prompt = tok_prompt;
            z.tok_ausgabe = tok_ausgabe;
            z.entladen_in = entladen_in;
        });
        if !laeuft {
            self.gestartet = None;
        }
    }

    /// Hat sich der eigene Server selbst beendet? Bei einem Fehler stehen seine letzten Zeilen im Protokoll.
    fn ende_bemerken(&mut self) {
        let Some(ende) = self.kind.as_mut().and_then(|k| k.try_wait().ok().flatten()) else { return };
        self.kind = None;
        if self.aktiv.take().is_none() {
            return;
        }
        let code = ende.code().unwrap_or(-1);
        self.log(format!("llama-server beendet (Code {code})."), if code == 0 { Art::Info } else { Art::Fehler });
        if code != 0 {
            for zeile in prozess::letzte_zeilen(&log_pfad(), 6, |_| true) {
                self.log(format!("  {zeile}"), Art::Fehler);
            }
        }
    }

    /// HTTP-Code und Text einer Seite von llama-server
    fn seite(&self, port: u16, pfad: &str) -> Option<(u16, String)> {
        let mut r = self.agent.get(&format!("http://127.0.0.1:{port}{pfad}")).call().ok()?;
        Some((r.status().as_u16(), r.body_mut().read_to_string().ok()?))
    }

    /// Welche Modelldatei hat der Server, antwortet er schon, und schlaeft das Modell?
    fn server_fragen(&self, port: u16) -> (Option<String>, bool, bool) {
        let eigenschaften = self.seite(port, "/props").and_then(|(_, t)| serde_json::from_str::<serde_json::Value>(&t).ok());
        let schlaeft = eigenschaften.as_ref().is_some_and(|e| felder::ja(e, "is_sleeping"));
        let datei = eigenschaften.and_then(|e| Some(e.get("model_path")?.as_str()?.to_string()));
        let bereit = self.seite(port, "/health").is_some_and(|(code, t)| code == 200 && t.contains("ok"));
        (datei, bereit, schlaeft)
    }

    /// (id, Anzeigename) des laufenden Modells: nach der Datei, die der Server nennt, sonst das zuletzt gestartete
    fn modell_erkennen(&self, datei: Option<String>, laeuft: bool) -> (Option<String>, Option<String>) {
        let modelle = konfig::modelle_laden().modelle;
        let finden = |passt: &dyn Fn(&Modell) -> bool| modelle.iter().find(|m| passt(m));
        let nach_datei = datei.as_ref().and_then(|d| finden(&|m| gleicher_pfad(&m.datei, d)));
        let gestartet = self.aktiv.as_ref().filter(|_| laeuft);
        let modell = nach_datei.or_else(|| gestartet.and_then(|l| finden(&|m| m.id == l.modell)));
        let dateiname = || Some(Path::new(datei.as_ref()?).file_name()?.to_string_lossy().into_owned());
        (modell.map(|m| m.id.clone()), modell.map(|m| m.anzeige().to_string()).or_else(dateiname))
    }

    /// Wie viel Grafikspeicher das Modell belegt: alles, was seit dem Start dazugekommen ist
    fn gpu_anteil(&mut self, laeuft: bool, belegt: f64) -> f64 {
        if !laeuft {
            self.gpu_modell = None;
            self.gpu_basis = belegt;
            return 0.0;
        }
        (belegt - self.gpu_basis).max(0.0).min(self.gpu_modell.unwrap_or(f64::MAX))
    }

    /// Token je Sekunde (Eingabe, Ausgabe) aus den Zaehlern von llama-server; merkt sich dabei die letzte Benutzung
    fn tempo(&mut self, port: u16, bereit: bool) -> (f64, f64) {
        let seite = if bereit { self.seite(port, "/metrics") } else { None };
        let Some((200, text)) = seite else {
            self.benutzt = Instant::now(); // ohne Zahlen nie als unbenutzt ansehen
            return (0.0, 0.0);
        };
        let wert = |name: &str| -> f64 {
            let zeile = text.lines().find_map(|z| z.strip_prefix("llamacpp:")?.strip_prefix(name)?.strip_prefix(' '));
            zeile.and_then(|w| w.trim().parse().ok()).unwrap_or(0.0)
        };
        let eingabe = wert("prompt_tokens_total");
        let ausgabe = wert("tokens_predicted_total");
        // auch Anfragen direkt an den llama-server zaehlen als Benutzung
        if wert("requests_processing") > 0.0 || eingabe + ausgabe != self.zaehler {
            self.zaehler = eingabe + ausgabe;
            self.benutzt = Instant::now();
        }
        let je_sekunde = |token: f64, sekunden: f64, ersatz: &str| if sekunden > 0.0 { token / sekunden } else { wert(ersatz) };
        (
            je_sekunde(eingabe, wert("prompt_seconds_total"), "prompt_tokens_seconds"),
            je_sekunde(ausgabe, wert("tokens_predicted_seconds_total"), "predicted_tokens_seconds"),
        )
    }

    /// Nach dem ersten „bereit“ die Puffergroessen aus dem Startprotokoll fuer den naechsten Speicherplan merken
    fn messung_merken(&self, modell_gpu: f64) {
        let Some(Lauf { modell: id, profil, .. }) = &self.aktiv else { return };
        let ueblich = self.z.lesen().laden_s;
        let ladezeit = Ladezeit { sekunden: self.gestartet.map_or(0.0, |g| g.elapsed().as_secs_f64()), ueblich, mib: self.laden_mib };
        let protokoll = std::fs::read_to_string(log_pfad()).unwrap_or_default();
        if let Some(p) = plan::protokoll_auswerten(&protokoll) {
            let messung = Messung::neu(profil, p, modell_gpu, self.vorhersage, self.bild_mib);
            let (gewichte, kv, puffer, gesamt) = (gb(p.modell), gb(p.kv + p.rs), gb(p.rechen), gb(messung.gpu_gesamt_mib));
            plan::messung_speichern(id, Messung { laden_s: ladezeit.neue_ueblich(), ..messung });
            self.log(format!("Gemessen: Gewichte {gewichte} GB, KV {kv} GB, Puffer {puffer} GB, GPU gesamt ≈ {gesamt} GB"), Art::Info);
        }
        let (text, art) = ladezeit.meldung();
        self.log(text, art);
    }

    /// Geschaetzter Ladefortschritt in Prozent: aus den Meldungen im Startprotokoll und der Zeit
    fn ladefortschritt(&self) -> u8 {
        const STUFEN: [(&str, u8); 9] = [
            ("loading model", 8),
            ("lazy read enabled", 15),
            ("load_tensors", 30),
            ("llama_kv_cache", 70),
            ("compute buffer", 75),
            ("draft context", 80),
            ("mtmd_context", 85),
            ("model loaded", 92),
            ("listening", 95),
        ];
        let text = std::fs::read_to_string(log_pfad()).unwrap_or_default();
        let stufe = STUFEN.iter().filter(|(marke, _)| text.contains(marke)).map(|s| s.1).max().unwrap_or(3);
        let sekunden = self.gestartet.map_or(0.0, |g| g.elapsed().as_secs_f64());
        let ueblich = self.z.lesen().laden_s;
        if ueblich > 0.0 {
            // es dauert etwa so lange wie sonst; nur das Ende sagt das Protokoll genauer
            return ((sekunden / ueblich * 100.0).min(91.0) as u8).max(if stufe > 91 { stufe } else { 3 });
        }
        // bis 85 % laeuft die Anzeige mit der Zeit weiter
        stufe.max((5.0 + sekunden).min(85.0) as u8)
    }

    // ------------------------------------------------------------ Entladen bei Ruhe

    /// Sekunden, bis das Modell als unbenutzt gilt; None, wenn es nie entladen wird
    fn ruhe_noch(&self, bereit: bool) -> Option<u64> {
        // nur Modelle, die diese Steuerung selbst gestartet hat
        if !bereit || self.aktiv.is_none() {
            return None;
        }
        let grenze = konfig::einstellungen_laden().entladen_nach_min as u64 * 60;
        (grenze > 0).then(|| grenze.saturating_sub(self.benutzt.elapsed().as_secs()))
    }

    /// Unbenutztes Modell entladen; false, wenn gerade doch eine Anfrage kommt
    fn entladen(&mut self, name: &Option<String>) -> bool {
        // haelt die Weiche an, damit keine Anfrage zwischen Pruefung und Ende rutscht
        let Some(_ruhe) = platz::ruhe() else { return false };
        let minuten = konfig::einstellungen_laden().entladen_nach_min;
        self.log(format!("{} wird nach {minuten} Minuten ohne Anfrage entladen", name.as_deref().unwrap_or("Das Modell")), Art::Info);
        if let Err(e) = self.stopp() {
            self.log(e, Art::Fehler);
            self.benutzt = Instant::now(); // nicht alle zwei Sekunden erneut versuchen
            return false;
        }
        self.z.aendern(|z| {
            z.laeuft = false;
            z.bereit = false;
            z.modell_id = None;
            z.modell_name = None;
            z.entladen_in = None;
            z.stand += 1;
        });
        true
    }
}

/// Wie lange das Laden gedauert hat, verglichen mit sonst
struct Ladezeit {
    sekunden: f64,
    /// 0 = unbekannt
    ueblich: f64,
    /// so viel kam dabei von der SSD
    mib: f64,
}

impl Ladezeit {
    /// Der neue Wert fuer das naechste Mal; ein einzelner Ausreisser zaehlt nur halb
    fn neue_ueblich(&self) -> f64 {
        if self.ueblich > 0.0 { (self.ueblich + self.sekunden) / 2.0 } else { self.sekunden }
    }

    fn meldung(&self) -> (String, Art) {
        let je_sekunde = gb(self.mib / self.sekunden.max(0.1));
        let text = format!("Bereit nach {:.0} s ({je_sekunde} GB je Sekunde)", self.sekunden);
        if self.ueblich > 0.0 && self.sekunden > 20.0 && self.sekunden > 2.0 * self.ueblich {
            return (
                format!("{text}, sonst dauert es etwa {:.0} s. Das Laufwerk ist gerade langsam oder beschäftigt.", self.ueblich),
                Art::Warn,
            );
        }
        (text, Art::Ok)
    }
}

fn gleicher_pfad(a: &str, b: &str) -> bool {
    let n = |s: &str| s.replace('/', "\\").to_lowercase();
    n(a) == n(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protokoll_bleibt_begrenzt() {
        let z = Geteilt::default();
        (0..450).for_each(|i| z.log(format!("Zeile {i}"), Art::Info));
        let z = z.lesen();
        assert_eq!((z.protokoll.len(), z.stand), (400, 450));
        assert!(z.protokoll.back().unwrap().ganz().ends_with("Zeile 449"));
    }

    #[test]
    fn neustart_nimmt_das_geaenderte_profil() {
        let profil = |kontext| Profil { kontext, ..Default::default() };
        let lauf =
            |laeuft, gespeichert: Option<u32>| Lauf { modell: "m".into(), profil: profil(laeuft), gespeichert: gespeichert.map(profil) };
        // nichts geaendert: das laufende, auch wenn darin ungespeicherte Werte stehen
        assert_eq!(lauf(32, Some(32)).profil_jetzt(Some(profil(32))).kontext, 32);
        assert_eq!(lauf(64, Some(32)).profil_jetzt(Some(profil(32))).kontext, 64);
        // seit dem Start gespeichert, auch zum ersten Mal: das neue
        assert_eq!(lauf(64, Some(32)).profil_jetzt(Some(profil(16))).kontext, 16);
        assert_eq!(lauf(64, None).profil_jetzt(Some(profil(16))).kontext, 16);
        // geloescht oder nie gespeichert: weiter mit dem laufenden
        assert_eq!(lauf(64, Some(32)).profil_jetzt(None).kontext, 64);
        assert_eq!(lauf(64, None).profil_jetzt(None).kontext, 64);
    }

    #[test]
    fn ladezeit_im_vergleich() {
        let zeit = |sekunden, ueblich| Ladezeit { sekunden, ueblich, mib: 19_456.0 };
        assert_eq!(zeit(16.0, 0.0).meldung(), ("Bereit nach 16 s (1,2 GB je Sekunde)".into(), Art::Ok));
        assert_eq!((zeit(16.0, 0.0).neue_ueblich(), zeit(30.0, 14.0).neue_ueblich()), (16.0, 22.0));
        assert_eq!(zeit(27.0, 14.0).meldung().1, Art::Ok, "etwas laenger ist noch kein Problem");
        let (text, art) = zeit(120.0, 14.0).meldung();
        assert!(art == Art::Warn && text.contains("sonst dauert es etwa 14 s"), "{text}");
        assert_eq!(zeit(6.0, 2.0).meldung().1, Art::Ok, "bei kleinen Modellen lohnt keine Warnung");
    }

    #[test]
    fn ende_beendet_den_eigenen_server() {
        let (fenster, _wuensche) = Fenster::neu();
        let (tx, rx) = channel();
        let log = std::env::temp_dir().join(format!("llama_control_kern_ende_{}.log", std::process::id()));
        let kind = langlaufenden_prozess(&log);
        let pid = kind.id();
        let mut kern = Kern {
            z: Geteilt::default(),
            rx,
            fenster,
            kind: Some(kind),
            gestartet: Some(Instant::now()),
            aktiv: None,
            zuletzt: None,
            vorhersage: Vorhersage::Aus,
            bild_mib: 0.0,
            laden_mib: 0.0,
            gemessen: true,
            benutzt: Instant::now(),
            zaehler: 0.0,
            gpu_basis: 0.0,
            gpu_modell: None,
            agent: netz::agent_lokal(Duration::from_millis(200)),
        };
        let lauf = std::thread::spawn(move || kern.lauf());
        let steuerung = Steuerung(tx);
        assert_eq!(steuerung.ausfuehren(Befehl::Ende, Duration::from_secs(15)), Ok("Server beendet.".into()));
        lauf.join().unwrap();
        assert!(system::programm_pfad(pid).is_none(), "Prozess {pid} laeuft noch");
        let _ = std::fs::remove_file(log);
    }

    #[test]
    fn disconnect_beendet_den_eigenen_server() {
        let (fenster, _wuensche) = Fenster::neu();
        let (tx, rx) = channel::<Auftrag>();
        let log = std::env::temp_dir().join(format!("llama_control_kern_weg_{}.log", std::process::id()));
        let kind = langlaufenden_prozess(&log);
        let pid = kind.id();
        let mut kern = Kern {
            z: Geteilt::default(),
            rx,
            fenster,
            kind: Some(kind),
            gestartet: Some(Instant::now()),
            aktiv: None,
            zuletzt: None,
            vorhersage: Vorhersage::Aus,
            bild_mib: 0.0,
            laden_mib: 0.0,
            gemessen: true,
            benutzt: Instant::now(),
            zaehler: 0.0,
            gpu_basis: 0.0,
            gpu_modell: None,
            agent: netz::agent_lokal(Duration::from_millis(200)),
        };
        let lauf = std::thread::spawn(move || kern.lauf());
        drop(tx);
        lauf.join().unwrap();
        assert!(system::programm_pfad(pid).is_none(), "Prozess {pid} laeuft noch");
        let _ = std::fs::remove_file(log);
    }

    /// Ein Prozess, der von selbst nicht so schnell endet (fuer die Tests oben)
    fn langlaufenden_prozess(log: &Path) -> Child {
        let mut befehl = system::befehl("ping.exe");
        befehl.args(["-n", "30", "127.0.0.1"]);
        let datei = std::fs::File::create(log).unwrap();
        prozess::ausgabe_nach(&mut befehl, datei).unwrap().spawn().unwrap()
    }

    #[test]
    fn steuerung_ohne_kern_meldet_das() {
        let s = Steuerung::ohne_kern();
        s.senden(Befehl::Stopp);
        assert_eq!(s.ausfuehren(Befehl::Stopp, Duration::from_secs(1)), Err("Steuerung beendet.".into()));
    }
}
