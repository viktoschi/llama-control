//! Erster Start: llama.cpp, Modelle, LiteLLM, ComfyUI und audio.cpp in fuenf Schritten.

use super::elemente::*;
use super::{Ansicht, App};
use crate::{audio, comfy, litellm, llamacpp};
use eframe::egui;

impl App {
    pub(super) fn einrichtung(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().id_salt("einrichtung").auto_shrink([false, false]).show(ui, |ui| {
            ui.heading("Willkommen bei Llama Control");
            ui.label("Damit laufen Sprachmodelle wie ChatGPT auf deinem eigenen PC, ohne Konto und ohne dass etwas ins Internet geht.");
            hinweis(ui, "Zwei Schritte sind nötig, die übrigen kannst du jederzeit später nachholen.");
            ui.add_space(8.0);

            let llama = self.llamacpp.installiert();
            let text = "Der Motor: Dieses kostenlose Programm führt die Sprachmodelle aus. „Installieren“ holt die passende Fassung für deine Grafikkarte.";
            schritt(ui, "1", llama, "llama.cpp", text, |ui| self.llamacpp.einrichten(ui));

            let modelle = !self.daten.modelle.is_empty();
            let text = "Das Wissen: Ein Modell ist eine große Datei mit der Endung .gguf. Nimm eine, die du schon hast, oder lade hier eine herunter.";
            schritt(ui, "2", modelle, "Modelle", text, |ui| {
                if modelle {
                    hinweis(ui, format!("{} in der Liste", self.daten.modelle.len()));
                }
                self.modellquellen(ui);
            });

            let text = "Freiwillig: verbindet andere Programme wie OpenCode mit deinen Modellen. Zum Chatten im Browser brauchst du es nicht.";
            schritt(ui, "3", litellm::eingerichtet(), "LiteLLM", text, |ui| self.dienste.litellm_einrichten(ui, false));
            let text = "Freiwillig: erzeugt Bilder aus Text. Braucht etwa 14 GB Platz, die Bildmodelle kommen noch dazu.";
            schritt(ui, "4", comfy::eingerichtet(), "ComfyUI", text, |ui| self.dienste.comfy_einrichten(ui, false));
            let text = "Freiwillig: liest Texte vor, schreibt Gesprochenes mit und macht Musik. Die Modelle dafür suchst du danach aus.";
            schritt(ui, "5", audio::eingerichtet(), "audio.cpp", text, |ui| self.dienste.audio_einrichten(ui, false));

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let los = hauptknopf(ui, modelle, symbol::START, "Los geht’s");
                if los.on_disabled_hover_text("Wähle zuerst mindestens ein Modell aus").clicked() {
                    self.einrichtung_offen = false;
                    self.neu_einlesen();
                }
                if !llama && modelle {
                    hinweis(ui, "Zum Starten eines Modells fehlt noch llama.cpp.");
                }
            });
            ui.add_space(12.0);
        });
    }

    /// Hinweis ueber der Modellansicht, solange llama.cpp fehlt
    pub(super) fn llama_fehlt(&mut self, ui: &mut egui::Ui) {
        if llamacpp::server_finden().is_some() {
            return;
        }
        karte(ui, |ui| {
            ui.horizontal(|ui| {
                punkt(ui, Ton::Warnung);
                ui.label("llama.cpp ist nicht installiert, ohne es startet kein Modell.");
                rechts(ui, |ui| {
                    if knopf(ui, true, Some(symbol::HERUNTERLADEN), "Zur Installation").clicked() {
                        self.ansicht = Ansicht::Einstellungen;
                    }
                });
            });
        });
    }
}

/// Karte mit Nummer (oder Haken), Titel und Inhalt
fn schritt(ui: &mut egui::Ui, nr: &str, fertig: bool, name: &str, text: &str, inhalt: impl FnOnce(&mut egui::Ui)) {
    karte(ui, |ui| {
        ui.horizontal(|ui| {
            nummer(ui, nr, fertig);
            ui.add_space(4.0);
            titel_einfach(ui, name);
        });
        ui.horizontal(|ui| {
            ui.add_space(36.0);
            ui.vertical(|ui| {
                hinweis(ui, text);
                inhalt(ui);
            });
        });
    });
}
