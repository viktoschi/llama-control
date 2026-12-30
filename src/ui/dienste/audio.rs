//! audio.cpp: Kopf mit dem Weg in den Browser, Update und Einrichtung; dazwischen die Liste aus `tonmodelle`.

use super::{Dienste, Reiter};
use crate::audio::{self, Fassung, Geladen, Tonmodell, Vorschlag};
use crate::kern::{Art, Geteilt, Steuerung};
use crate::konfig::{self, Einstellungen};
use crate::ui::elemente::*;
use crate::ui::ordner::Zweck;
use crate::vorgang::{self, Ergebnis, Vorgang};
use crate::{litellm, pakete, platz, threads, zeit};
use eframe::egui;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Stand {
    /// installierte Version; None = nicht da oder startet nicht
    lokal: Option<String>,
    neueste: Option<Fassung>,
    /// Modell im Speicher, und wann zuletzt danach gefragt wurde
    geladen: Option<Geladen>,
    gefragt: Option<Instant>,
    /// dieses Modell wird gerade heruntergeladen, oder der letzte Vorgang war sein Download
    download: Option<&'static str>,
    /// um dieses ging es zuletzt beim Laden, Entladen oder Anhoeren
    bedient: Option<String>,
}

/// Was das Fenster ueber audio.cpp weiss. Kopien teilen sich den Stand mit der Hintergrundarbeit.
#[derive(Clone)]
pub struct AudioCpp {
    /// Installation, Update und Downloads
    pub vorgang: Vorgang,
    /// Laden, Entladen und Anhoeren; das geht auch waehrend eines Downloads
    pub(super) bedienung: Vorgang,
    stand: Arc<Mutex<Stand>>,
    z: Geteilt,
    kern: Steuerung,
}

impl AudioCpp {
    /// Sieht beim Start und danach einmal am Tag nach einer neuen Version
    pub fn neu(z: &Geteilt, kern: &Steuerung) -> AudioCpp {
        let (vorgang, bedienung) = Default::default();
        let a = AudioCpp { vorgang, bedienung, stand: Default::default(), z: z.clone(), kern: kern.clone() };
        let h = a.clone();
        let mut gemeldet = None;
        threads::regelmaessig(24, move || {
            let ok = h.nachsehen();
            let update = h.update();
            if let Some(n) = update.as_ref().filter(|_| update != gemeldet) {
                h.z.log(format!("Neue audio.cpp-Version {n} verfügbar (Reiter audio.cpp)"), Art::Info);
            }
            gemeldet = update;
            ok
        });
        a
    }

    fn stand(&self) -> MutexGuard<'_, Stand> {
        threads::sperren(&self.stand)
    }

    /// Was ist installiert, was gibt es? false, wenn GitHub nicht antwortet; dann bleibt stehen, was schon bekannt ist.
    fn nachsehen(&self) -> bool {
        let lokal = audio::version_installiert();
        self.stand().lokal = lokal;
        let Ok(f) = audio::neueste_fassung() else { return false };
        self.stand().neueste = Some(f);
        true
    }

    /// Installierte und neueste Version
    fn fassungen(&self) -> (Option<String>, Option<Fassung>) {
        let s = self.stand();
        (s.lokal.clone(), s.neueste.clone())
    }

    /// Neuere Version als die installierte
    pub fn update(&self) -> Option<String> {
        let s = self.stand();
        let neueste = &s.neueste.as_ref()?.version;
        pakete::ist_neuer(neueste, s.lokal.as_ref()?).then(|| neueste.clone())
    }

    /// Modell im Speicher; fragt alle drei Sekunden im Hintergrund nach
    pub(super) fn geladen(&self) -> Option<Geladen> {
        let mut s = self.stand();
        if s.gefragt.is_none_or(|t| t.elapsed() >= Duration::from_secs(3)) {
            s.gefragt = Some(Instant::now());
            let h = self.clone();
            threads::im_hintergrund(move || {
                let geladen = audio::geladen();
                h.stand().geladen = geladen;
            });
        }
        s.geladen.clone()
    }

    fn beenden(&self) {
        self.stand().geladen = None;
        threads::im_hintergrund(audio::beenden);
        platz::AUDIO.beendet();
    }

    /// Erstinstallation oder Update
    fn installieren(&self) {
        self.stand().download = None;
        let h = self.clone();
        self.vorgang.starten("audio.cpp wird vorbereitet …", move |v| {
            let bekannt = h.stand().neueste.clone();
            let ergebnis = audio::installieren(&bekannt.map_or_else(audio::neueste_fassung, Ok)?, v);
            h.stand().lokal = audio::version_installiert();
            ergebnis
        });
    }

    /// Wie das Modell im Speicher heisst
    pub fn geladener_name(&self) -> Option<String> {
        let g = self.geladen()?;
        Some(audio::alle().into_iter().find(|m| m.id == g.id).map_or(g.id, |m| m.name))
    }

    /// Downloads und Bedienung, soweit sie dieses Modell betreffen
    pub(super) fn arbeit_an(&self, id: &str) -> (Option<vorgang::Stand>, Option<vorgang::Stand>) {
        let s = self.stand();
        let (download, bedient) = (s.download == Some(id), s.bedient.as_deref() == Some(id));
        (download.then(|| self.vorgang.stand()), bedient.then(|| self.bedienung.stand()))
    }

    pub(super) fn laden(&self, m: &Tonmodell) {
        let m = m.clone();
        self.bedienen(&m.id.clone(), "audio.cpp startet …", move |h, v| audio::laden(&m, v, &h.z, &h.kern));
    }

    pub(super) fn entladen(&self, id: &str) {
        self.bedienen(id, "wird entladen …", |_, _| audio::entladen());
    }

    pub(super) fn anhoeren(&self, m: &Tonmodell, stimme: String) {
        let m = m.clone();
        self.bedienen(&m.id.clone(), "spricht …", move |h, v| audio::anhoeren(&m, &stimme, v, &h.z, &h.kern));
    }

    fn bedienen(&self, id: &str, text: &str, arbeit: impl FnOnce(&AudioCpp, &Vorgang) -> Ergebnis + Send + 'static) {
        self.stand().bedient = Some(id.into());
        let h = self.clone();
        self.bedienung.starten(text, move |v| {
            let ergebnis = arbeit(&h, v);
            // gleich zeigen, was jetzt im Speicher ist
            let geladen = audio::geladen();
            h.stand().geladen = geladen;
            ergebnis
        });
    }

    pub(super) fn herunterladen(&self, m: &'static Vorschlag) {
        self.stand().download = Some(m.id);
        let h = self.clone();
        self.vorgang.starten("audio.cpp startet …", move |v| {
            let ergebnis = audio::modell_holen(m.id, m.name, v, &h.z);
            if ergebnis.is_ok() {
                litellm::aktualisieren(&h.z);
            }
            ergebnis
        });
    }
}

#[cfg(any(test, debug_assertions))]
impl AudioCpp {
    /// Fuer Bilder und Tests der Oberflaeche: ein geladenes Modell, auf Wunsch daneben ein Download auf halbem Weg
    pub fn vorfuehren(&self, download: Option<&'static str>) {
        let stimmen = ["demo_1_man", "demo_3_woman", "vera"].map(String::from).to_vec();
        let mut s = self.stand();
        s.download = download;
        s.geladen = Some(Geladen { id: "chatterbox_q8_0".into(), stimmen });
        // so lange fragt niemand, was wirklich geladen ist
        s.gefragt = Some(Instant::now() + Duration::from_secs(3600));
        drop(s);
        if download.is_some() {
            self.vorgang.starten("audio.cpp startet …", |v| {
                v.fortschritt(161 << 20, 292 << 20);
                std::thread::sleep(Duration::from_secs(5));
                Ok(String::new())
            });
        }
    }
}

impl Dienste {
    pub(super) fn audio_kopf(&mut self, ui: &mut egui::Ui) {
        let (ton, stand) = match (self.audio.geladener_name(), audio::pid().is_some(), audio::port().is_some()) {
            (Some(name), ..) => (Ton::Gut, format!("läuft · {name} geladen")),
            (None, true, true) => (Ton::Gut, "läuft · kein Modell geladen".into()),
            (None, true, false) => (Ton::Warnung, "startet …".into()),
            (None, false, _) => (Ton::Aus, "gestoppt · startet bei der ersten Anfrage von selbst".to_string()),
        };
        let vorgang = &self.audio.vorgang;
        kopfzeile(ui, "audio.cpp", ton, &stand, |ui| {
            let adresse = audio::adresse();
            let hilfe = format!("Öffnet die Oberfläche von audio.cpp unter {adresse}. Dort probierst du Stimmen aus und machst Musik.");
            if hauptknopf(ui, true, symbol::IM_BROWSER, "Im Browser öffnen").on_hover_text(hilfe).clicked() {
                ui.ctx().open_url(egui::OpenUrl::new_tab(&adresse));
            }
            if ton != Ton::Aus && knopf(ui, vorgang.frei(), Some(symbol::STOPP), "Stopp").clicked() {
                self.audio.beenden();
            }
        });
        // ein Download steht in der Zeile seines Modells
        if self.reiter != Reiter::Uebersicht || self.audio.stand().download.is_none() {
            vorgang_zeile(ui, vorgang);
        }
    }

    pub(super) fn audio_uebersicht(&mut self, ui: &mut egui::Ui, einst: &mut Einstellungen) {
        self.audio_update(ui);
        hinweis(ui, "Für jeden Zweck eine Auswahl. Mehr Modelle gibt es im Browser, dort lassen sie sich auch löschen.");
        ui.add_space(12.0);
        ui.scope(|ui| self.tonmodelle(ui, einst));
        self.audio_einstellen(ui, einst);
    }

    /// Eine neuere Version steht oben, solange es sie gibt
    fn audio_update(&mut self, ui: &mut egui::Ui) {
        let (lokal, neueste) = self.audio.fassungen();
        let (Some(n), Some(f)) = (self.audio.update(), neueste) else { return };
        ui.horizontal(|ui| {
            punkt(ui, Ton::Akzent);
            ui.label(fett(format!("Version {n} ist da")));
            let datum = zeit::deutsch(&f.datum);
            hinweis(ui, format!("vom {datum}, {} MB, installiert ist {}", f.groesse_mb(), lokal.unwrap_or_default()));
            ui.hyperlink_to("Neuerungen", &f.seite);
            rechts(ui, |ui| {
                if knopf(ui, self.audio.vorgang.frei(), Some(symbol::HERUNTERLADEN), "Aktualisieren").clicked() {
                    self.audio.installieren();
                }
            });
        });
        ui.add_space(8.0);
    }

    /// Selten gebraucht, deshalb zugeklappt
    fn audio_einstellen(&mut self, ui: &mut egui::Ui, einst: &mut Einstellungen) {
        let (lokal, neueste) = self.audio.fassungen();
        let version = lokal.as_deref().unwrap_or("Version unbekannt");
        let kurz = format!("{version} · rechnet mit {}", if einst.audio_cpu { "dem Prozessor" } else { "der Grafikkarte" });
        klappkarte(ui, "Einrichtung", &kurz, false, |ui| {
            zeile(ui, "Version", |ui| {
                ui.label(version);
                if neueste.is_some() && lokal.is_some() && self.audio.update().is_none() {
                    hinweis(ui, "aktuell");
                }
                if symbolknopf(ui, true, symbol::NEU_LADEN, "Neu auf GitHub nachsehen").clicked() {
                    let h = self.audio.clone();
                    threads::im_hintergrund(move || h.nachsehen());
                }
            });
            let mut cpu = einst.audio_cpu;
            zeile(ui, "Rechnet mit", |ui| segmente(ui, &mut cpu, &[(false, "Grafikkarte"), (true, "Prozessor")]));
            if cpu != einst.audio_cpu {
                *einst = konfig::einstellungen_aendern(|e| e.audio_cpu = cpu);
                // gilt ab dem naechsten Start, und der kommt mit der naechsten Anfrage von selbst
                self.audio.beenden();
            }
            let frei = self.ordner.frei() && self.audio.vorgang.frei();
            if ordnerzeile(ui, "Ordner", &konfig::audio_ordner(), frei) {
                self.ordner.oeffnen(Zweck::AudioCpp);
            }
            if ordnerzeile(ui, "Modelle liegen in", &konfig::audio_modelle(), frei) {
                self.ordner.oeffnen(Zweck::AudioModelle);
            }
        });
    }

    /// Installieren oder einen Ordner angeben; auch im Schritt der Einrichtung
    pub fn audio_einrichten(&mut self, ui: &mut egui::Ui, haupt: bool) {
        if audio::eingerichtet() {
            let version = self.audio.stand().lokal.clone().unwrap_or_default();
            hinweis(ui, format!("audio.cpp {version} in {}", konfig::audio_ordner().display()));
        } else {
            let frei = self.audio.vorgang.frei() && self.ordner.frei();
            let angebot = self.audio.stand().neueste.as_ref().map(|f| format!("{}, {}, {} MB", f.version, f.variante, f.groesse_mb()));
            let w = installzeile(ui, frei, haupt, &konfig::audio_ordner(), &angebot.unwrap_or_default());
            if w.installieren {
                self.audio.installieren();
            }
            if w.anderer_ordner {
                self.ordner.oeffnen(Zweck::AudioCpp);
            }
        }
        vorgang_zeile(ui, &self.audio.vorgang);
    }

    /// Ein anderer Ordner fuer das Programm oder seine Modelle gilt: neu nachsehen, was dort liegt
    pub fn audio_ordner_gewaehlt(&mut self) {
        let h = self.audio.clone();
        threads::im_hintergrund(move || {
            audio::beenden();
            audio::neu_lesen();
            // welche Pakete noetig sind, haengt vom Ordner ab
            h.nachsehen();
            if !audio::eingerichtet() {
                h.vorgang.melden(Ok("Dort liegt noch kein audio.cpp, „Installieren“ legt es dort an.".into()));
            }
            litellm::aktualisieren(&h.z);
        });
    }
}
