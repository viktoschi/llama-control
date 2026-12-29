//! Modelle auf Hugging Face suchen, vor dem Laden ansehen und herunterladen; ein Abschnitt von „Modelle hinzufügen“.

use super::App;
use super::elemente::*;
use crate::huggingface::{self, Fassung, Projekt, Treffer};
use crate::konfig::{self, Modell};
use crate::modelldownload::Auftrag;
use crate::plan::{self, Eignung};
use crate::speicher::{Speicher, gb};
use crate::threads::Abfrage;
use crate::{startmodelle, zeit};
use eframe::egui::{self, Color32, RichText};
use std::path::Path;

#[derive(Default)]
pub struct Suche {
    text: String,
    treffer: Abfrage<Vec<Treffer>>,
    /// das geoeffnete Modell (anbieter/name) und was es davon gibt
    offen: Option<(String, Abfrage<Angebot>)>,
    ohne_bild: bool,
    /// warum „Herunterladen“ nicht ging
    fehler: Option<String>,
}

/// Was es von einem Modell gibt und wie es auf diesen PC passt
struct Angebot {
    projekt: Projekt,
    /// je Fassung, und ob es nur knapp reicht
    eignung: Vec<(Eignung, bool)>,
    empfohlen: Option<usize>,
    mit_grafikkarte: bool,
}

impl Angebot {
    fn holen(id: &str, speicher: &Speicher) -> Result<Angebot, String> {
        let projekt = huggingface::projekt(id)?;
        let eignung: Vec<_> = projekt.fassungen.iter().map(|f| plan::eignung(&f.analyse, speicher)).collect();
        let mit_grafikkarte = speicher.gpu_gesamt > 0.0;
        let empfohlen = huggingface::empfohlen(&projekt.fassungen, &eignung, mit_grafikkarte);
        Ok(Angebot { projekt, eignung, empfohlen, mit_grafikkarte })
    }

    /// Wie gut die Fassung passt, in Worten
    fn urteil(&self, nr: usize) -> (Ton, &'static str) {
        match self.eignung[nr] {
            (Eignung::Gpu, false) => (Ton::Gut, "passt ganz auf die Grafikkarte"),
            (Eignung::Gpu, true) => (Ton::Warnung, "passt nur knapp auf die Grafikkarte"),
            (Eignung::Geteilt, false) => (Ton::Gut, "passt, ein Teil liegt im Arbeitsspeicher"),
            (Eignung::Geteilt, true) => (Ton::Warnung, "passt nur knapp, ein Teil liegt im Arbeitsspeicher"),
            (Eignung::Cpu, _) if self.mit_grafikkarte => (Ton::Warnung, "läuft nur auf dem Prozessor, also langsam"),
            (Eignung::Cpu, _) => (Ton::Gut, "passt in den Arbeitsspeicher"),
            (Eignung::Nein, _) => (Ton::Aus, "zu groß für diesen PC"),
        }
    }

    fn auftrag(&self, nr: usize, mit_bild: bool, modelle: &[Modell]) -> Auftrag {
        let auftrag = self.projekt.auftrag(&self.projekt.fassungen[nr], mit_bild, &konfig::ablage_fuer_neue(modelle));
        Auftrag { nur_cpu: self.mit_grafikkarte && self.eignung[nr].0 == Eignung::Cpu, ..auftrag }
    }
}

/// Was angeklickt wurde
enum Klick {
    Suchen,
    Oeffnen(String),
    Zurueck,
    Laden(Auftrag),
}

/// Was beim Zeichnen gebraucht wird
struct Umfeld<'a> {
    modelle: &'a [Modell],
    /// Es laeuft noch kein Download
    frei: bool,
    speicher: Speicher,
}

impl App {
    pub(super) fn im_netz(&mut self, ui: &mut egui::Ui) {
        let z = self.z.lesen();
        let speicher = z.speicher.ohne_modell(z.modell_gpu, z.modell_ram).an_gewoehnlichen_tagen();
        let frei = self.bibliothek.download.stand().is_none();
        let s = &mut self.bibliothek.suche;
        s.abholen();
        let umfeld = Umfeld { modelle: &self.daten.modelle, frei, speicher };
        let klick = karte(ui, |ui| if s.offen.is_some() { s.modell(ui, &umfeld) } else { s.liste(ui, &umfeld) });
        if let Some(klick) = klick {
            s.fehler = None;
            match klick {
                Klick::Suchen => s.suchen(),
                Klick::Oeffnen(id) => s.oeffnen(id, speicher),
                Klick::Zurueck => s.offen = None,
                Klick::Laden(auftrag) => s.fehler = self.bibliothek.download.starten(auftrag).err(),
            }
        }
    }
}

impl Suche {
    pub fn suchen(&mut self) {
        let text = self.text.clone();
        self.treffer = Abfrage::starten(move || huggingface::suchen(&text));
    }

    pub fn oeffnen(&mut self, id: String, speicher: Speicher) {
        let gesucht = id.clone();
        self.offen = Some((id, Abfrage::starten(move || Angebot::holen(&gesucht, &speicher))));
    }

    fn abholen(&mut self) {
        self.treffer.abholen();
        if let Some((_, angebot)) = &mut self.offen {
            angebot.abholen();
        }
    }

    /// Fehlt noch eine Antwort?
    #[cfg(debug_assertions)]
    pub fn wartet(&self) -> bool {
        self.treffer.laeuft() || self.offen.as_ref().is_some_and(|(_, a)| a.laeuft())
    }

    // ------------------------------------------------------------ Suche

    /// Suchfeld, darunter die Ergebnisse; vor der ersten Suche kleine Modelle zum Ausprobieren
    fn liste(&mut self, ui: &mut egui::Ui, u: &Umfeld) -> Option<Klick> {
        titel(ui, "Modelle herunterladen");
        hinweis(ui, "Von Hugging Face, kostenlos und ohne Konto. Vor dem Laden siehst du, was auf deinen PC passt.");
        let mut klick = None;
        ui.horizontal(|ui| {
            let breite = (ui.available_width() - 180.0).min(460.0);
            let feld = textfeld(ui, &mut self.text, breite, "Name oder Link, etwa „gemma 4“");
            let eingabe = feld.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let leer = self.text.trim().is_empty();
            let text = if leer { "Beliebte zeigen" } else { "Suchen" };
            if knopf(ui, !self.treffer.laeuft(), Some(symbol::SUCHEN), text).clicked() || eingabe {
                klick = Some(Klick::Suchen);
            } else if feld.changed() && leer {
                self.treffer = Abfrage::Leer;
            }
        });
        self.fehler_zeigen(ui);
        match &self.treffer {
            Abfrage::Leer => klick = klick.or(kleine_modelle(ui, u)),
            Abfrage::Laeuft(_) => warten(ui, "Hugging Face wird durchsucht …"),
            Abfrage::Fertig(Err(e)) => _ = meldung(ui, Ton::Fehler, e),
            Abfrage::Fertig(Ok(alle)) if alle.is_empty() => {
                hinweis(ui, "Nichts gefunden. Versuch es mit weniger oder mit englischen Wörtern.");
            }
            Abfrage::Fertig(Ok(alle)) => {
                ui.add_space(4.0);
                ui.spacing_mut().item_spacing.y = 2.0;
                for t in alle {
                    if trefferzeile(ui, t, &u.speicher).clicked() {
                        klick = Some(Klick::Oeffnen(t.id.clone()));
                    }
                }
            }
        }
        klick
    }

    fn fehler_zeigen(&self, ui: &mut egui::Ui) {
        if let Some(e) = &self.fehler {
            meldung(ui, Ton::Fehler, e);
        }
    }

    // ------------------------------------------------------------ Ein Modell

    /// Das geoeffnete Modell: die Fassung, die am besten passt, und auf Wunsch alle anderen
    fn modell(&mut self, ui: &mut egui::Ui, u: &Umfeld) -> Option<Klick> {
        let (id, angebot) = self.offen.as_ref()?;
        let mut klick = None;
        ui.horizontal(|ui| {
            if symbolknopf(ui, true, symbol::PFEIL_LINKS, "Zurück zur Suche").clicked() {
                klick = Some(Klick::Zurueck);
            }
            let breite = ui.available_width() - 220.0;
            gekuerzt(ui, fett(huggingface::name(id)).size(17.0), breite);
            rechts(ui, |ui| ui.hyperlink_to("Auf Hugging Face ansehen", huggingface::seite(id)));
        });
        let a = match angebot {
            Abfrage::Fertig(Ok(a)) => a,
            Abfrage::Fertig(Err(e)) => {
                meldung(ui, Ton::Fehler, e);
                let nochmal = knopf(ui, true, Some(symbol::NEU_LADEN), "Noch einmal versuchen").clicked();
                return if nochmal { Some(Klick::Oeffnen(id.clone())) } else { klick };
            }
            _ => {
                warten(ui, "Prüft, was davon auf deinen PC passt …");
                return klick;
            }
        };
        merkmale(ui, &a.projekt);
        self.fehler_zeigen(ui);
        ui.add_space(8.0);
        match a.empfohlen {
            Some(nr) => {
                let f = &a.projekt.fassungen[nr];
                ui.horizontal(|ui| {
                    ui.label(fett(format!("{} · {} GB", f.name, gb(f.mib()))));
                    urteil(ui, a, nr);
                });
                if let Some(b) = &a.projekt.bildteil {
                    let mut mit = !self.ohne_bild;
                    ui.checkbox(&mut mit, format!("Bilder verstehen ({} GB zusätzlich)", gb(b.mib())));
                    self.ohne_bild = !mit;
                }
                if vorhanden(f, u.modelle) {
                    meldung(ui, Ton::Gut, "Steht schon in der Liste.");
                } else if hauptknopf(ui, u.frei, symbol::HERUNTERLADEN, "Herunterladen").on_disabled_hover_text(BELEGT).clicked() {
                    klick = Some(Klick::Laden(a.auftrag(nr, !self.ohne_bild, u.modelle)));
                }
            }
            None => _ = meldung(ui, Ton::Warnung, "Davon läuft keine Fassung gut auf diesem PC. Nimm besser ein kleineres Modell."),
        }
        let anzahl = a.projekt.fassungen.len().to_string();
        klappkarte_mit_id(ui, ("fassungen", id), "Alle Fassungen", &anzahl, a.empfohlen.is_none(), |ui| {
            if let Some(nr) = fassungen(ui, a, u) {
                klick = Some(Klick::Laden(a.auftrag(nr, !self.ohne_bild, u.modelle)));
            }
        });
        klick
    }
}

const BELEGT: &str = "Es läuft schon ein Download.";

fn warten(ui: &mut egui::Ui, text: &str) {
    ui.horizontal(|ui| {
        ui.spinner();
        hinweis(ui, text);
    });
}

/// Kleine Modelle zum Ausprobieren, solange sie noch nicht in der Liste stehen
fn kleine_modelle(ui: &mut egui::Ui, u: &Umfeld) -> Option<Klick> {
    let mut klick = None;
    let mut offen = startmodelle::ALLE.iter().filter(|m| !m.in_der_liste(u.modelle)).peekable();
    if offen.peek().is_some() {
        ui.add_space(4.0);
        hinweis(ui, "Oder zum Ausprobieren ein sehr kleines, prima zum Kennenlernen, aber lange nicht so klug wie große:");
    }
    for m in offen {
        ui.horizontal(|ui| {
            let name = format!("{} ({})", m.name, m.groesse_gb());
            if knopf(ui, u.frei, Some(symbol::HERUNTERLADEN), &name).on_disabled_hover_text(BELEGT).clicked() {
                klick = Some(Klick::Laden(m.auftrag()));
            }
            ui.add(egui::Label::new(RichText::new(m.erklaerung).small().weak()).wrap());
        });
    }
    klick
}

/// Ein Suchergebnis: links Name und Anbieter, rechts die Groesse; ganz anklickbar
fn trefferzeile(ui: &mut egui::Ui, t: &Treffer, s: &Speicher) -> egui::Response {
    let id = ui.make_persistent_id(("treffer", &t.id));
    let beruehrt = ui.ctx().read_response(id).is_some_and(|r| r.hovered());
    let flaeche = if beruehrt { farben(ui).karte } else { Color32::TRANSPARENT };
    let rahmen = egui::Frame::new().fill(flaeche).corner_radius(8).inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.style_mut().interaction.selectable_labels = false;
        textzeile(ui, |ui| {
            rechts(ui, |ui| {
                hinweis(ui, groesse(t, s));
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::Label::new(t.name()).truncate());
                });
            });
        });
        hinweis(ui, format!("{} · {} Downloads · {}", t.anbieter(), kurzzahl(t.downloads), zeit::deutsch(&t.stand)));
    });
    let r = ui.interact(rahmen.response.rect, id, egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, t.name()));
    r
}

fn groesse(t: &Treffer, s: &Speicher) -> String {
    if t.gesperrt {
        return "nur mit Konto".into();
    }
    let Some(mib) = t.mib else { return String::new() };
    // Selbst stark verkleinert hat es noch mehr als die Haelfte davon
    let passt = mib * 0.6 < s.gpu_frei + s.ram_frei;
    let gb = if mib < 10_240.0 { gb(mib) } else { format!("{:.0}", mib / 1024.0) };
    if passt { format!("etwa {gb} GB") } else { format!("etwa {gb} GB, zu groß für diesen PC") }
}

/// Anbieter, Lizenz und was das Modell kann
fn merkmale(ui: &mut egui::Ui, p: &Projekt) {
    let a = &p.fassungen[0].analyse;
    let mut teile = vec![p.anbieter().to_string()];
    if !p.lizenz.is_empty() {
        teile.push(format!("Lizenz {}", p.lizenz));
    }
    if a.kontext_max > 0 {
        teile.push(format!("Kontext bis {}K", a.kontext_max / 1024));
    }
    for (kann, was) in
        [(p.bildteil.is_some(), "versteht Bilder"), (a.faehigkeiten.denken, "denkt nach"), (a.faehigkeiten.werkzeuge, "kann Werkzeuge")]
    {
        if kann {
            teile.push(was.into());
        }
    }
    hinweis(ui, teile.join(" · "));
    if p.llama_zu_alt {
        meldung(ui, Ton::Warnung, "Dein llama.cpp kennt diese Bauart noch nicht. Hol dir vor dem Start das Update unter „Einstellungen“.");
    }
}

fn urteil(ui: &mut egui::Ui, a: &Angebot, nr: usize) {
    let (ton, text) = a.urteil(nr);
    punkt(ui, ton);
    hinweis(ui, text);
}

/// Alle Fassungen als Tabelle; gibt die angeklickte zurueck
fn fassungen(ui: &mut egui::Ui, a: &Angebot, u: &Umfeld) -> Option<usize> {
    let mut wahl = None;
    egui::Grid::new("fassungen").num_columns(4).spacing([24.0, 4.0]).min_row_height(32.0).show(ui, |ui| {
        for (nr, f) in a.projekt.fassungen.iter().enumerate() {
            gekuerzt(ui, RichText::new(&f.name), 220.0).on_hover_text(&f.name);
            ui.label(format!("{} GB", gb(f.mib())));
            ui.horizontal(|ui| {
                urteil(ui, a, nr);
                if huggingface::stark_verkleinert(f) {
                    hinweis(ui, "· stark verkleinert, ungenau");
                }
            });
            if vorhanden(f, u.modelle) {
                meldung(ui, Ton::Gut, "in der Liste");
            } else if symbolknopf(ui, u.frei, symbol::HERUNTERLADEN, &format!("{} herunterladen", f.name)).clicked() {
                wahl = Some(nr);
            }
            ui.end_row();
        }
    });
    wahl
}

/// Steht diese Fassung schon in der Liste?
fn vorhanden(f: &Fassung, modelle: &[Modell]) -> bool {
    modelle.iter().filter_map(|m| Path::new(&m.datei).file_name()).any(|name| name.eq_ignore_ascii_case(f.datei()))
}
