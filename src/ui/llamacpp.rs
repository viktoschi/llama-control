//! llama.cpp im Reiter „Einstellungen“: installieren, aktualisieren, Aenderungen, Ordner.
//! Nach neuen Versionen sieht er beim Start und danach einmal am Tag selbst nach.

use super::elemente::*;
use super::ordner::{OrdnerWahl, Zweck};
use crate::kern::{Art, Befehl, Geteilt, Steuerung};
use crate::llamacpp::{self, Aenderung, Fassung};
use crate::vorgang::{Ergebnis, Vorgang};
use crate::{hilfsmodelle, konfig, pakete, threads, zeit};
use eframe::egui;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

#[derive(Default)]
struct Stand {
    /// installierter Build
    lokal: Option<u32>,
    /// aelterer Build, dessen Archiv noch da ist
    vorige: Option<u32>,
    neueste: Option<Fassung>,
    aenderungen: Vec<Aenderung>,
}

impl Stand {
    /// Die neueste Fassung, wenn sie neuer ist als die installierte
    fn update(&self) -> Option<&Fassung> {
        self.neueste.as_ref().filter(|n| self.lokal.is_some_and(|b| b < n.build))
    }
}

/// Kopien teilen sich den Stand; so benutzen ihn Fenster und Hintergrundarbeit gemeinsam
#[derive(Clone)]
pub struct LlamaCpp {
    stand: Arc<Mutex<Stand>>,
    vorgang: Vorgang,
    z: Geteilt,
    kern: Steuerung,
    ordner: OrdnerWahl,
}

impl LlamaCpp {
    pub fn neu(z: Geteilt, kern: Steuerung, ordner: OrdnerWahl) -> LlamaCpp {
        let l = LlamaCpp { stand: Default::default(), vorgang: Default::default(), z, kern, ordner };
        let h = l.clone();
        threads::regelmaessig(24, move || {
            h.lokal_lesen();
            h.pruefen()
        });
        l
    }

    fn stand(&self) -> MutexGuard<'_, Stand> {
        threads::sperren(&self.stand)
    }

    pub fn installiert(&self) -> bool {
        self.stand().lokal.is_some()
    }

    /// Installierte Version, z. B. „b13171“
    pub fn version(&self) -> String {
        self.stand().lokal.map_or("nicht installiert".into(), |b| format!("b{b}"))
    }

    /// Neue Version, falls es eine gibt
    pub fn update(&self) -> Option<String> {
        self.stand().update().map(|n| format!("b{}", n.build))
    }

    // ------------------------------------------------------------ Arbeit im Hintergrund

    fn lokal_lesen(&self) {
        let lokal = llamacpp::installierter_build();
        let vorige = lokal.and_then(llamacpp::voriger_build);
        let mut s = self.stand();
        (s.lokal, s.vorige) = (lokal, vorige);
    }

    /// Neueste Version und Aenderungen von GitHub holen; false bei einem Fehler
    fn pruefen(&self) -> bool {
        let r = self.vorgang.ausfuehren("Prüfe auf eine neue Version …", |_| {
            let neueste = llamacpp::neueste_fassung()?;
            let build = neueste.build;
            let (lokal, vorher) = {
                let mut s = self.stand();
                (s.lokal, s.neueste.replace(neueste))
            };
            let mut aenderungen = Vec::new();
            if let Some(von) = lokal.filter(|b| *b < build) {
                if vorher.is_none_or(|v| v.build != build) {
                    self.z.log(format!("Neue llama.cpp-Version b{build} verfügbar (installiert: b{von})"), Art::Info);
                }
                aenderungen = llamacpp::aenderungen(von, build).unwrap_or_default();
            }
            self.stand().aenderungen = aenderungen;
            Ok(String::new())
        });
        !matches!(r, Some(Err(_)))
    }

    /// Ein anderer Ordner gilt: feststellen, was dort liegt
    pub fn ordner_gewaehlt(&self) {
        let h = self.clone();
        threads::im_hintergrund(move || {
            h.lokal_lesen();
            // welche Pakete noetig sind, haengt vom Ordner ab
            h.pruefen();
            if !h.installiert() {
                h.vorgang.melden(Ok("Dort liegt noch kein llama.cpp, „Installieren“ legt es dort an.".into()));
            }
        });
    }

    /// Erstinstallation oder Update
    fn installieren(&self) {
        let bekannt = self.stand().neueste.clone();
        self.einspielen("llama.cpp wird vorbereitet …", move || bekannt.map_or_else(llamacpp::neueste_fassung, Ok));
    }

    /// Wieder die vorige Version, falls mit der neuen etwas nicht laeuft
    fn zurueck(&self, build: u32) {
        self.einspielen(&format!("b{build} wird vorbereitet …"), move || llamacpp::fassung(build));
    }

    fn einspielen(&self, text: &str, fassung: impl FnOnce() -> Result<Fassung, String> + Send + 'static) {
        let h = self.clone();
        self.vorgang.starten(text, move |v| {
            let ergebnis = fassung().and_then(|f| h.laden_und_installieren(f, v));
            if let Err(e) = &ergebnis {
                h.z.log(format!("llama.cpp: {e}"), Art::Fehler);
            }
            ergebnis
        });
    }

    /// Laden, Server anhalten, entpacken, ein angehaltenes Modell wieder starten
    fn laden_und_installieren(&self, f: Fassung, v: &Vorgang) -> Ergebnis {
        const FRIST: Duration = Duration::from_secs(60);
        let pakete = pakete::alle_holen(&f.pakete, v)?;
        let build = f.build;
        let vorher = self.stand().lokal.filter(|b| *b != build);
        v.schritt(format!("llama.cpp b{build} wird installiert …"));
        let lief = self.z.lesen().laeuft;
        if lief {
            self.kern.ausfuehren(Befehl::Stopp, FRIST)?;
            std::thread::sleep(Duration::from_secs(1));
        }
        // sie benutzen dieselbe exe; die naechste Anfrage startet sie wieder
        hilfsmodelle::alle_beenden();
        let installiert = llamacpp::installieren(&pakete);
        self.lokal_lesen();
        let startet_nicht = installiert.is_ok() && !self.installiert();
        let mut zurueck = None;
        if startet_nicht && let Some(alt) = vorher {
            self.z.log(format!("llama.cpp b{build} startet nicht, zurück auf b{alt}"), Art::Warn);
            let alte = llamacpp::fassung(alt).and_then(|f| pakete::alle_holen(&f.pakete, v));
            let _ = alte.and_then(|p| llamacpp::installieren(&p));
            self.lokal_lesen();
            zurueck = self.installiert().then_some(alt);
        }
        // auch nach einem Fehler: dann laeuft wieder die alte Fassung
        let neustart = lief.then(|| self.kern.ausfuehren(Befehl::Neustart, FRIST));
        installiert.map_err(|e| format!("Installation fehlgeschlagen: {e}"))?;
        if let Some(alt) = zurueck {
            return Err(format!("b{build} startet nicht (meist ist der Grafiktreiber zu alt), deshalb ist wieder b{alt} da."));
        }
        if !self.installiert() {
            return Err("llama.cpp ist entpackt, startet aber nicht. Meist ist der Grafiktreiber zu alt.".into());
        }
        // das neue und das bisherige Archiv reichen, um hin- und zurueckzuwechseln
        llamacpp::aufraeumen(&std::iter::once(build).chain(vorher).collect::<Vec<_>>());
        self.lokal_lesen();
        {
            let mut s = self.stand();
            // beim Zurueckgehen bleibt die neueste bekannt
            if s.neueste.as_ref().is_none_or(|n| n.build < build) {
                s.neueste = Some(f);
            }
            s.aenderungen.clear();
        }
        self.z.log(format!("llama.cpp b{build} installiert"), Art::Ok);
        Ok(match neustart {
            None => format!("llama.cpp b{build} ist installiert."),
            Some(Ok(_)) => format!("llama.cpp b{build} ist installiert, das Modell startet wieder."),
            Some(Err(e)) => {
                let weg = vorher.filter(|a| *a < build).map(|a| format!(" „Zurück zu b{a}“ holt die bisherige wieder."));
                format!("llama.cpp b{build} ist installiert, aber das Modell startet nicht: {e}{}", weg.unwrap_or_default())
            }
        })
    }

    // ------------------------------------------------------------ Anzeige

    /// Schritt der Einrichtung: installieren oder einen Ordner angeben
    pub fn einrichten(&self, ui: &mut egui::Ui) {
        if self.installiert() {
            hinweis(ui, format!("{} in {}", self.version(), konfig::llama_ordner().display()));
            return;
        }
        let frei = self.vorgang.frei() && self.ordner.frei();
        let angebot = self.stand().neueste.as_ref().map(|n| format!("b{} mit {}, {} MB", n.build, n.variante, n.groesse_mb()));
        let w = installzeile(ui, frei, true, &konfig::llama_ordner(), &angebot.unwrap_or_default());
        if w.installieren {
            self.installieren();
        }
        if w.anderer_ordner {
            self.ordner.oeffnen(Zweck::LlamaCpp);
        }
        vorgang_zeile(ui, &self.vorgang);
    }

    pub fn zeigen(&self, ui: &mut egui::Ui) {
        let (lokal, vorige, neueste, update) = {
            let s = self.stand();
            (s.lokal, s.vorige, s.neueste.clone(), s.update().map(|n| n.build))
        };
        let frei = self.vorgang.frei();
        karte(ui, |ui| {
            titel_einfach(ui, "llama.cpp");
            zeile(ui, "Version", |ui| {
                ui.label(fett(self.version()));
                match (&neueste, update) {
                    (Some(n), Some(b)) => {
                        hinweis(ui, format!("b{b} ist verfügbar")).on_hover_text(format!(
                            "vom {} · {}",
                            zeit::deutsch(&n.datum),
                            n.variante
                        ));
                    }
                    (Some(_), None) if lokal.is_some() => {
                        hinweis(ui, "aktuell");
                    }
                    _ => {}
                }
                let text = update.map(|b| format!("Auf b{b} aktualisieren")).or(lokal.is_none().then(|| "Installieren".into()));
                if let Some(text) = text {
                    let hilfe = "Ein laufendes Modell wird dafür angehalten und danach wieder gestartet. \
                                 Die bisherige Version bleibt aufgehoben, „Zurück“ holt sie wieder.";
                    if hauptknopf(ui, frei, symbol::HERUNTERLADEN, &text).on_hover_text(hilfe).clicked() {
                        self.installieren();
                    }
                }
                if let Some(b) = vorige {
                    let hilfe = "Installiert wieder die vorige Version, falls mit dieser etwas nicht läuft.";
                    if knopf(ui, frei, Some(symbol::ZURUECK), &format!("Zurück zu b{b}")).on_hover_text(hilfe).clicked() {
                        self.zurueck(b);
                    }
                }
                if symbolknopf(ui, frei, symbol::NEU_LADEN, "Jetzt nach neuer Version sehen").clicked() {
                    let h = self.clone();
                    threads::im_hintergrund(move || h.pruefen());
                }
            });
            if ordnerzeile(ui, "Ordner", &konfig::llama_ordner(), frei && self.ordner.frei()) {
                self.ordner.oeffnen(Zweck::LlamaCpp);
            }
            vorgang_zeile(ui, &self.vorgang);
        });
        let s = self.stand();
        if let Some(n) = neueste.filter(|_| !s.aenderungen.is_empty()) {
            klappkarte(ui, "Was ist neu?", &format!("{} Änderungen", s.aenderungen.len()), false, |ui| {
                for a in &s.aenderungen {
                    ui.horizontal(|ui| {
                        hinweis(ui, zeit::deutsch(&a.datum));
                        ui.add(egui::Label::new(&a.text).truncate()).on_hover_text(format!("{}\n{}", a.text, a.autor));
                    });
                }
                ui.hyperlink_to("Release-Seite", &n.seite);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_nur_bei_neuerer_version() {
        let fassung = |build| Fassung { build, ..Default::default() };
        let update = |lokal, neueste: Option<u32>| {
            let s = Stand { lokal, neueste: neueste.map(fassung), ..Stand::default() };
            s.update().map(|n| n.build)
        };
        assert_eq!(update(Some(100), Some(101)), Some(101));
        assert_eq!(update(Some(101), Some(101)), None);
        assert_eq!(update(Some(102), Some(101)), None);
        assert_eq!(update(None, Some(101)), None, "ohne Installation ist es kein Update");
        assert_eq!(update(Some(100), None), None);
    }
}
