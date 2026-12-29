//! Antworten des Modells lesbar zeichnen: Ueberschriften, Listen, Tabellen, Code, **fett** und `Code` im Text.
//! Mit Absicht nicht das ganze Markdown; was unbekannt ist, steht einfach als Text da.

use super::elemente::*;
use super::stil::halbfett;
use eframe::egui::text::{LayoutJob, TextFormat};
use eframe::egui::{self, Align, FontFamily, FontId, Layout, TextStyle};

/// Ein Stueck der Antwort, das fuer sich steht
#[derive(Debug, PartialEq)]
enum Block<'a> {
    Leer,
    Text(&'a str),
    Titel(&'a str),
    /// Listenpunkt: Einrueckung in Zeichen, „•“ oder „1.“, Text
    Punkt(usize, &'a str, &'a str),
    Code(&'a str),
    Tabelle(Vec<Vec<&'a str>>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Stil {
    Normal,
    Fett,
    Kursiv,
    Code,
}

pub fn zeigen(ui: &mut egui::Ui, text: &str) {
    ui.spacing_mut().item_spacing.y = 4.0;
    for (i, block) in bloecke(text).into_iter().enumerate() {
        match block {
            Block::Leer => ui.add_space(4.0),
            Block::Text(t) => absatz(ui, t),
            Block::Titel(t) => _ = titel_einfach(ui, t),
            Block::Punkt(einzug, zeichen, t) => {
                _ = ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.add_space(4.0 + 7.0 * einzug.min(12) as f32);
                    ui.label(zeichen);
                    absatz(ui, t);
                })
            }
            Block::Code(code) => code_zeigen(ui, code, i),
            Block::Tabelle(zeilen) => tabelle(ui, &zeilen),
        }
    }
}

fn absatz(ui: &mut egui::Ui, text: &str) {
    ui.add(egui::Label::new(gesetzt(ui, text)).wrap());
}

fn gesetzt(ui: &egui::Ui, text: &str) -> LayoutJob {
    let f = farben(ui);
    let groesse = TextStyle::Body.resolve(ui.style()).size;
    let mut job = LayoutJob::default();
    for (stil, teil) in abschnitte(text) {
        let mut format = TextFormat { font_id: FontId::proportional(groesse), color: f.text, ..Default::default() };
        match stil {
            Stil::Normal => {}
            Stil::Fett => format.font_id.family = halbfett(),
            Stil::Kursiv => format.italics = true,
            Stil::Code => {
                format.font_id = FontId::new(groesse - 1.0, FontFamily::Monospace);
                format.background = f.erhoben;
            }
        }
        job.append(teil, 0.0, format);
    }
    job
}

/// Die erste Zeile ist fett. Was nicht nebeneinander passt, bricht in seiner Spalte um.
fn tabelle(ui: &mut egui::Ui, zeilen: &[Vec<&str>]) {
    const LUECKE: f32 = 20.0;
    let kopf = |nr: usize, zelle: &str| if nr == 0 { format!("**{}**", zelle.replace('*', "")) } else { zelle.to_string() };
    let mut breiten = vec![0f32; zeilen.iter().map(Vec::len).max().unwrap_or(0)];
    for (nr, zeile) in zeilen.iter().enumerate() {
        for (breite, zelle) in breiten.iter_mut().zip(zeile) {
            let job = gesetzt(ui, &kopf(nr, zelle));
            *breite = breite.max(ui.painter().layout_job(job).size().x.ceil() + 1.0);
        }
    }
    schmaler(&mut breiten, ui.available_width() - LUECKE * (zeilen[0].len() as f32 - 1.0));
    for (nr, zeile) in zeilen.iter().enumerate() {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = LUECKE;
            for (breite, zelle) in breiten.iter().zip(zeile) {
                ui.vertical(|ui| {
                    ui.set_width(*breite);
                    absatz(ui, &kopf(nr, zelle));
                });
            }
        });
    }
}

/// Kuerzt die breitesten Spalten, bis alle zusammen in `platz` passen
fn schmaler(breiten: &mut [f32], platz: f32) {
    let mut sortiert = breiten.to_vec();
    sortiert.sort_by(f32::total_cmp);
    let mut rest = platz;
    for (i, breite) in sortiert.iter().enumerate() {
        // so viel bleibt jeder Spalte, die mindestens so breit ist wie diese
        let anteil = rest / (sortiert.len() - i) as f32;
        if *breite > anteil {
            breiten.iter_mut().for_each(|b| *b = b.min(anteil.max(40.0)));
            return;
        }
        rest -= breite;
    }
}

/// Code in eigener Flaeche, breite Zeilen lassen sich schieben
fn code_zeigen(ui: &mut egui::Ui, code: &str, nr: usize) {
    let f = farben(ui);
    egui::Frame::new().fill(f.karte).corner_radius(8).inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal_top(|ui| {
            let breite = ui.available_width() - 40.0;
            egui::ScrollArea::horizontal().id_salt(("code", nr)).max_width(breite).min_scrolled_width(breite).show(ui, |ui| {
                ui.add(egui::Label::new(fest(code)).extend());
            });
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                if symbolknopf(ui, true, symbol::KOPIEREN, "Code kopieren").clicked() {
                    ui.ctx().copy_text(code.into());
                }
            });
        });
    });
}

// ---------------------------------------------------------------- Lesen

fn bloecke(text: &str) -> Vec<Block<'_>> {
    let mut bloecke = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let (zeile, danach) = rest.split_once('\n').unwrap_or((rest, ""));
        let inhalt = zeile.trim();
        rest = danach;
        if inhalt.starts_with("```") {
            // bis zum naechsten Zaun; solange die Antwort noch kommt, bis zum Ende
            let ende =
                danach.match_indices("```").map(|(i, _)| i).find(|i| danach[..*i].rsplit('\n').next().is_some_and(|z| z.trim().is_empty()));
            let code = &danach[..ende.unwrap_or(danach.len())];
            bloecke.push(Block::Code(code.trim_end()));
            rest = ende.map_or("", |e| danach[e..].split_once('\n').map_or("", |(_, r)| r));
            continue;
        }
        if let Some(zellen) = tabellenzeile(inhalt) {
            // „|---|:--|“ trennt nur die Kopfzeile ab
            if inhalt.chars().all(|c| "|-: ".contains(c)) {
                continue;
            }
            match bloecke.last_mut() {
                Some(Block::Tabelle(zeilen)) => zeilen.push(zellen),
                _ => bloecke.push(Block::Tabelle(vec![zellen])),
            }
            continue;
        }
        let ohne_rauten = inhalt.trim_start_matches('#');
        bloecke.push(match listenpunkt(inhalt) {
            _ if inhalt.is_empty() => Block::Leer,
            // Trennlinien braucht der Text nicht
            _ if inhalt.len() > 2 && inhalt.chars().all(|c| c == '-' || c == '*' || c == '_') => Block::Leer,
            _ if ohne_rauten.len() < inhalt.len() && ohne_rauten.starts_with(' ') => Block::Titel(ohne_rauten.trim().trim_matches('*')),
            Some((zeichen, t)) => Block::Punkt(zeile.len() - zeile.trim_start().len(), zeichen, t),
            None => Block::Text(inhalt),
        });
    }
    bloecke
}

fn tabellenzeile(zeile: &str) -> Option<Vec<&str>> {
    let innen = zeile.strip_prefix('|')?;
    Some(innen.strip_suffix('|').unwrap_or(innen).split('|').map(str::trim).collect())
}

/// „- Text“ oder „12. Text“
fn listenpunkt(zeile: &str) -> Option<(&str, &str)> {
    let (vorn, text) = zeile.split_once(' ')?;
    let zahl = vorn.strip_suffix('.').or_else(|| vorn.strip_suffix(')'));
    match vorn {
        "-" | "*" | "+" | "•" => Some(("•", text.trim_start())),
        _ if zahl.is_some_and(|z| !z.is_empty() && z.len() < 4 && z.bytes().all(|b| b.is_ascii_digit())) => Some((vorn, text.trim_start())),
        _ => None,
    }
}

/// Zerlegt eine Zeile an ihren Auszeichnungen
fn abschnitte(text: &str) -> Vec<(Stil, &str)> {
    let mut teile = Vec::new();
    let mut rest = text;
    while let Some((davor, stil, innen, danach)) = naechste(rest) {
        teile.push((Stil::Normal, davor));
        teile.push((stil, innen));
        rest = danach;
    }
    teile.push((Stil::Normal, rest));
    teile.retain(|(_, t)| !t.is_empty());
    teile
}

/// Die erste Auszeichnung: was davor steht, ihre Art, was sie umschliesst und was danach kommt
fn naechste(text: &str) -> Option<(&str, Stil, &str, &str)> {
    for (i, _) in text.match_indices(['`', '*']) {
        for (marke, stil) in [("`", Stil::Code), ("**", Stil::Fett), ("*", Stil::Kursiv)] {
            let Some(ab) = text[i..].strip_prefix(marke) else { continue };
            let Some(ende) = ab.find(marke).filter(|e| *e > 0) else { continue };
            let (innen, danach) = (&ab[..ende], &ab[ende + marke.len()..]);
            // „2 * 3 * 4“ und „2*3*4“ sind Rechnungen
            let wort = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
            let frei = innen.trim().len() == innen.len();
            if stil == Stil::Kursiv && (!frei || wort(text[..i].chars().last()) || wort(danach.chars().next())) {
                continue;
            }
            // **`fett und Code`**: fett reicht
            let innen = if stil == Stil::Fett { innen.trim_matches('`') } else { innen };
            return Some((&text[..i], stil, innen, danach));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auszeichnungen_im_text() {
        use Stil::*;
        assert_eq!(
            abschnitte("Nimm **das** und `a*b`."),
            [(Normal, "Nimm "), (Fett, "das"), (Normal, " und "), (Code, "a*b"), (Normal, ".")]
        );
        assert_eq!(abschnitte("**`cargo test`**: *schnell*"), [(Fett, "cargo test"), (Normal, ": "), (Kursiv, "schnell")]);
        for unveraendert in ["2 * 3 * 4", "2*3*4", "offen **fett", "`", "**", "* *", ""] {
            assert!(abschnitte(unveraendert).iter().all(|(s, _)| *s == Normal), "{unveraendert}");
            assert_eq!(abschnitte(unveraendert).iter().map(|(_, t)| *t).collect::<String>(), unveraendert);
        }
    }

    #[test]
    fn zeilen_werden_bloecke() {
        use Block::*;
        let text =
            "## Titel\nText\n\n- a\n  - b\n10. c\n---\n```rust\nlet x = 1;\n\n  - kein Punkt\n```\nEnde\n| A | B |\n|---|:-:|\n| 1 | 2 |";
        let soll = [
            Titel("Titel"),
            Text("Text"),
            Leer,
            Punkt(0, "•", "a"),
            Punkt(2, "•", "b"),
            Punkt(0, "10.", "c"),
            Leer,
            Code("let x = 1;\n\n  - kein Punkt"),
            Text("Ende"),
            Tabelle(vec![vec!["A", "B"], vec!["1", "2"]]),
        ];
        assert_eq!(bloecke(text), soll);
        // mitten in der Antwort, und was nur so aussieht
        assert_eq!(bloecke("```\nlet x = `"), [Code("let x = `")]);
        assert_eq!(bloecke("```"), [Code("")]);
        assert_eq!(bloecke("#hashtag\n1.5 Liter\n-5 Grad"), [Text("#hashtag"), Text("1.5 Liter"), Text("-5 Grad")]);
    }

    #[test]
    fn breite_spalten_geben_nach() {
        let s = |mut breiten: Vec<f32>, platz| {
            schmaler(&mut breiten, platz);
            breiten
        };
        assert_eq!(s(vec![50.0, 100.0], 200.0), [50.0, 100.0], "passt");
        assert_eq!(s(vec![50.0, 900.0], 200.0), [50.0, 150.0]);
        assert_eq!(s(vec![500.0, 50.0, 900.0], 450.0), [200.0, 50.0, 200.0]);
        assert_eq!(s(vec![500.0, 500.0], 20.0), [40.0, 40.0], "lesbar bleiben");
    }

    #[test]
    fn zeichnet_jeden_anfang_ohne_absturz() {
        let ctx = egui::Context::default();
        super::super::stil::schriften_laden(&ctx);
        super::super::stil::anwenden(&ctx, true);
        let text = "# Ä\n**ö** `ü` *ß*\n- 1\n```\n|x|\n```\n|a|b|\n|-|-|\n|1|";
        for ende in (0..=text.len()).filter(|e| text.is_char_boundary(*e)) {
            ctx.run_ui(egui::RawInput::default(), |ui| zeigen(ui, &text[..ende])).textures_delta.clear();
        }
    }
}
