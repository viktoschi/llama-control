//! Profile eines Modells vergleichen: eines nach dem anderen laden, denselben Text zusammenfassen lassen und festhalten,
//! wie schnell es war und wie viel Speicher es brauchte. Auf Wunsch loest jedes auch Aufgaben mit Werkzeugen. Danach
//! laeuft wieder, was vorher lief.
//!
//! Solange steht die Weiche still: Anfragen anderer Programme warten. Gibt jemand dem Kern selbst einen Befehl, hat der
//! Vorrang, und der Vergleich hoert auf.

use crate::kern::{Art, Befehl, Geteilt, Steuerung};
use crate::konfig::{self, Modell, Profil};
use crate::speicher::gb;
use crate::threads::{Abfrage, sperren};
use crate::vorgang::{Ergebnis, Vorgang};
use crate::{aufgaben, netz, platz, zeit};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Was bei einem Profil herauskam
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Messwerte {
    /// so war es eingestellt
    pub profil: Profil,
    /// Token je Sekunde
    pub lesen: f64,
    pub schreiben: f64,
    /// MiB
    pub gpu: f64,
    pub ram: f64,
    /// None, solange es keine geloest hat
    pub aufgaben: Option<aufgaben::Stand>,
    pub datum: String,
    /// warum es keine Werte gibt
    pub fehler: Option<String>,
}

impl Messwerte {
    /// Ist das Profil noch so eingestellt wie damals?
    pub fn gilt_fuer(&self, profil: &Profil) -> bool {
        self.fehler.is_none() && self.profil == *profil
    }
}

/// Modell-id → Name des Profils → Messwerte
type Alle = BTreeMap<String, BTreeMap<String, Messwerte>>;

/// Der eine Vergleich, den sich Fenster und Arbeit teilen
#[derive(Clone)]
pub struct Vergleich {
    pub vorgang: Vorgang,
    /// id des Modells, um das es gerade oder zuletzt ging
    modell: Arc<Mutex<String>>,
    ergebnisse: Arc<Mutex<Alle>>,
    halt: Arc<AtomicBool>,
    z: Geteilt,
    kern: Steuerung,
    /// vergleiche.json
    datei: PathBuf,
}

/// Warum ein Profil keine Werte bekam
#[derive(Debug)]
enum Ende {
    /// es liegt am Profil; das naechste kann trotzdem gehen
    Profil(String),
    Abgebrochen,
    /// jemand anderes hat ein Modell gestartet oder gestoppt
    Fremd,
}

/// Der Text, den jedes Profil liest: die eigene Anleitung. Mit echten Saetzen raten MTP und DFlash so oft richtig wie
/// im Alltag.
const TEXT: &str = include_str!("../README.de.md");
/// So viele Zeichen davon, ungefaehr 2000 Token
const LESEN: usize = 6000;
/// So viele Token soll jedes Profil schreiben
const SCHREIBEN: usize = 256;
/// So lange darf eine Aufgabe dauern
const JE_AUFGABE: Duration = Duration::from_secs(4 * 60);

impl Vergleich {
    pub fn neu(z: Geteilt, kern: Steuerung, datei: PathBuf) -> Vergleich {
        let ergebnisse = Arc::new(Mutex::new(konfig::json_laden(&datei).unwrap_or_default()));
        Vergleich { vorgang: Vorgang::default(), modell: Default::default(), ergebnisse, halt: Default::default(), z, kern, datei }
    }

    pub fn modell(&self) -> String {
        sperren(&self.modell).clone()
    }

    /// Die letzten Messwerte dieses Modells, nach dem Namen des Profils
    pub fn ergebnisse(&self, modell: &str) -> BTreeMap<String, Messwerte> {
        sperren(&self.ergebnisse).get(modell).cloned().unwrap_or_default()
    }

    /// Misst diese Profile der Reihe nach
    pub fn starten(&self, modell: &Modell, profile: Vec<Profil>, mit_aufgaben: bool) {
        if !self.vorgang.frei() {
            return;
        }
        self.halt.store(false, Ordering::Relaxed);
        sperren(&self.modell).clone_from(&modell.id);
        let (v, modell) = (self.clone(), modell.clone());
        self.vorgang.starten("Wartet, bis laufende Antworten fertig sind …", move |_| v.messen(&modell, profile, mit_aufgaben));
    }

    pub fn abbrechen(&self) {
        self.halt.store(true, Ordering::Relaxed);
    }

    pub fn bricht_ab(&self) -> bool {
        self.halt.load(Ordering::Relaxed) && !self.vorgang.frei()
    }

    // ------------------------------------------------------------ Arbeit

    fn messen(&self, modell: &Modell, profile: Vec<Profil>, mit_aufgaben: bool) -> Ergebnis {
        let Some(_ruhe) = platz::anhalten(|| self.halt.load(Ordering::Relaxed)) else { return Ok(String::new()) };
        // erst jetzt nachsehen: Bis eben kann die Weiche noch gewechselt haben
        let vorher = self.z.lesen();
        if vorher.laeuft && vorher.eigen.is_none() {
            return Err("Auf dem Port läuft ein llama-server, den Llama Control nicht gestartet hat. Beende ihn zuerst.".into());
        }
        let anzahl = profile.len();
        for (i, profil) in profile.into_iter().enumerate() {
            let name = format!("Profil {} von {anzahl}: „{}“", i + 1, profil.name);
            // was dieses Profil schon geloest hat, zaehlt mit, solange es dasselbe ist
            let bisher = self.ergebnisse(&modell.id).remove(&profil.name).filter(|m| m.gilt_fuer(&profil));
            let bisher = bisher.and_then(|m| m.aufgaben);
            let ergebnis = self.profil_messen(modell, &profil, &name, bisher, mit_aufgaben);
            let messwerte = match ergebnis {
                Ok(m) => m,
                Err(Ende::Profil(grund)) => Messwerte { profil, fehler: Some(grund), ..Messwerte::default() },
                Err(Ende::Fremd) => return Err("Abgebrochen, weil ein anderer Befehl dazwischenkam.".into()),
                Err(Ende::Abgebrochen) => break,
            };
            self.eintragen(modell, Messwerte { datum: zeit::datum_uhrzeit(), ..messwerte });
        }
        match vorher.eigen {
            Some((modell, profil)) => {
                self.vorgang.schritt("Was vorher lief, wird wieder geladen …");
                self.kern.ausfuehren(Befehl::Wechsel { modell, profil: Some(profil) }, FRIST)?;
            }
            None => _ = self.kern.ausfuehren(Befehl::Stopp, FRIST)?,
        }
        Ok(String::new())
    }

    fn profil_messen(
        &self,
        modell: &Modell,
        profil: &Profil,
        name: &str,
        bisher: Option<aufgaben::Stand>,
        mit_aufgaben: bool,
    ) -> Result<Messwerte, Ende> {
        self.vorgang.schritt(format!("{name} wird geladen …"));
        self.z.log(format!("Vergleich, {name}"), Art::Info);
        let probe = Befehl::Probe { modell: modell.id.clone(), profil: profil.clone() };
        self.kern.ausfuehren(probe, FRIST).map_err(Ende::Profil)?;
        let befehle = self.z.lesen().befehle;
        self.bereit_abwarten(befehle)?;
        if self.z.lesen().eigen != Some((modell.id.clone(), profil.clone())) {
            return Err(Ende::Fremd); // jemand war schneller
        }

        self.vorgang.schritt(format!("{name} wird gemessen …"));
        // Zum Aufwaermen, und damit langsame Profile nicht minutenlang rechnen: Sie bekommen danach weniger zu tun
        let kurz = self.aufgabe(profil, 600, 16, befehle)?;
        let in_zehn_sekunden = |token_je_s: f64| (token_je_s * 10.0) as usize;
        // ein Token sind etwa drei Zeichen; mehr als der halbe Kontext waere fuer kleine Profile zu viel
        let zeichen = (3 * in_zehn_sekunden(kurz.lesen)).clamp(600, LESEN).min(profil.kontext as usize / 2 * 3);
        let ganz = self.aufgabe(profil, zeichen, in_zehn_sekunden(kurz.schreiben).clamp(16, SCHREIBEN), befehle)?;
        // Der Kern sieht alle zwei Sekunden nach, wie viel Speicher belegt ist
        self.warten(Duration::from_millis(2500), befehle)?;
        let z = self.z.lesen();
        let aufgaben = if mit_aufgaben { Some(self.aufgaben_loesen(profil, name, bisher.unwrap_or_default(), befehle)?) } else { bisher };
        Ok(Messwerte { gpu: z.modell_gpu, ram: z.modell_ram, aufgaben, ..ganz })
    }

    /// Alle Aufgaben einmal, dazugezaehlt zu dem, was schon da ist
    fn aufgaben_loesen(&self, profil: &Profil, name: &str, mut stand: aufgaben::Stand, befehle: u64) -> Result<aufgaben::Stand, Ende> {
        let keim = stand.keim();
        for (i, aufgabe) in aufgaben::ALLE.iter().enumerate() {
            self.vorgang.schritt(format!("{name} löst Aufgabe {} von {}: {} …", i + 1, aufgaben::ALLE.len(), aufgabe.name));
            let beginn = Instant::now();
            let ergebnis = aufgabe.loesen(keim, |anfrage| {
                let rest = JE_AUFGABE.saturating_sub(beginn.elapsed()).max(Duration::from_millis(100));
                match self.fragen(profil, anfrage, rest, befehle)? {
                    Err(_) if beginn.elapsed() >= JE_AUFGABE => Ok(json!({"error": {"message": "dauerte zu lange"}})),
                    antwort => antwort.map_err(|e| Ende::Profil(format!("Keine Antwort: {e}"))),
                }
            })?;
            stand.eintragen(aufgabe, ergebnis, beginn.elapsed().as_secs_f64());
        }
        Ok(stand)
    }

    /// Ein Stueck Text zusammenfassen lassen und die Zeit stoppen, die llama-server selbst misst
    fn aufgabe(&self, profil: &Profil, zeichen: usize, token: usize, befehle: u64) -> Result<Messwerte, Ende> {
        let text: String = TEXT.chars().take(zeichen).collect();
        let anfrage = json!({
            "messages": [{"role": "user", "content": format!("{text}\n\nFasse diesen Text ausführlich zusammen.")}],
            // jedes Profil schreibt gleich viel, und nichts kommt aus dem Zwischenspeicher
            "max_tokens": token, "ignore_eos": true, "seed": 1, "cache_prompt": false,
        });
        let antwort = self.fragen(profil, anfrage, Duration::from_secs(600), befehle)?;
        let antwort = antwort.map_err(|e| Ende::Profil(format!("Keine Antwort: {e}")))?;
        let tempo = |feld: &str| antwort["timings"][feld].as_f64();
        match (tempo("prompt_per_second"), tempo("predicted_per_second")) {
            (Some(lesen), Some(schreiben)) => Ok(Messwerte { profil: profil.clone(), lesen, schreiben, ..Messwerte::default() }),
            _ => Err(Ende::Profil(antwort["error"]["message"].as_str().unwrap_or("Die Antwort enthält keine Zeiten.").into())),
        }
    }

    /// Eine Anfrage an das geladene Modell; das innere Ergebnis ist die Antwort oder warum keine kam
    fn fragen(&self, profil: &Profil, anfrage: Value, grenze: Duration, befehle: u64) -> Result<Result<Value, String>, Ende> {
        let url = format!("http://127.0.0.1:{}/v1/chat/completions", profil.port);
        let mut antwort = Abfrage::starten(move || netz::json(netz::agent_lokal(grenze).post(&url).send_json(&anfrage)));
        while antwort.laeuft() {
            self.warten(Duration::from_millis(100), befehle)?;
            antwort.abholen();
        }
        // Bricht die Verbindung ab, weil jemand das Modell gestoppt hat, zaehlt das nicht als Fehler des Profils
        self.weiter(befehle)?;
        let Abfrage::Fertig(antwort) = antwort else { return Err(Ende::Abgebrochen) };
        Ok(antwort)
    }

    fn bereit_abwarten(&self, befehle: u64) -> Result<(), Ende> {
        let beginn = Instant::now();
        while beginn.elapsed() < Duration::from_secs(600) {
            self.warten(Duration::from_millis(300), befehle)?;
            let z = self.z.lesen();
            if z.bereit {
                return Ok(());
            }
            if !z.laeuft {
                return Err(Ende::Profil("Das Modell startet nicht, siehe Protokoll.".into()));
            }
        }
        Err(Ende::Profil("Das Modell wurde in 10 Minuten nicht bereit.".into()))
    }

    fn warten(&self, dauer: Duration, befehle: u64) -> Result<(), Ende> {
        let beginn = Instant::now();
        while beginn.elapsed() < dauer {
            self.weiter(befehle)?;
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    }

    /// `befehle`: so viele hatte der Kern nach dem letzten eigenen ausgefuehrt
    fn weiter(&self, befehle: u64) -> Result<(), Ende> {
        if self.z.lesen().befehle != befehle {
            return Err(Ende::Fremd);
        }
        if self.halt.load(Ordering::Relaxed) { Err(Ende::Abgebrochen) } else { Ok(()) }
    }

    fn eintragen(&self, modell: &Modell, m: Messwerte) {
        // bei einem Fehler steht der Grund schon im Protokoll oder gleich in der Tabelle
        if m.fehler.is_none() {
            let (gpu, ram) = (gb(m.gpu), gb(m.ram));
            let geloest = m.aufgaben.as_ref().map_or(String::new(), |a| format!(", {} von {} Aufgaben gelöst", a.geschafft(), a.versucht));
            let was = format!("liest {:.0} und schreibt {:.1} Token/s, GPU {gpu} GB, RAM {ram} GB{geloest}", m.lesen, m.schreiben);
            self.z.log(format!("{}, Profil „{}“ {was}", modell.anzeige(), m.profil.name), Art::Ok);
        }
        let mut alle = sperren(&self.ergebnisse);
        alle.entry(modell.id.clone()).or_default().insert(m.profil.name.clone(), m);
        if let Err(e) = konfig::json_speichern(&self.datei, &*alle) {
            self.z.log(format!("{} nicht geschrieben: {e}", self.datei.display()), Art::Warn);
        }
    }
}

/// So lange darf der Kern fuer Beenden und Starten eines Prozesses brauchen
const FRIST: Duration = Duration::from_secs(120);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::felder;

    /// Ein llama-server, der alles kann, und ein Kern, der ihn „startet“. Profile mit „!“ im Namen passen nicht.
    struct Umgebung {
        vergleich: Vergleich,
        z: Geteilt,
        port: u16,
        /// was der Kern zu tun bekam
        befehle: Arc<Mutex<Vec<String>>>,
        ordner: PathBuf,
    }

    impl Umgebung {
        fn neu(name: &str, vorher: Option<&str>) -> Umgebung {
            let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
            let port = server.server_addr().to_ip().unwrap().port();
            std::thread::spawn(move || {
                for mut anfrage in server.incoming_requests() {
                    let a = netz::rumpf(&mut anfrage).1;
                    let laenge = a["messages"][0]["content"].as_str().unwrap().chars().count();
                    let zeiten = json!({"prompt_per_second": laenge, "predicted_per_second": felder::zahl(&a, "max_tokens")});
                    // auf jede Aufgabe dieselbe Antwort, sie passt nur zu einer
                    let nachricht = json!({"role": "assistant", "content": "Es waren 26 Sendungen, am häufigsten Adler."});
                    let wahl = json!([{"finish_reason": "stop", "message": nachricht}]);
                    netz::antworten(anfrage, 200, json!({"timings": zeiten, "choices": wahl}).to_string());
                }
            });
            let ordner = std::env::temp_dir().join(format!("llama_control_vergleich_{name}_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&ordner);
            let (z, befehle) = (Geteilt::default(), Arc::new(Mutex::new(Vec::new())));
            let profil = |name: &str| Profil { name: name.into(), ..Profil::default() };
            z.aendern(|z| {
                z.eigen = vorher.map(|p| ("anderes".to_string(), profil(p)));
                (z.laeuft, z.bereit) = (vorher.is_some(), vorher.is_some());
            });
            let (zk, liste) = (z.clone(), befehle.clone());
            let kern = Steuerung::nachgebaut(move |befehl| {
                let (text, eigen) = match befehl {
                    Befehl::Probe { modell, profil } => (format!("Probe {}", profil.name), Some((modell, profil))),
                    Befehl::Wechsel { modell, profil: Some(p) } => (format!("Wechsel {modell} {}", p.name), Some((modell, p))),
                    b => (format!("{b:?}"), None),
                };
                let (laeuft, passt) = (eigen.is_some(), !text.contains('!'));
                sperren(&liste).push(text);
                zk.aendern(|z| {
                    z.befehle += 1;
                    (z.laeuft, z.bereit, z.eigen) = (laeuft && passt, laeuft && passt, eigen.filter(|_| passt));
                    (z.modell_gpu, z.modell_ram) = (2048.0, 512.0);
                });
                if passt { Ok(String::new()) } else { Err("passt nicht".into()) }
            });
            let vergleich = Vergleich::neu(z.clone(), kern, ordner.join("vergleiche.json"));
            Umgebung { vergleich, z, port, befehle, ordner }
        }

        fn starten(&self, namen: &[&str]) {
            self.starten_mit(namen, false);
        }

        fn starten_mit(&self, namen: &[&str], aufgaben: bool) {
            let profil = |n: &&str| Profil { name: (*n).into(), port: self.port, kontext: 8192, ..Profil::default() };
            let modell = Modell { id: "modell".into(), ..Default::default() };
            // ein zweiter Lauf hat noch das Ergebnis des ersten
            let erster = self.vergleich.vorgang.stand().ergebnis.is_none();
            self.vergleich.starten(&modell, namen.iter().map(profil).collect(), aufgaben);
            while sperren(&self.befehle).is_empty() && !(erster && self.vergleich.vorgang.stand().ergebnis.is_some()) {
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        fn ende(&self) -> (Ergebnis, Vec<String>) {
            let beginn = Instant::now();
            while !self.vergleich.vorgang.frei() {
                assert!(beginn.elapsed() < Duration::from_secs(60), "{:?}", self.vergleich.vorgang.stand());
                std::thread::sleep(Duration::from_millis(20));
            }
            (self.vergleich.vorgang.stand().ergebnis.unwrap(), sperren(&self.befehle).clone())
        }
    }

    impl Drop for Umgebung {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.ordner);
        }
    }

    #[test]
    fn misst_alle_und_stellt_wieder_her() {
        let u = Umgebung::neu("alle", Some("Mein Profil"));
        u.starten(&["A", "zu gross!", "B"]);
        let (ergebnis, befehle) = u.ende();
        assert_eq!(ergebnis, Ok(String::new()));
        assert_eq!(befehle, ["Probe A", "Probe zu gross!", "Probe B", "Wechsel anderes Mein Profil"]);
        // auch nach einem Neustart noch da
        let neu = Vergleich::neu(Geteilt::default(), Steuerung::ohne_kern(), u.ordner.join("vergleiche.json"));
        let alle = neu.ergebnisse("modell");
        assert_eq!(alle, u.vergleich.ergebnisse("modell"));
        let a = &alle["A"];
        assert!(a.lesen > 6000.0 && (a.schreiben, a.gpu, a.ram) == (160.0, 2048.0, 512.0), "{a:?}");
        assert!(!a.datum.is_empty() && a.profil.name == "A");
        assert_eq!((alle["zu gross!"].fehler.as_deref(), alle["zu gross!"].lesen), (Some("passt nicht"), 0.0));
        assert!(alle["B"].fehler.is_none() && neu.ergebnisse("anderes").is_empty());
        assert_eq!(u.vergleich.modell(), "modell");
    }

    #[test]
    fn aufgaben_zaehlen_ueber_mehrere_durchgaenge() {
        let u = Umgebung::neu("aufgaben", None);
        for durchgang in 1..=2 {
            u.starten_mit(&["A"], true);
            assert_eq!(u.ende().0, Ok(String::new()));
            sperren(&u.befehle).clear();
            let stand = u.vergleich.ergebnisse("modell")["A"].aufgaben.clone().unwrap();
            assert_eq!((stand.geschafft(), stand.versucht), (durchgang, 12 * durchgang));
            assert!(!stand.misslungen.contains_key("Verspätungen zählen") && stand.misslungen["Verabredung"].0 == durchgang);
        }
        // nur das Tempo neu messen: Die Aufgaben bleiben
        u.starten(&["A"]);
        assert_eq!(u.ende().0, Ok(String::new()));
        assert_eq!(u.vergleich.ergebnisse("modell")["A"].aufgaben.as_ref().unwrap().versucht, 24);
    }

    #[test]
    fn abbrechen_stellt_auch_wieder_her() {
        let u = Umgebung::neu("abbruch", None);
        u.starten(&["A", "B"]);
        u.vergleich.abbrechen();
        let (ergebnis, befehle) = u.ende();
        assert_eq!((ergebnis, befehle), (Ok(String::new()), vec!["Probe A".into(), "Stopp".into()]));
        assert!(u.vergleich.ergebnisse("modell").is_empty() && !u.vergleich.bricht_ab());
    }

    #[test]
    fn fremder_befehl_hat_vorrang() {
        let u = Umgebung::neu("fremd", Some("Mein Profil"));
        u.starten(&["A", "B"]);
        std::thread::sleep(Duration::from_millis(100));
        u.z.aendern(|z| z.befehle += 1);
        let (ergebnis, befehle) = u.ende();
        assert!(ergebnis.unwrap_err().contains("anderer Befehl"));
        assert_eq!(befehle, ["Probe A"], "danach fasst der Vergleich nichts mehr an");

        let u = Umgebung::neu("unbekannt", None);
        u.z.aendern(|z| z.laeuft = true);
        u.starten(&["A"]);
        assert!(u.ende().0.unwrap_err().contains("nicht gestartet"));
    }
}
