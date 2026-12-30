//! „Modelle hinzufügen“: Dateien aus dem Modellordner in die Liste nehmen und neue herunterladen (`suche`).

use super::dialoge::Dialog;
use super::elemente::*;
use super::ordner::Zweck;
use super::suche::Suche;
use super::{App, Seite};
use crate::kern::{Art, Geteilt};
use crate::konfig::{self, Modell, Profil};
use crate::modelldownload::{Download, Lage};
use crate::{hilfsmodelle, litellm, speicher, system, threads};
use eframe::egui;
use std::path::PathBuf;
use std::time::Duration;

/// Stand der Seite
pub struct Bibliothek {
    /// Modelldateien im Modellordner, die nicht in der Liste stehen, und ob sie angehakt sind
    gefunden: Vec<(PathBuf, bool)>,
    pub suche: Suche,
    pub download: Download,
    /// id und Name des Modells, das eben fertig wurde
    fertig: Option<(String, String)>,
}

impl Bibliothek {
    pub fn neu(z: Geteilt) -> Bibliothek {
        let download = Download::neu(z, konfig::daten_pfad("download.json"));
        Bibliothek { gefunden: Vec::new(), suche: Suche::default(), download, fertig: None }
    }
}

impl App {
    pub(super) fn modelle_hinzufuegen(&mut self) {
        self.modelle_suchen();
        self.seite = Seite::Neue;
    }

    /// Im Modellordner nach neuen GGUF-Dateien suchen; beim ersten Mal sind alle angehakt
    pub(super) fn modelle_suchen(&mut self) {
        self.modelldateien_suchen();
        threads::im_hintergrund(hilfsmodelle::neu_suchen);
        let neue = konfig::bibliothek_durchsuchen(&self.daten.modelle);
        let erste = self.daten.modelle.is_empty();
        self.bibliothek.gefunden = neue.into_iter().map(|p| (p, erste)).collect();
    }

    /// Die Seite, solange sie statt des Modells zu sehen ist
    pub(super) fn hinzufuegen_ansicht(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.set_min_height(36.0);
            ui.heading("Modelle hinzufügen");
            rechts(ui, |ui| {
                if knopf(ui, true, None, "Schließen").clicked() {
                    self.seite = Seite::Modell;
                }
            });
        });
        egui::ScrollArea::vertical().id_salt("hinzufuegen").auto_shrink([false, false]).show(ui, |ui| {
            self.modellquellen(ui);
            ui.add_space(12.0);
        });
    }

    /// Woher Modelle kommen: dieselben Abschnitte hier und bei der Einrichtung
    pub(super) fn modellquellen(&mut self, ui: &mut egui::Ui) {
        if self.bibliothek.download.stand().is_none() {
            self.fertig_karte(ui);
        }
        if download_karte(ui, &self.bibliothek.download) {
            self.dialog = Some(Dialog::DownloadVerwerfen(self.bibliothek.download.clone()));
        }
        self.im_ordner(ui);
        self.im_netz(ui);
    }

    // ------------------------------------------------------------ Dateien auf diesem PC

    fn im_ordner(&mut self, ui: &mut egui::Ui) {
        let ordner = konfig::modell_ordner();
        let mut gefunden = std::mem::take(&mut self.bibliothek.gefunden);
        let anzahl = gefunden.iter().filter(|(_, an)| *an).count();
        let mut uebernehmen = false;
        let mut neu_suchen = false;
        karte(ui, |ui| {
            titel(ui, "Auf diesem PC");
            ui.horizontal(|ui| {
                pfadtext(ui, &ordner, 268.0);
                if knopf(ui, self.ordner.frei(), Some(symbol::ORDNER), "Anderer Ordner …").clicked() {
                    self.ordner.oeffnen(Zweck::Modelle);
                }
                if symbolknopf(ui, true, symbol::ORDNER_OEFFNEN, "Ordner im Explorer öffnen").clicked() {
                    system::im_explorer(&ordner);
                }
                neu_suchen = symbolknopf(ui, true, symbol::NEU_LADEN, "Ordner neu durchsuchen").clicked();
            });
            if gefunden.is_empty() {
                hinweis(ui, "Keine neuen Modelle in diesem Ordner.");
            }
            hilfsmodelle_hinweis(ui);
            for (pfad, an) in &mut gefunden {
                ui.horizontal(|ui| {
                    ui.checkbox(an, pfad.strip_prefix(&ordner).unwrap_or(pfad).display().to_string());
                    hinweis(ui, format!("{} GB", speicher::gb(speicher::von_datei(pfad))));
                });
            }
            if !gefunden.is_empty() {
                uebernehmen = hauptknopf(ui, anzahl > 0, symbol::PLUS, &format!("{anzahl} übernehmen")).clicked();
            }
        });
        if uebernehmen {
            let neue: Vec<PathBuf> = gefunden.extract_if(.., |(_, an)| *an).map(|(pfad, _)| pfad).collect();
            self.aufnehmen(&neue);
        }
        self.bibliothek.gefunden = gefunden;
        if neu_suchen {
            self.modelle_suchen();
        }
    }

    fn aufnehmen(&mut self, dateien: &[PathBuf]) {
        let vorher = self.daten.modelle.len();
        let mut neue: Vec<Modell> = Vec::new();
        for pfad in dateien {
            let vorhandene = [&self.daten.modelle[..], &neue].concat();
            neue.push(konfig::modell_aus_datei(pfad, &vorhandene));
        }
        self.in_die_liste(neue);
        // das erste neue gleich zeigen
        if self.seite == Seite::Neue {
            self.modell_waehlen(vorher);
        }
    }

    fn in_die_liste(&mut self, neue: Vec<Modell>) {
        let vorher = self.daten.modelle.len();
        self.daten.modelle.extend(neue);
        if let Err(e) = konfig::modelle_speichern(&self.daten) {
            return self.melden(format!("modelle.json nicht geschrieben: {e}"));
        }
        self.z.log(format!("{} Modelle aufgenommen", self.daten.modelle.len() - vorher), Art::Ok);
        if vorher == 0 {
            self.modell_waehlen(0);
        }
        // LiteLLM soll die neuen Modelle auch anbieten
        litellm::aktualisieren_im_hintergrund(&self.z);
    }

    // ------------------------------------------------------------ Download

    /// Ein fertig geladenes Modell in die Liste nehmen
    pub(super) fn download_abholen(&mut self) {
        let Some(auftrag) = self.bibliothek.download.abholen() else { return };
        let pfad = auftrag.modell();
        // die Datei steht sonst noch als Fund zur Auswahl
        self.bibliothek.gefunden.retain(|(p, _)| *p != pfad);
        let modell = match self.daten.modelle.iter().find(|m| pfad == *m.datei) {
            Some(bekanntes) => bekanntes.clone(),
            None => {
                let m = auftrag.eintrag(&self.daten.modelle);
                if auftrag.nur_cpu {
                    let standard = konfig::profil_zuletzt(&m);
                    let _ = konfig::profil_speichern(&m, &Profil { modus: "cpu".into(), ..standard });
                }
                self.in_die_liste(vec![m.clone()]);
                m
            }
        };
        self.melden(format!("{} ist geladen und steht in der Liste.", modell.anzeige()));
        self.bibliothek.fertig = Some((modell.id.clone(), modell.anzeige().to_string()));
    }

    /// Das Modell, das eben fertig wurde
    fn fertig_karte(&mut self, ui: &mut egui::Ui) {
        let Some((id, name)) = &self.bibliothek.fertig else { return };
        let nr = self.daten.modelle.iter().position(|m| m.id == *id);
        let gezeigt = karte(ui, |ui| {
            ui.horizontal(|ui| {
                meldung(ui, Ton::Gut, format!("{name} ist geladen und steht in der Liste."));
                // bei der Einrichtung gibt es noch keine Liste
                self.seite == Seite::Neue && nr.is_some() && rechts(ui, |ui| knopf(ui, true, None, "Anzeigen").clicked())
            })
            .inner
        });
        if let Some(nr) = nr.filter(|_| gezeigt) {
            self.bibliothek.fertig = None;
            self.modell_waehlen(nr);
        }
    }

    /// Klein unter der Modellliste, solange etwas geladen wird; ein Klick oeffnet die Seite
    pub(super) fn download_in_der_liste(&mut self, ui: &mut egui::Ui) {
        let Some(s) = self.bibliothek.download.stand() else { return };
        let zeile = ui.scope(|ui| {
            ui.style_mut().interaction.selectable_labels = false;
            ui.spacing_mut().item_spacing.y = 4.0;
            let wie = if matches!(s.lage, Lage::Angehalten(_)) { "angehalten" } else { "lädt" };
            let text = format!("{} · {wie} · {:.0} %", s.titel, (s.anteil() * 100.0).floor());
            ui.add(egui::Label::new(egui::RichText::new(text).small().weak()).truncate());
            fortschrittsbalken(ui, s.anteil(), f32::INFINITY);
            ui.add_space(4.0);
        });
        let id = ui.make_persistent_id("download");
        let klick = ui.interact(zeile.response.rect, id, egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        if klick.on_hover_text(s.text()).clicked() {
            self.modelle_hinzufuegen();
        }
    }
}

/// Der laufende Download, wenn es einen gibt; true nach einem Klick auf „Verwerfen“
pub(super) fn download_karte(ui: &mut egui::Ui, download: &Download) -> bool {
    let Some(s) = download.stand() else { return false };
    let mut verwerfen = false;
    karte(ui, |ui| {
        ui.horizontal(|ui| {
            let breite = ui.available_width() - 280.0;
            gekuerzt(ui, fett(&s.titel).size(17.0), breite);
            rechts(ui, |ui| match &s.lage {
                Lage::Laeuft(_) => {
                    if knopf(ui, true, Some(symbol::STOPP), "Anhalten").clicked() {
                        download.anhalten();
                    }
                }
                Lage::Angehalten(_) => {
                    if hauptknopf(ui, true, symbol::HERUNTERLADEN, "Weiterladen").clicked() {
                        download.fortsetzen();
                    }
                    verwerfen = knopf(ui, true, Some(symbol::PAPIERKORB), "Verwerfen").clicked();
                }
                Lage::Fertig => {}
            });
        });
        fortschrittsbalken(ui, s.anteil(), f32::INFINITY);
        hinweis(ui, s.text());
        match s.lage {
            Lage::Laeuft(Some(text)) => _ = hinweis(ui, text),
            Lage::Angehalten(Some(grund)) => _ = meldung(ui, Ton::Warnung, grund),
            _ => {}
        }
    });
    ui.ctx().request_repaint_after(Duration::from_millis(500));
    verwerfen
}

/// Warum Embedding und Reranker hier nicht zur Auswahl stehen
fn hilfsmodelle_hinweis(ui: &mut egui::Ui) {
    let alle = hilfsmodelle::bekannte().unwrap_or_default();
    if !alle.is_empty() {
        let namen: Vec<&str> = alle.iter().map(|m| m.id.as_str()).collect();
        hinweis(ui, format!("Zum Suchen, nicht zum Chatten: {}. Diese stehen in der Liste unter „Hilfsmodelle“.", namen.join(", ")));
    }
}
