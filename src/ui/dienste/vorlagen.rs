//! Reiter „Vorlagen“ von ComfyUI: einen fertigen Workflow aussuchen, seine Modelldateien laden, ihn im Browser oeffnen.

use super::Dienste;
use super::comfy::Lage;
use crate::comfy::{self, Gebiet, Vorlage, Vorlagendatei};
use crate::huggingface::{self, Fundstelle};
use crate::kern::Geteilt;
use crate::konfig;
use crate::modelldownload::{self, Auftrag, Download};
use crate::speicher::{MIB, Speicher, gb_kurz};
use crate::threads::Abfrage;
use crate::ui::bibliothek::download_karte;
use crate::ui::elemente::*;
use eframe::egui::{self, RichText};
use std::collections::HashMap;
use std::time::Duration;

/// So viele stehen in der Liste, bis jemand alle sehen will
const ERSTE: usize = 12;

pub struct Vorlagen {
    pub download: Download,
    alle: Vec<Vorlage>,
    /// liest den Katalog neu; bis dahin bleibt die alte Liste stehen
    lesen: Abfrage<Vec<Vorlage>>,
    gebiet: Gebiet,
    suche: String,
    /// auch die weniger beliebten zeigen
    ganz: bool,
    /// Name der geoeffneten Vorlage und was Hugging Face ueber die fehlenden Dateien sagt
    offen: Option<(String, Abfrage<HashMap<String, Fundstelle>>)>,
    /// warum „Herunterladen“ nicht ging
    fehler: Option<String>,
}

enum Klick {
    Ansehen(String),
    Zurueck,
    Laden(Auftrag),
    ImBrowser(String),
}

impl Vorlagen {
    pub fn neu(z: &Geteilt) -> Vorlagen {
        Vorlagen {
            download: Download::neu(z.clone(), konfig::daten_pfad("download_comfy.json")),
            alle: Vec::new(),
            lesen: Abfrage::Leer,
            gebiet: Gebiet::default(),
            suche: String::new(),
            ganz: false,
            offen: None,
            fehler: None,
        }
    }

    /// Beim naechsten Zeichnen neu nachsehen, was da ist
    pub fn vergessen(&mut self) {
        self.lesen = Abfrage::Leer;
    }

    /// Fehlt noch eine Antwort?
    #[cfg(debug_assertions)]
    pub fn wartet(&self) -> bool {
        self.lesen.laeuft() || self.offen.as_ref().is_some_and(|(_, f)| f.laeuft())
    }

    /// Eine Vorlage oder die Liste
    pub fn zeigen(&mut self, name: Option<&str>) {
        self.offen = name.map(|n| (n.into(), Abfrage::Leer));
        self.fehler = None;
    }

    /// So viel Prozent des laufenden Downloads sind da
    pub fn prozent(&self) -> Option<u32> {
        let s = self.download.stand().filter(|s| matches!(s.lage, modelldownload::Lage::Laeuft(_)))?;
        Some((s.anteil() * 100.0) as u32)
    }

    /// Meldung, sobald alles geladen ist
    pub fn download_abholen(&mut self) -> Option<String> {
        let auftrag = self.download.abholen()?;
        Some(format!("{}: Die Modelldateien sind geladen.", auftrag.titel))
    }

    fn abholen(&mut self) {
        if matches!(self.lesen, Abfrage::Leer) {
            self.lesen = Abfrage::starten(|| comfy::vorlagen(&comfy::einstellungen_laden()));
        }
        self.lesen.abholen();
        if let Abfrage::Fertig(Ok(neue)) = &mut self.lesen
            && !neue.is_empty()
        {
            self.alle = std::mem::take(neue);
        }
        // die geoeffnete Vorlage: nachschlagen, was fehlt und noch nicht bekannt ist
        let Some((name, fundstellen)) = &mut self.offen else { return };
        fundstellen.abholen();
        let Some(v) = self.alle.iter().find(|v| v.name == *name) else { return };
        let bekannt = match fundstellen {
            Abfrage::Leer => false,
            Abfrage::Fertig(Ok(f)) => v.fehlende().all(|d| f.contains_key(&d.url)),
            _ => true,
        };
        if !bekannt {
            let adressen: Vec<String> = v.fehlende().map(|d| d.url.clone()).collect();
            *fundstellen = Abfrage::starten(move || huggingface::nachschlagen(&adressen));
        }
    }

    // ------------------------------------------------------------ Liste

    fn liste(&mut self, ui: &mut egui::Ui) -> Option<Klick> {
        hinweis(
            ui,
            "Fertige Abläufe, die ComfyUI mitbringt, die beliebtesten zuerst. Llama Control lädt die Modelle dazu gleich in den \
             richtigen Ordner. Sie rechnen auf deinem PC und kosten nichts.",
        );
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let vorher = self.gebiet;
            segmente(ui, &mut self.gebiet, &Gebiet::ALLE);
            self.ganz &= self.gebiet == vorher;
            let breite = ui.available_width().min(360.0);
            textfeld(ui, &mut self.suche, breite, "Suchen, etwa „Lip-Sync“ oder „Wan“");
        });
        match &self.lesen {
            Abfrage::Fertig(Err(e)) => _ = meldung(ui, Ton::Warnung, e),
            Abfrage::Laeuft(_) if self.alle.is_empty() => {
                ui.spinner();
            }
            _ => {}
        }
        let treffer: Vec<&Vorlage> = self.alle.iter().filter(|v| v.gebiet == self.gebiet && v.passt_zu(&self.suche)).collect();
        if treffer.is_empty() && !self.alle.is_empty() {
            hinweis(ui, "Nichts gefunden. Versuch es mit einem anderen Wort oder einem anderen Gebiet.");
        }
        let zeigen = if self.ganz || !self.suche.trim().is_empty() { treffer.len() } else { ERSTE };
        let mut klick = None;
        ui.add_space(4.0);
        ui.spacing_mut().item_spacing.y = 2.0;
        for v in treffer.iter().take(zeigen) {
            let zeile = listenzeile(ui, ("vorlage", &v.name), &v.titel, &v.text, |ui| match (v.bereit(), v.rest()) {
                (true, _) => auf_dem_pc(ui),
                (false, 0) => {}
                (false, rest) => _ = hinweis(ui, format!("{} GB", rund(rest))),
            });
            if zeile.on_hover_text(&v.text).clicked() {
                klick = Some(Klick::Ansehen(v.name.clone()));
            }
        }
        if treffer.len() > zeigen {
            ui.add_space(8.0);
            self.ganz = knopf(ui, true, None, &format!("Alle {} zeigen", treffer.len())).clicked();
        }
        klick
    }

    // ------------------------------------------------------------ Eine Vorlage

    fn ansehen(&self, ui: &mut egui::Ui, v: &Vorlage, speicher: &Speicher, comfy_frei: bool) -> Option<Klick> {
        let (_, fundstellen) = self.offen.as_ref()?;
        let bekannt = match fundstellen {
            Abfrage::Fertig(Ok(f)) => f,
            _ => &HashMap::new(),
        };
        let mut klick = None;
        ui.horizontal(|ui| {
            if symbolknopf(ui, true, symbol::PFEIL_LINKS, "Zurück zu den Vorlagen").clicked() {
                klick = Some(Klick::Zurueck);
            }
            let breite = ui.available_width() - 120.0;
            gekuerzt(ui, fett(&v.titel).size(17.0), breite);
            if !v.anleitung.is_empty() {
                rechts(ui, |ui| ui.hyperlink_to("Anleitung", &v.anleitung));
            }
        });
        ui.label(&v.text);
        marken(ui, |ui| v.marken.iter().for_each(|m| _ = marke(ui, m)));
        ui.add_space(8.0);
        dateiliste(ui, v, bekannt);
        ui.add_space(8.0);
        if let Some((ton, text)) = urteil(v, bekannt, speicher) {
            ui.horizontal(|ui| {
                punkt(ui, ton);
                hinweis(ui, text);
            });
        }
        let gesperrt = v.fehlende().filter(|d| bekannt.get(&d.url).is_some_and(|f| f.gesperrt)).count();
        match fundstellen {
            _ if v.bereit() => {}
            Abfrage::Fertig(Err(e)) => _ = meldung(ui, Ton::Fehler, e),
            Abfrage::Fertig(Ok(_)) if gesperrt > 0 => {
                let anzahl = if gesperrt == 1 { "Eine Datei gibt".into() } else { format!("{gesperrt} Dateien gibt") };
                let text = format!(
                    "{anzahl} es nur mit einem Konto bei Hugging Face. Lade sie dort über „Quelle“ und leg sie im Modellordner in den \
                     genannten Unterordner."
                );
                meldung(ui, Ton::Warnung, text);
            }
            Abfrage::Fertig(Ok(_)) => {}
            _ => {
                ui.spinner();
            }
        }
        if let Some(e) = &self.fehler {
            meldung(ui, Ton::Fehler, e);
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let bytes: u64 = v.zu_laden(bekannt).map(|(_, f)| f.groesse).sum();
            if bytes > 0 {
                let text = format!("{} · {} GB", if gesperrt > 0 { "Übrige herunterladen" } else { "Herunterladen" }, rund(bytes));
                let frei = self.download.stand().is_none();
                if hauptknopf(ui, frei, symbol::HERUNTERLADEN, &text).on_disabled_hover_text("Es läuft schon ein Download.").clicked() {
                    klick = Some(Klick::Laden(v.auftrag(bekannt, comfy::einstellungen_laden().modelle_pfad())));
                }
            }
            let hilfe = "Öffnet die Vorlage im Browser. Läuft ComfyUI noch nicht, startet es vorher.";
            if haupt_oder_knopf(ui, v.bereit(), comfy_frei, symbol::IM_BROWSER, "In ComfyUI öffnen").on_hover_text(hilfe).clicked() {
                klick = Some(Klick::ImBrowser(v.name.clone()));
            }
        });
        klick
    }
}

impl Dienste {
    pub(super) fn vorlagen(&mut self, ui: &mut egui::Ui) {
        let s = &mut self.vorlagen;
        s.abholen();
        if s.lesen.laeuft() {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
        if download_karte(ui, &s.download) {
            self.verwerfen = Some(s.download.clone());
        }
        let speicher = self.z.lesen().speicher;
        let frei = self.comfy.vorgang.frei();
        let offen = s.offen.as_ref().and_then(|(name, _)| s.alle.iter().find(|v| v.name == *name)).cloned();
        let klick = karte(ui, |ui| match &offen {
            Some(v) => s.ansehen(ui, v, &speicher, frei),
            None => s.liste(ui),
        });
        match klick {
            Some(Klick::Ansehen(name)) => s.zeigen(Some(&name)),
            Some(Klick::Zurueck) => s.zeigen(None),
            Some(Klick::Laden(auftrag)) => s.fehler = s.download.starten(auftrag).err(),
            Some(Klick::ImBrowser(name)) => self.im_browser(ui.ctx(), &name),
            None => {}
        }
    }

    /// Zeigt die Vorlage in ComfyUI; laeuft es noch nicht, startet es zuerst
    fn im_browser(&self, ctx: &egui::Context, name: &str) {
        let b = comfy::einstellungen_laden();
        let seite = egui::OpenUrl::new_tab(b.vorlage_adresse(name));
        if self.comfy.lage() == Lage::Bereit {
            return ctx.open_url(seite);
        }
        let (z, ctx) = (self.z.clone(), ctx.clone());
        self.comfy.vorgang.starten("ComfyUI startet (bis etwa 1 Minute) …", move |_| {
            comfy::sicherstellen(&b, &z)?;
            ctx.open_url(seite);
            ctx.request_repaint();
            Ok("Die Vorlage öffnet sich im Browser.".into())
        });
    }
}

/// Je Datei Name, Unterordner, Groesse und woher sie kommt
fn dateiliste(ui: &mut egui::Ui, v: &Vorlage, bekannt: &HashMap<String, Fundstelle>) {
    let breite = ui.available_width() - 420.0;
    egui::Grid::new(("vorlagendateien", &v.name)).num_columns(4).spacing([24.0, 6.0]).show(ui, |ui| {
        for d in &v.dateien {
            gekuerzt(ui, RichText::new(&d.name), breite).on_hover_text(&d.name);
            hinweis(ui, &d.ordner);
            let fund = bekannt.get(&d.url);
            match (&d.da, fund) {
                (Some((pfad, _)), _) => {
                    ui.scope(auf_dem_pc).response.on_hover_text(pfad.display().to_string());
                }
                (None, Some(f)) if f.gesperrt => _ = hinweis(ui, format!("{} GB, nur mit Konto", rund(f.groesse))),
                (None, Some(f)) => _ = hinweis(ui, format!("{} GB", rund(f.groesse))),
                (None, None) => _ = hinweis(ui, "fehlt"),
            }
            if let Some(id) = huggingface::projekt_der_adresse(&d.url) {
                let lizenz = fund.filter(|f| !f.lizenz.is_empty()).map(|f| format!(", Lizenz {}", f.lizenz)).unwrap_or_default();
                ui.hyperlink_to("Quelle", huggingface::seite(id)).on_hover_text(format!("{id}{lizenz}"));
            }
            ui.end_row();
        }
    });
}

/// Passt die groesste Datei? ComfyUI laedt Text-Encoder und Modell nacheinander, deshalb zaehlt nicht die Summe.
fn urteil(v: &Vorlage, bekannt: &HashMap<String, Fundstelle>, s: &Speicher) -> Option<(Ton, String)> {
    let bytes = |d: &Vorlagendatei| d.da.as_ref().map(|(_, n)| *n).or_else(|| Some(bekannt.get(&d.url)?.groesse));
    let groessen: Option<Vec<u64>> = v.dateien.iter().map(bytes).collect();
    let mib = groessen?.into_iter().max()? as f64 / MIB;
    let groesste = format!("Die größte Datei hat {} GB", gb_kurz(mib));
    // ein, zwei GB braucht das Rechnen selbst
    Some(if s.gpu_gesamt <= 0.0 {
        (Ton::Warnung, format!("{groesste}. Ohne Grafikkarte dauert das Rechnen sehr lange."))
    } else if mib + 1500.0 <= s.gpu_gesamt {
        (Ton::Gut, format!("{groesste} und passt auf deine Grafikkarte."))
    } else if mib <= s.gpu_gesamt + s.ram_gesamt * 0.6 {
        (Ton::Warnung, format!("{groesste}. Ein Teil davon kommt in den Arbeitsspeicher, dann dauert es länger."))
    } else {
        (Ton::Fehler, format!("{groesste} und ist zu groß für diesen PC."))
    })
}

fn auf_dem_pc(ui: &mut egui::Ui) {
    let gut = farben(ui).gut;
    ui.horizontal(|ui| {
        ui.label(icon(symbol::HAKEN).size(13.0).color(gut));
        hinweis(ui, "auf diesem PC");
    });
}

/// Bytes als GB
fn rund(bytes: u64) -> String {
    gb_kurz(bytes as f64 / MIB)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passt_die_groesste_datei() {
        let datei = |url: &str, da: Option<u64>| Vorlagendatei { url: url.into(), da: da.map(|n| ("x".into(), n)), ..Default::default() };
        let mut v = Vorlage::default();
        v.dateien = vec![datei("a", Some(2 << 30)), datei("b", None)];
        let speicher = Speicher { gpu_gesamt: 24_576.0, ram_gesamt: 32_768.0, ..Default::default() };
        let bei = |gib: u64, s: &Speicher| {
            let f = Fundstelle { groesse: gib << 30, ..Default::default() };
            urteil(&v, &HashMap::from([("b".to_string(), f)]), s).unwrap()
        };
        assert!(urteil(&v, &HashMap::new(), &speicher).is_none(), "noch nicht nachgeschlagen");
        for (gib, soll) in [(1, Ton::Gut), (20, Ton::Gut), (30, Ton::Warnung), (60, Ton::Fehler)] {
            assert!(bei(gib, &speicher).0 == soll, "{gib} GB");
        }
        assert!(bei(1, &speicher).1.contains("2,0 GB") && bei(1, &Speicher::default()).1.contains("Ohne Grafikkarte"));
        assert_eq!((rund(38_010_460_570), rund(1_270_000_000), rund(9_000)), ("35".into(), "1,2".into(), "0,0".into()));
    }
}
