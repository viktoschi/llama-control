//! „Profile vergleichen“: welche gemessen werden, und was herauskam.

use super::elemente::*;
use super::{App, Seite, hilfe};
use crate::aufgaben::{ALLE, Stand};
use crate::kern::Zustand;
use crate::konfig::{self, Modell, Profil};
use crate::speicher::gb;
use crate::vergleich::{Messwerte, Vergleich};
use eframe::egui::{self, Align, Layout, RichText, Vec2};
use std::collections::BTreeMap;

pub struct Vergleichsseite {
    pub vergleich: Vergleich,
    /// Profile des gewaehlten Modells, und ob sie angehakt sind
    profile: Vec<(Profil, bool)>,
    mit_aufgaben: bool,
}

impl Vergleichsseite {
    pub fn neu(vergleich: Vergleich) -> Vergleichsseite {
        Vergleichsseite { vergleich, profile: Vec::new(), mit_aufgaben: false }
    }
}

impl App {
    pub(super) fn vergleich_oeffnen(&mut self) {
        let Some(modell) = self.modell() else { return };
        self.vergleich.profile = self.profile.iter().map(|name| (konfig::profil_laden(modell, name), true)).collect();
        self.seite = Seite::Vergleich;
    }

    pub(super) fn vergleich_ansicht(&mut self, ui: &mut egui::Ui, z: &Zustand) {
        let Some(modell) = self.modell().cloned() else { return };
        ui.horizontal(|ui| {
            ui.set_min_height(36.0);
            ui.heading("Profile vergleichen");
            hilfe::info(ui, "Profile vergleichen");
            rechts(ui, |ui| {
                if knopf(ui, true, None, "Schließen").clicked() {
                    self.seite = Seite::Modell;
                }
            });
        });
        hinweis(ui, modell.anzeige());
        ui.add_space(8.0);
        let ergebnisse = self.vergleich.vergleich.ergebnisse(&modell.id);
        let mut oeffnen = None;
        egui::ScrollArea::vertical().id_salt("vergleich").auto_shrink([false, false]).show(ui, |ui| {
            karte(ui, |ui| {
                oeffnen = tabelle(ui, &mut self.vergleich.profile, &ergebnisse);
                hinweis(ui, "Liest und Schreibt in Token je Sekunde");
                ui.add_space(8.0);
                self.messen(ui, &modell, z);
            });
        });
        if let Some(name) = oeffnen {
            // dasselbe Profil nicht neu laden: ungespeicherte Aenderungen bleiben
            if name != self.profil.name {
                self.profil_oeffnen(&modell, &name);
                self.profil_merken(&modell.id, Some(name));
            }
            self.seite = Seite::Modell;
        }
    }

    /// Knopf und Hinweise unter der Tabelle; waehrend der Arbeit ihr Stand
    fn messen(&mut self, ui: &mut egui::Ui, modell: &Modell, z: &Zustand) {
        let v = self.vergleich.vergleich.clone();
        if !v.vorgang.frei() {
            if let Some(anderes) = self.daten.modelle.iter().find(|m| m.id == v.modell() && m.id != modell.id) {
                hinweis(ui, format!("Gerade geht es um {}.", anderes.anzeige()));
            }
            vorgang_zeile(ui, &v.vorgang);
            let text = if v.bricht_ab() { "Wird abgebrochen …" } else { "Abbrechen" };
            if knopf(ui, !v.bricht_ab(), Some(symbol::STOPP), text).clicked() {
                v.abbrechen();
            }
            return;
        }
        let mit_aufgaben = &mut self.vergleich.mit_aufgaben;
        ui.horizontal(|ui| {
            schalter(ui, mit_aufgaben, "Auch Aufgaben lösen lassen");
            hilfe::info(ui, "Aufgaben");
        });
        let mit_aufgaben = *mit_aufgaben;
        let gewaehlt: Vec<Profil> = self.vergleich.profile.iter().filter(|(_, an)| *an).map(|(p, _)| p.clone()).collect();
        let text = if gewaehlt.len() == 1 { "1 Profil messen".into() } else { format!("{} Profile messen", gewaehlt.len()) };
        if hauptknopf(ui, !gewaehlt.is_empty(), symbol::START, &text).clicked() {
            v.starten(modell, gewaehlt, mit_aufgaben);
        }
        vorgang_zeile(ui, &v.vorgang);
        let dauer = if mit_aufgaben { "zwei bis zehn Minuten" } else { "eine Minute" };
        let mut text = format!("Dauert je Profil etwa {dauer}. Andere Programme warten solange auf ihre Antwort.");
        if z.laeuft {
            text += " Das geladene Modell macht dafür Platz und wird danach wieder geladen.";
        }
        hinweis(ui, text);
    }
}

/// Spalten hinter dem Namen, mit ihrer Breite
const SPALTEN: [(&str, f32); 6] =
    [("Kontext", 60.0), ("Liest", 60.0), ("Schreibt", 66.0), ("GPU", 68.0), ("RAM", 68.0), ("Aufgaben", 76.0)];
/// Platz fuer den Knopf am Ende der Zeile
const KNOPF: f32 = 36.0;

/// Je Profil eine Zeile; gibt das Profil zurueck, das geoeffnet werden soll
fn tabelle(ui: &mut egui::Ui, profile: &mut [(Profil, bool)], ergebnisse: &BTreeMap<String, Messwerte>) -> Option<String> {
    let abstand = ui.spacing().item_spacing.x;
    let rest = SPALTEN.iter().map(|(_, breite)| breite + abstand).sum::<f32>() + KNOPF + abstand;
    let name_breite = (ui.available_width() - rest).clamp(80.0, 260.0);
    let werte_breite = SPALTEN[1..].iter().map(|(_, breite)| breite + abstand).sum::<f32>() - abstand;
    // was von einer frueheren Einstellung stammt, zaehlt fuer das Beste nicht mit
    let gueltig: Vec<&Messwerte> = profile.iter().filter_map(|(p, _)| ergebnisse.get(&p.name).filter(|m| m.gilt_fuer(p))).collect();
    let bestes = |wert: fn(&Messwerte) -> f64| gueltig.iter().map(|m| wert(m)).fold(0.0, f64::max);
    let (liest, schreibt, mehrere) = (bestes(|m| m.lesen), bestes(|m| m.schreiben), gueltig.len() > 1);
    let loest = bestes(|m| m.aufgaben.as_ref().map_or(0.0, anteil));
    let mehrere_loesen = gueltig.iter().filter(|m| m.aufgaben.is_some()).count() > 1;

    ui.horizontal(|ui| {
        links(ui, name_breite, |ui| _ = hinweis(ui, "Profil"));
        SPALTEN.iter().for_each(|(kopf, breite)| _ = zelle(ui, *breite, RichText::new(*kopf).small().weak()));
    });
    let (mut oeffnen, mut veraltet) = (None, false);
    for (p, an) in profile {
        ui.horizontal(|ui| {
            links(ui, name_breite, |ui| _ = ui.checkbox(an, p.name.as_str()));
            zelle(ui, SPALTEN[0].1, RichText::new(format!("{}K", p.kontext / 1024)));
            let m =
                ergebnisse.get(&p.name).cloned().unwrap_or(Messwerte { fehler: Some("noch nicht gemessen".into()), ..Default::default() });
            if let Some(grund) = m.fehler {
                links(ui, werte_breite, |ui| {
                    ui.add_space(12.0);
                    hinweis(ui, grund);
                });
            } else {
                let alt = !m.gilt_fuer(p);
                veraltet |= alt;
                let text = |text: String, bestes: bool| match (alt, bestes && mehrere) {
                    (true, _) => RichText::new(text).weak(),
                    (_, true) => fett(text),
                    _ => RichText::new(text),
                };
                zelle(ui, SPALTEN[1].1, text(tempo(m.lesen), m.lesen == liest));
                zelle(ui, SPALTEN[2].1, text(tempo(m.schreiben), m.schreiben == schreibt));
                zelle(ui, SPALTEN[3].1, text(format!("{} GB", gb(m.gpu)), false));
                zelle(ui, SPALTEN[4].1, text(format!("{} GB", gb(m.ram)), false));
                match &m.aufgaben {
                    Some(a) => {
                        let bestes = mehrere_loesen && anteil(a) == loest;
                        zelle(ui, SPALTEN[5].1, text(format!("{} von {}", a.geschafft(), a.versucht), bestes)).on_hover_text(einzeln(a));
                    }
                    None => _ = zelle(ui, SPALTEN[5].1, RichText::new("–").weak()),
                }
            }
            if symbolknopf(ui, true, symbol::PFEIL_RECHTS, &format!("Profil „{}“ öffnen", p.name)).clicked() {
                oeffnen = Some(p.name.clone());
            }
        });
    }
    if veraltet {
        hinweis(ui, "Graue Werte sind von früher: Das Profil hat sich seitdem geändert.");
    }
    oeffnen
}

fn links(ui: &mut egui::Ui, breite: f32, inhalt: impl FnOnce(&mut egui::Ui)) {
    ui.allocate_ui_with_layout(Vec2::new(breite, ui.spacing().interact_size.y), Layout::left_to_right(Align::Center), |ui| {
        ui.set_min_width(breite);
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
        inhalt(ui);
    });
}

/// Rechtsbuendig, damit sich Zahlen vergleichen lassen
fn zelle(ui: &mut egui::Ui, breite: f32, text: RichText) -> egui::Response {
    let groesse = Vec2::new(breite, ui.spacing().interact_size.y);
    ui.allocate_ui_with_layout(groesse, Layout::right_to_left(Align::Center), |ui| ui.label(text)).inner
}

/// So viele Aufgaben hat das Profil geloest, von 0 bis 1
fn anteil(a: &Stand) -> f64 {
    a.geschafft() as f64 / a.versucht.max(1) as f64
}

/// Was misslungen ist, und wie lange eine Aufgabe dauert
fn einzeln(a: &Stand) -> String {
    let mal = |n: usize| if a.versucht > ALLE.len() { format!("{n}-mal ") } else { String::new() };
    let misslungen = a.misslungen.iter().map(|(name, (n, grund))| format!("{name}: {}{grund}", mal(*n)));
    let dauer = format!("Im Schnitt {} s je Aufgabe", tempo(a.sekunden / a.versucht.max(1) as f64));
    misslungen.chain([dauer]).collect::<Vec<_>>().join("\n")
}

/// 7.26 -> „7,3“, 1234.5 -> „1.235“
fn tempo(token_je_s: f64) -> String {
    if token_je_s < 100.0 { format!("{token_je_s:.1}").replace('.', ",") } else { tausender(token_je_s.round() as u64) }
}

#[cfg(test)]
mod tests {
    #[test]
    fn tempo_lesbar() {
        assert_eq!([7.26, 45.0, 99.94, 1234.5].map(super::tempo), ["7,3", "45,0", "99,9", "1.235"]);
    }
}
