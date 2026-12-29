//! Das Fenster des Schnellchats, ein eigener Prozess: erst nur ein Eingabefeld, mit der ersten Frage waechst es.
//! Wann es auf- und zugeht, sagt Llama Control ueber die Eingabe (`crate::schnellchat`).

use super::elemente::*;
use super::{formatiert, stil};
use crate::gespraech::{self, Gespraech, Lage, Modellstand, Schritt, Stand};
use crate::threads::Abfrage;
use crate::{fenster, konfig};
use eframe::egui::{self, Align, Key, Layout, Sense, Vec2, ViewportCommand};
use std::io::BufRead;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

const TITEL: &str = "Schnellchat";
const BREITE: f32 = 640.0;
/// Hoehe mit einem Gespraech
const HOEHE: f32 = 600.0;
/// So lange bleibt das Gespraech, wenn das Fenster zu ist; danach endet auch der Prozess
const RUHE: Duration = Duration::from_secs(600);

/// eframe zeigt das Fenster nach dem ersten Bild immer, daher liegt es bis zum ersten Wink ausserhalb
pub(super) fn ansicht() -> egui::ViewportBuilder {
    egui::ViewportBuilder::default()
        .with_title(TITEL)
        .with_inner_size([BREITE, 100.0])
        .with_min_inner_size([420.0, 60.0])
        .with_position([-32000.0, -32000.0])
        .with_decorations(false)
        .with_always_on_top()
        .with_taskbar(false)
        .with_active(false)
}

pub fn oeffnen() -> eframe::Result {
    let e = konfig::einstellungen_laden();
    let erzeugen = move |cc: &eframe::CreationContext| {
        stil::schriften_laden(&cc.egui_ctx);
        stil::anwenden(&cc.egui_ctx, e.dunkel);
        let (tx, winke) = channel();
        let ctx = cc.egui_ctx.clone();
        std::thread::spawn(move || {
            for _ in std::io::stdin().lock().lines().map_while(Result::ok) {
                let _ = tx.send(());
                ctx.request_repaint();
            }
            std::process::exit(0); // Llama Control ist beendet
        });
        let ctx = cc.egui_ctx.clone();
        // hoechstens 25 Bilder je Sekunde, die Grafikkarte hat gerade anderes zu tun
        let melden = move || ctx.request_repaint_after(Duration::from_millis(40));
        Schnellchat::neu(winke, Gespraech::neu(e.weiche_port, melden), gespraech::modellstand)
    };
    let optionen = eframe::NativeOptions { viewport: ansicht(), ..Default::default() };
    eframe::run_native(TITEL, optionen, Box::new(|cc| Ok(Box::new(erzeugen(cc)))))
}

pub struct Schnellchat {
    winke: Receiver<()>,
    pub(super) gespraech: Gespraech,
    /// fragt nach, welches Modell antworten wird
    pub(super) nachsehen: fn() -> Result<Modellstand, String>,
    modell: Option<Result<Modellstand, String>>,
    modell_abfrage: Abfrage<Modellstand>,
    modell_zeit: Option<Instant>,
    pub(super) eingabe: String,
    denken: bool,
    /// das Eingabefeld soll beim naechsten Bild die Tasten bekommen
    fokus: bool,
    /// gross genug fuer ein Gespraech
    gross: bool,
    kopiert: Option<Instant>,
    /// Hatte es seit dem Aufgehen schon einmal die Tasten?
    war_vorn: bool,
    /// None = offen
    zu_seit: Option<Instant>,
    bilder: u8,
}

impl eframe::App for Schnellchat {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // vor dem ersten Bild waere das Fenster noch weiss
        if self.bilder < 3 {
            self.bilder += 1;
            if self.bilder == 3 {
                fenster::nebenfenster(TITEL);
            }
            return ctx.request_repaint();
        }
        while self.winke.try_recv().is_ok() {
            self.auf_oder_zu(ctx);
        }
        match self.zu_seit {
            Some(seit) if seit.elapsed() > RUHE && self.gespraech.stand().schritt.is_none() => std::process::exit(0),
            Some(_) => ctx.request_repaint_after(Duration::from_secs(60)),
            None => {}
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.zeichnen(ui);
    }
}

impl Schnellchat {
    pub fn neu(winke: Receiver<()>, gespraech: Gespraech, nachsehen: fn() -> Result<Modellstand, String>) -> Schnellchat {
        Schnellchat {
            winke,
            gespraech,
            nachsehen,
            modell: None,
            modell_abfrage: Abfrage::Leer,
            modell_zeit: None,
            eingabe: String::new(),
            denken: false,
            fokus: true,
            gross: false,
            kopiert: None,
            war_vorn: false,
            zu_seit: Some(Instant::now()),
            bilder: 0,
        }
    }

    fn auf_oder_zu(&mut self, ctx: &egui::Context) {
        if self.zu_seit.is_none() && fenster::vorn(TITEL) {
            return self.zumachen();
        }
        stil::anwenden(ctx, konfig::einstellungen_laden().dunkel);
        fenster::zur_maus(TITEL);
        fenster::nach_vorn(TITEL);
        (self.fokus, self.war_vorn, self.zu_seit, self.modell_zeit) = (true, false, None, None);
    }

    fn zumachen(&mut self) {
        fenster::zeigen(TITEL, false);
        self.zu_seit = Some(Instant::now());
    }

    // ------------------------------------------------------------ Zeichnen

    pub fn zeichnen(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.modell_beobachten(&ctx);
        if let Some(frage) = self.gespraech.zurueck()
            && self.eingabe.is_empty()
        {
            self.eingabe = frage;
        }
        let stand = self.gespraech.stand();
        let leer = stand.verlauf.is_empty() && stand.fehler.is_none();
        let vorn = ctx.input(|i| i.focused);
        self.war_vorn |= vorn;
        // ein leeres Eingabefeld geht von selbst zu, wenn man woanders hinklickt
        let verlassen = self.war_vorn && !vorn && leer && self.eingabe.is_empty();
        if ctx.input(|i| i.key_pressed(Key::Escape)) || verlassen {
            self.zumachen();
        }

        // Rahmen und Titelleiste fehlen: Jede freie Stelle verschiebt das Fenster
        let ganz = ui.max_rect();
        if ui.interact(ganz, ui.scope_id().with("schieben"), Sense::drag()).drag_started() {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }
        let grund = farben(ui).grund;
        let rahmen = |oben: i8| {
            let rand = egui::Margin { left: 16, right: 16, top: oben, bottom: 12 };
            egui::Frame::new().fill(grund).inner_margin(rand)
        };
        let rahmen_unten = rahmen(if leer { 16 } else { 4 });
        let unten = egui::Panel::bottom("eingabe").show_separator_line(false).frame(rahmen_unten).show(ui, |ui| {
            self.eingabefeld(ui, &stand);
            self.fussleiste(ui, &stand, leer);
            // so hoch ist es wirklich, auch wenn das Fenster noch zu klein dafuer ist
            ui.min_rect().height()
        });
        if !leer {
            egui::CentralPanel::default().frame(rahmen(16)).show(ui, |ui| self.verlauf(ui, &stand));
        }
        self.groesse(&ctx, ganz, unten.inner + rahmen_unten.total_margin().sum().y, leer);
        if !leer {
            groesser_ziehen(ui, ganz);
        }
    }

    /// Ohne Gespraech so hoch wie das Eingabefeld, sonst wie zuletzt gezogen
    fn groesse(&mut self, ctx: &egui::Context, ganz: egui::Rect, eingabe: f32, leer: bool) {
        let hoehe = if leer {
            eingabe
        } else if !self.gross {
            let bildschirm = ctx.input(|i| i.viewport().monitor_size).map_or(HOEHE, |m| m.y * 0.66);
            HOEHE.min(bildschirm)
        } else {
            return;
        };
        self.gross = !leer;
        if (ganz.height() - hoehe).abs() > 1.0 {
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(Vec2::new(ganz.width(), hoehe)));
        }
    }

    fn eingabefeld(&mut self, ui: &mut egui::Ui, stand: &Stand) {
        let umschalt = egui::KeyboardShortcut::new(egui::Modifiers::SHIFT, Key::Enter);
        ui.horizontal(|ui| {
            let feld = egui::TextEdit::multiline(&mut self.eingabe).desired_rows(1).return_key(umschalt).hint_text("Frag etwas …");
            let feld = feld.desired_width(ui.available_width() - 44.0).margin(egui::Margin::symmetric(12, 9));
            let r = ui.vertical(|ui| egui::ScrollArea::vertical().max_height(160.0).show(ui, |ui| ui.add(feld)).inner).inner;
            if std::mem::take(&mut self.fokus) {
                r.request_focus();
            }
            let enter = r.has_focus() && ui.input(|i| i.key_pressed(Key::Enter) && !i.modifiers.shift);
            if stand.schritt.is_some() {
                if symbolknopf(ui, true, symbol::STOPP, "Antwort abbrechen").clicked() {
                    self.gespraech.anhalten();
                    self.fokus = true;
                }
                return;
            }
            let modell = self.modell.as_ref().and_then(|m| m.as_ref().ok());
            let an = !self.eingabe.trim().is_empty() && modell.is_some();
            let akzent = farben(ui).akzent;
            let geklickt = symbolknopf_farbig(ui, an, symbol::SENDEN, "Senden", akzent).clicked();
            if let Some(modell) = modell.filter(|_| an && (geklickt || enter)) {
                self.gespraech.fragen(&modell.id, &std::mem::take(&mut self.eingabe), self.denken && modell.denkt);
                self.fokus = true;
                ui.ctx().request_repaint();
            }
        });
    }

    /// Welches Modell antwortet, und kleine Knoepfe
    fn fussleiste(&mut self, ui: &mut egui::Ui, stand: &Stand, leer: bool) {
        ui.horizontal(|ui| {
            match &self.modell {
                Some(Ok(m)) => {
                    let (ton, zusatz) = match m.lage {
                        Lage::Bereit => (Ton::Gut, String::new()),
                        Lage::Laedt(prozent) => (Ton::Warnung, format!(" lädt, {prozent} %")),
                        Lage::Aus => (Ton::Aus, ", lädt bei der ersten Frage".into()),
                    };
                    punkt(ui, ton);
                    // rechts stehen noch bis zu drei Knoepfe
                    let platz = ui.available_width() - if m.denkt { 256.0 } else { 108.0 };
                    gekuerzt(ui, egui::RichText::new(format!("{}{zusatz}", m.name)).small().weak(), platz);
                    if m.denkt {
                        ui.add_space(12.0);
                        let text = egui::RichText::new("nachdenken").small().weak();
                        ui.checkbox(&mut self.denken, text).on_hover_text("dauert länger, hilft bei kniffligen Fragen");
                    }
                }
                Some(Err(grund)) => {
                    punkt(ui, Ton::Fehler);
                    hinweis(ui, grund);
                }
                None => {}
            }
            rechts(ui, |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                if symbolknopf(ui, true, symbol::SCHLIESSEN, "Schließen (Esc)").clicked() {
                    self.zumachen();
                }
                if leer {
                    return;
                }
                if symbolknopf(ui, true, symbol::PLUS, "Neues Gespräch").clicked() {
                    self.gespraech.vergessen();
                    self.fokus = true;
                }
                let Some(antwort) = stand.verlauf.iter().rfind(|n| n.vom_modell) else { return };
                let kuerzlich = self.kopiert.is_some_and(|t| t.elapsed() < Duration::from_secs(2));
                let zeichen = if kuerzlich { symbol::HAKEN } else { symbol::KOPIEREN };
                if symbolknopf(ui, true, zeichen, "Letzte Antwort kopieren").clicked() {
                    ui.ctx().copy_text(antwort.text.clone());
                    self.kopiert = Some(Instant::now());
                }
            });
        });
    }

    fn verlauf(&self, ui: &mut egui::Ui, stand: &Stand) {
        egui::ScrollArea::vertical().stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
            for (i, n) in stand.verlauf.iter().enumerate() {
                ui.push_id(i, |ui| if n.vom_modell { formatiert::zeigen(ui, &n.text) } else { frage(ui, &n.text) });
                ui.add_space(8.0);
            }
            let laedt = self.modell.as_ref().and_then(|m| m.as_ref().ok()).is_some_and(|m| m.lage != Lage::Bereit);
            let text = match stand.schritt {
                Some(Schritt::Wartet) if laedt => "Das Modell wird geladen …",
                Some(Schritt::Wartet) => "liest …",
                Some(Schritt::Denkt) => "denkt nach …",
                Some(Schritt::Schreibt) | None => "",
            };
            if !text.is_empty() {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(16.0));
                    hinweis(ui, text);
                });
            }
            if let Some(grund) = &stand.fehler {
                meldung(ui, Ton::Fehler, grund);
            }
        });
    }

    /// Jede Sekunde nachsehen, welches Modell antworten wird
    fn modell_beobachten(&mut self, ctx: &egui::Context) {
        const TAKT: Duration = Duration::from_secs(1);
        self.modell_abfrage.abholen();
        match std::mem::take(&mut self.modell_abfrage) {
            Abfrage::Fertig(stand) => self.modell = Some(stand),
            noch => self.modell_abfrage = noch,
        }
        if !self.modell_abfrage.laeuft() && self.modell_zeit.is_none_or(|t| t.elapsed() >= TAKT) {
            self.modell_zeit = Some(Instant::now());
            self.modell_abfrage = Abfrage::starten(self.nachsehen);
        }
        ctx.request_repaint_after(if self.modell.is_none() { Duration::from_millis(50) } else { TAKT });
    }
}

/// Eigene Frage: rechts, in einer Flaeche
fn frage(ui: &mut egui::Ui, text: &str) {
    let schrift = egui::TextStyle::Body.resolve(ui.style());
    let galley = ui.painter().layout(text.into(), schrift, farben(ui).text, ui.available_width() * 0.8);
    ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
        let flaeche = egui::Frame::new().fill(farben(ui).erhoben).corner_radius(10).inner_margin(egui::Margin::symmetric(12, 8));
        flaeche.show(ui, |ui| ui.label(galley));
    });
}

/// An der Ecke unten rechts laesst sich die Groesse ziehen
fn groesser_ziehen(ui: &mut egui::Ui, ganz: egui::Rect) {
    let ecke = egui::Rect::from_min_max(ganz.max - Vec2::splat(14.0), ganz.max);
    let r = ui.interact(ecke, ui.scope_id().with("ziehen"), Sense::drag()).on_hover_cursor(egui::CursorIcon::ResizeNwSe);
    if r.drag_started() {
        ui.ctx().send_viewport_cmd(ViewportCommand::BeginResize(egui::ResizeDirection::SouthEast));
    }
    let strich = egui::Stroke::new(1.0, farben(ui).text_leise);
    for i in [5.0, 9.0] {
        ui.painter().line_segment([ganz.max - Vec2::new(i, 3.0), ganz.max - Vec2::new(3.0, i)], strich);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Event;

    /// Das Fenster ohne Fenster: zeichnet, und merkt sich Groesse und Texte
    struct Probe {
        ctx: egui::Context,
        chat: Schnellchat,
        groesse: Vec2,
        texte: Vec<String>,
        kopiert: String,
    }

    impl Probe {
        fn bild(&mut self, events: Vec<Event>) {
            let screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, self.groesse));
            let eingabe = egui::RawInput { screen_rect, events, ..Default::default() };
            let mut aus = self.ctx.run_ui(eingabe, |ui| self.chat.zeichnen(ui));
            aus.textures_delta.clear();
            for befehl in &aus.viewport_output[&egui::ViewportId::ROOT].commands {
                if let ViewportCommand::InnerSize(g) = befehl {
                    self.groesse = *g;
                }
            }
            for befehl in &aus.platform_output.commands {
                if let egui::OutputCommand::CopyText(text) = befehl {
                    self.kopiert.clone_from(text);
                }
            }
            let knoten = aus.platform_output.accesskit_update.unwrap().nodes;
            self.texte = knoten.iter().filter_map(|(_, k)| k.label().or(k.value())).map(String::from).collect();
        }

        /// zeichnet weiter, bis es so ist
        fn bis(&mut self, was: &str, bedingung: impl Fn(&Probe) -> bool) {
            let beginn = Instant::now();
            while !bedingung(self) {
                assert!(beginn.elapsed() < Duration::from_secs(10), "{was}: {:?}", self.texte);
                std::thread::sleep(Duration::from_millis(10));
                self.bild(Vec::new());
            }
        }

        fn taste(&mut self, key: Key, modifiers: egui::Modifiers) {
            let taste = |pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
            self.bild(vec![Event::ModifiersChanged(modifiers), taste(true)]);
            self.bild(vec![taste(false), Event::ModifiersChanged(egui::Modifiers::NONE)]);
        }

        fn zeigt(&self, text: &str) -> bool {
            self.texte.iter().any(|t| t.contains(text))
        }
    }

    #[test]
    fn fragen_mit_der_tastatur() {
        let (port, gefragt) = gespraech::tests::nachgebaut();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        stil::schriften_laden(&ctx);
        stil::anwenden(&ctx, true);
        let modell = || Ok(Modellstand { id: "m".into(), name: "Testmodell".into(), denkt: true, lage: Lage::Aus });
        let chat = Schnellchat::neu(channel().1, Gespraech::neu(port, || {}), modell);
        let mut p = Probe { ctx, chat, groesse: Vec2::new(BREITE, 100.0), texte: Vec::new(), kopiert: String::new() };
        p.bis("das Modell steht da", |p| p.zeigt("Testmodell, lädt bei der ersten Frage"));
        p.bild(Vec::new());
        let klein = p.groesse.y;
        assert!((100.0..125.0).contains(&klein) && !p.zeigt("Neues Gespräch"), "am Anfang nur das Eingabefeld: {klein}");

        // Umschalt + Enter macht eine neue Zeile, Enter allein schickt ab; ohne Text passiert nichts
        p.taste(Key::Enter, egui::Modifiers::NONE);
        assert!(p.chat.gespraech.stand().verlauf.is_empty());
        p.bild(vec![Event::Text("Hallo".into())]);
        p.taste(Key::Enter, egui::Modifiers::SHIFT);
        p.bild(vec![Event::Text("Welt".into())]);
        p.bild(Vec::new());
        assert!(p.groesse.y > klein + 10.0, "waechst mit den Zeilen");
        p.taste(Key::Enter, egui::Modifiers::NONE);
        p.bis("die Antwort ist da", |p| p.zeigt("Du sagst: Hallo"));
        p.bis("fertig", |p| p.chat.gespraech.stand().schritt.is_none());
        assert_eq!(crate::threads::sperren(&gefragt)[0]["messages"][0]["content"], "Hallo\nWelt");
        assert!(p.chat.eingabe.is_empty() && p.groesse.y == HOEHE);

        // die Frage kommt zurueck, wenn es keine Antwort gibt
        p.bild(vec![Event::Text("Fehler".into())]);
        p.taste(Key::Enter, egui::Modifiers::NONE);
        p.bis("die Meldung ist da", |p| p.zeigt("Kein Platz."));
        p.bild(Vec::new());
        assert_eq!(p.chat.eingabe, "Fehler");

        p.chat.eingabe.clear();
        p.chat.gespraech.vergessen();
        p.bild(Vec::new());
        p.bild(Vec::new());
        assert!((p.groesse.y - klein).abs() < 2.0, "wieder klein: {}", p.groesse.y);
        p.chat.zu_seit = None;
        p.taste(Key::Escape, egui::Modifiers::NONE);
        assert!(p.chat.zu_seit.is_some());
    }
}
