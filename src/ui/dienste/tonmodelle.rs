//! Die Modelle von audio.cpp nach ihrem Zweck. Rechts in jeder Zeile steht der Knopf, der gerade dran ist: Herunterladen,
//! Abbrechen, Laden oder Entladen. Unter einer geladenen Stimme laesst sich waehlen, wer vorliest.

use super::Dienste;
use crate::audio::{self, Tonart, Tonmodell, VORSCHLAEGE, Vorschlag};
use crate::konfig::{self, Einstellungen};
use crate::litellm;
use crate::ui::elemente::*;
use crate::ui::hilfe;
use crate::vorgang::Stand;
use eframe::egui;
use std::time::Duration;

/// Wofuer die Modelle da sind. Fuer Werkzeuge schlagen wir nichts vor, die Gruppe erscheint erst mit einem Modell darin.
const GRUPPEN: [(Tonart, &str, &str); 4] = [
    (Tonart::Stimme, symbol::LAUTSPRECHER, "Vorlesen"),
    (Tonart::Diktat, symbol::MIKROFON, "Mitschreiben"),
    (Tonart::Musik, symbol::NOTE, "Musik"),
    (Tonart::Werkzeug, symbol::WERKZEUG, "Werkzeuge"),
];

/// So breit sind die Knoepfe rechts
const KNOPF: f32 = 152.0;

/// Eine Zeile: vorgeschlagen, auf diesem PC oder beides
#[derive(Clone, Copy)]
struct Eintrag<'a> {
    vorschlag: Option<&'static Vorschlag>,
    da: Option<&'a Tonmodell>,
}

impl<'a> Eintrag<'a> {
    fn id(self) -> &'a str {
        self.da.map(|m| m.id.as_str()).or(self.vorschlag.map(|v| v.id)).unwrap_or_default()
    }

    fn name(self) -> &'a str {
        self.da.map(|m| m.name.as_str()).or(self.vorschlag.map(|v| v.name)).unwrap_or_default()
    }

    fn zweck(self) -> String {
        self.vorschlag.map_or_else(|| self.da.map(|m| sprachen(&m.sprachen)).unwrap_or_default(), |v| v.zweck.into())
    }

    fn groesse(self) -> String {
        let gb = self.da.map(|m| m.groesse as f64 / 1e9).or(self.vorschlag.map(|v| v.gb)).unwrap_or_default();
        if gb < 1.0 { format!("{:.0} MB", gb * 1000.0) } else { format!("{gb:.1} GB").replace('.', ",") }
    }

    /// Steht da, wenn man auf den Namen zeigt
    fn auskunft(self) -> Option<String> {
        let lizenz = self.vorschlag.map(|v| format!("Lizenz: {}", v.lizenz));
        let erreichbar = self.da.filter(|m| m.art.litellm().is_some());
        let namen = erreichbar.map(|m| format!("Für andere Programme: über die Weiche „{}“, in LiteLLM „{}“", m.id, litellm::name_ton(m)));
        let zeilen: Vec<String> = [namen, lizenz].into_iter().flatten().collect();
        (!zeilen.is_empty()).then(|| zeilen.join("\n"))
    }
}

#[derive(Clone, Copy)]
enum Schritt {
    Herunterladen,
    Abbrechen,
    Laden,
    Entladen,
}

impl Schritt {
    /// Symbol, Beschriftung und was beim Zeigen darauf steht
    fn texte(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Schritt::Herunterladen => (symbol::HERUNTERLADEN, "Herunterladen", ""),
            Schritt::Abbrechen => (symbol::SCHLIESSEN, "Abbrechen", ""),
            Schritt::Laden => (
                symbol::START,
                "Laden",
                "Schon jetzt in den Speicher laden, sonst geschieht es bei der ersten Anfrage. Reicht der Platz nicht, wird das Sprachmodell dafür entladen.",
            ),
            Schritt::Entladen => (symbol::STOPP, "Entladen", "Macht den Speicher frei. Die nächste Anfrage lädt es wieder."),
        }
    }
}

impl Dienste {
    /// Je Zweck ein Abschnitt: erst was da ist, danach was sich noch lohnt
    pub(super) fn tonmodelle(&self, ui: &mut egui::Ui, einst: &mut Einstellungen) {
        let alle = audio::alle();
        for (art, zeichen, name) in GRUPPEN {
            let da = |id: &str| alle.iter().find(|m| m.id == id);
            let vorschlaege = VORSCHLAEGE.iter().filter(|v| v.art == art).map(|v| Eintrag { vorschlag: Some(v), da: da(v.id) });
            let weitere = alle.iter().filter(|m| m.art == art && !VORSCHLAEGE.iter().any(|v| v.id == m.id));
            let mut zeilen: Vec<Eintrag> = vorschlaege.chain(weitere.map(|m| Eintrag { vorschlag: None, da: Some(m) })).collect();
            if zeilen.is_empty() {
                continue;
            }
            zeilen.sort_by_key(|e| e.da.is_none());
            abschnitt(ui, zeichen, name, |ui| {
                ui.spacing_mut().item_spacing.y = 12.0;
                for e in zeilen {
                    self.modellzeile(ui, e, einst);
                }
            });
        }
    }

    /// Links der Name und was gerade geschieht, rechts Groesse und Knopf; alle Zeilen fluchten. Unter der Maus hebt sich die
    /// Zeile ab, damit das Auge den Weg nach rechts findet.
    fn modellzeile(&self, ui: &mut egui::Ui, e: Eintrag, einst: &mut Einstellungen) {
        let geladen = self.audio.geladen().filter(|g| g.id == e.id());
        let arbeiten = self.audio.arbeit_an(e.id());
        let laedt = arbeiten.0.as_ref().filter(|d| d.arbeit.is_some());
        let schritt = match e.da {
            None if laedt.is_some() => Schritt::Abbrechen,
            None => Schritt::Herunterladen,
            Some(_) if geladen.is_some() => Schritt::Entladen,
            Some(_) => Schritt::Laden,
        };
        let groesse = match laedt.and_then(|d| d.fortschritt) {
            Some((fertig, gesamt)) if gesamt > 0 => format!("{} von {} MB", fertig / 1_048_576, gesamt / 1_048_576),
            _ => e.groesse(),
        };

        let grund = ui.painter().add(egui::Shape::Noop);
        let zeile = ui.vertical(|ui| {
            let geklickt = ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.set_width((ui.available_width() - KNOPF - 130.0).max(200.0));
                    beschreibung(ui, e, geladen.is_some(), &arbeiten);
                });
                rechts(ui, |ui| {
                    let geklickt = self.schrittknopf(ui, schritt, e.name());
                    hinweis(ui, groesse);
                    geklickt
                })
            });
            if let (Some(m), Some(g)) = (e.da, &geladen) {
                self.stimmwahl(ui, m, &g.stimmen, einst);
            }
            geklickt.inner
        });
        let mut flaeche = zeile.response.rect.expand2(egui::vec2(0.0, 6.0));
        flaeche.min.x -= 12.0;
        if ui.rect_contains_pointer(flaeche) {
            ui.painter().set(grund, egui::Shape::rect_filled(flaeche, 8.0, farben(ui).karte));
        }
        if zeile.inner {
            self.ausfuehren(schritt, e);
        }
    }

    fn schrittknopf(&self, ui: &mut egui::Ui, schritt: Schritt, modell: &str) -> bool {
        let an = match schritt {
            Schritt::Abbrechen => true,
            Schritt::Herunterladen => self.audio.vorgang.frei(),
            Schritt::Laden | Schritt::Entladen => self.audio.bedienung.frei(),
        };
        let (zeichen, text, hilfe) = schritt.texte();
        let name = match schritt {
            Schritt::Abbrechen => format!("Download von {modell} abbrechen"),
            _ => format!("{modell} {}", text.to_lowercase()),
        };
        let r = listenknopf(ui, an, zeichen, text, &name, KNOPF);
        if hilfe.is_empty() { r.clicked() } else { r.on_hover_text(hilfe).clicked() }
    }

    fn ausfuehren(&self, schritt: Schritt, e: Eintrag) {
        match (schritt, e.vorschlag, e.da) {
            (Schritt::Herunterladen, Some(v), _) => self.audio.herunterladen(v),
            (Schritt::Abbrechen, ..) => audio::download_abbrechen(),
            (Schritt::Laden, _, Some(m)) => self.audio.laden(m),
            (Schritt::Entladen, ..) => self.audio.entladen(e.id()),
            _ => {}
        }
    }

    /// Wer vorliest; das gilt auch fuer Programme, die keine Stimme nennen
    fn stimmwahl(&self, ui: &mut egui::Ui, m: &Tonmodell, stimmen: &[String], einst: &mut Einstellungen) {
        let gewaehlt = einst.stimmen.get(&m.id).map(String::as_str);
        let Some(mut stimme) = audio::stimme_waehlen(stimmen, gewaehlt).map(String::from) else { return };
        ui.horizontal(|ui| {
            hinweis(ui, "Stimme");
            let (anzeige, wahl) = (stimmname(&stimme), stimmen.iter().map(|s| (s.clone(), stimmname(s))));
            if klappliste(ui, ("stimme", &m.id), 200.0, &mut stimme, &anzeige, wahl) {
                *einst = konfig::einstellungen_aendern(|e| _ = e.stimmen.insert(m.id.clone(), stimme.clone()));
            }
            if knopf(ui, self.audio.bedienung.frei(), Some(symbol::LAUTSPRECHER), "Anhören").clicked() {
                self.audio.anhoeren(m, stimme);
            }
            hilfe::info(ui, "Stimme");
        });
    }
}

/// Name, darunter was gerade geschieht oder wofuer das Modell gut ist. `arbeiten` sind Download und Bedienung.
fn beschreibung(ui: &mut egui::Ui, e: Eintrag, geladen: bool, arbeiten: &(Option<Stand>, Option<Stand>)) {
    ui.spacing_mut().item_spacing.y = 2.0;
    textzeile(ui, |ui| {
        let name = ui.label(e.name());
        if let Some(auskunft) = e.auskunft() {
            name.on_hover_text(auskunft);
        }
        if geladen {
            punkt(ui, Ton::Gut);
            hinweis(ui, "geladen");
        }
    });
    let staende = || [&arbeiten.0, &arbeiten.1].into_iter().flatten();
    match staende().find(|s| s.arbeit.is_some()) {
        Some(Stand { fortschritt: Some((fertig, gesamt)), .. }) if *gesamt > 0 => fortschritt(ui, *fertig as f64 / *gesamt as f64),
        Some(s) => _ = hinweis(ui, s.arbeit.as_deref().unwrap_or_default()),
        None => _ = hinweis(ui, e.zweck()),
    }
    if staende().any(|s| s.arbeit.is_some()) {
        ui.ctx().request_repaint_after(Duration::from_millis(200));
    }
    for fehler in staende().filter_map(|s| s.ergebnis.as_ref()?.as_ref().err()) {
        meldung(ui, Ton::Fehler, fehler);
    }
}

/// So hoch wie die Zeile, die sonst hier steht
fn fortschritt(ui: &mut egui::Ui, anteil: f64) {
    ui.allocate_ui(egui::vec2(ui.available_width(), 20.0), |ui| {
        ui.set_min_height(20.0);
        ui.add_space(8.0);
        fortschrittsbalken(ui, anteil as f32, 480.0);
    });
}

fn sprachen(kuerzel: &[String]) -> String {
    let deutsch = kuerzel.iter().any(|k| k == "de");
    match kuerzel.len() {
        0 => String::new(),
        1 if deutsch => "Nur Deutsch".into(),
        1 => format!("Nur eine Sprache ({})", kuerzel[0]),
        n => format!("{n} Sprachen, {}", if deutsch { "auch Deutsch" } else { "ohne Deutsch" }),
    }
}

/// „Caro Davy“ statt „caro_davy“, „Beispiel 3 (Frau)“ statt „demo_3_woman“
fn stimmname(stimme: &str) -> String {
    if let Some((nr, wer)) = stimme.strip_prefix("demo_").and_then(|rest| rest.split_once('_')) {
        let wer = match wer {
            "man" => " (Mann)",
            "woman" => " (Frau)",
            _ => "",
        };
        return format!("Beispiel {}{wer}", nr.trim_start_matches('0'));
    }
    let gross = |wort: &str| wort[..1].to_uppercase() + &wort[1..];
    let worte = stimme.split('_').filter(|w| !w.is_empty());
    worte.map(|w| if w.is_char_boundary(1) { gross(w) } else { w.into() }).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn namen_der_stimmen() {
        for (stimme, name) in [("vera", "Vera"), ("caro_davy", "Caro Davy"), ("F4", "F4"), ("élise", "élise"), ("_", "")] {
            assert_eq!(stimmname(stimme), name);
        }
        assert_eq!((stimmname("demo_01_man"), stimmname("demo_3_woman")), ("Beispiel 1 (Mann)".into(), "Beispiel 3 (Frau)".into()));
    }
}
