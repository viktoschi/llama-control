//! Nur in Debug-Builds: `LlamaControl.exe --bilder <Ordner> [BxH]` rendert alle Ansichten ausserhalb des
//! Bildschirms und speichert sie als Rohdaten (`name_BxH.rgba`). So laesst sich die Gestaltung pruefen, ohne dass
//! ein Fenster aufgeht. Startet weder Dienste noch Modelle; der gezeigte Betriebszustand ist ein Beispiel.
//!
//! Umgebungsvariablen: BILDER_OHNE_HILFE zeigt alles wie nach „Verstanden“, BILDER_FREMD belegt 4,5 GB Grafikspeicher,
//! BILDER_NUR=24,25 zeichnet nur diese Nummern, BILDER_ZOOM=0.7 zeigt mehr von einer langen Seite. Statt der Groesse kann
//! „schnellchat“ stehen: Dann ist es der in seinen Zustaenden.

use super::dialoge::Dialog;
use super::dienste::Dienst;
use super::schnellchat::{self, Schnellchat};
use super::{Ansicht, App, Seite, hilfe, stil};
use crate::gespraech::{Gespraech, Lage, Modellstand, Nachricht, Schritt};
use crate::grafikkarte::Grafikkarte;
use crate::kern::{Art, Geteilt, Steuerung, Zustand};
use crate::protokoll::Zeile;
use crate::speicher::Speicher;
use crate::{hilfsmodelle, konfig, litellm, nutzung};
use eframe::egui;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Ein Bild: Dateiname und was darauf zu sehen ist
struct Motiv {
    name: &'static str,
    ansicht: Ansicht,
    /// Unterreiter; in der Modellansicht die Nummer des Modells
    nr: usize,
    /// ein Modell laeuft
    laeuft: bool,
    dunkel: bool,
    /// statt des Modells das erste Hilfsmodell
    hilfsmodell: bool,
    /// Mausklick an dieser Stelle
    klick: Option<(f32, f32)>,
    dialog: Option<fn() -> Dialog>,
    /// „Modelle hinzufügen“; mit einem Namen auch die Suche: „anbieter/name“ oeffnet dieses Modell, sonst die beliebten.
    /// Bei ComfyUI die Vorlage, die offen ist, bei audio.cpp das Modell, das gerade kommt; dort ist dann auch eins geladen
    hinzufuegen: Option<&'static str>,
    /// „Profile vergleichen“ mit dem, was in vergleiche.json steht
    vergleich: bool,
}

const MOTIV: Motiv = Motiv {
    name: "",
    ansicht: Ansicht::Modelle,
    nr: 0,
    laeuft: false,
    dunkel: true,
    hilfsmodell: false,
    klick: None,
    dialog: None,
    hinzufuegen: None,
    vergleich: false,
};
const LITELLM: Motiv = Motiv { ansicht: Ansicht::Dienst(Dienst::LiteLLM), ..MOTIV };
const COMFY: Motiv = Motiv { ansicht: Ansicht::Dienst(Dienst::ComfyUI), ..MOTIV };
const AUDIO: Motiv = Motiv { ansicht: Ansicht::Dienst(Dienst::AudioCpp), ..MOTIV };

const MOTIVE: &[Motiv] = &[
    Motiv { name: "1_modelle", ..MOTIV },
    Motiv { name: "2_modelle_laeuft", laeuft: true, ..MOTIV },
    Motiv { name: "3_modelle_hell", laeuft: true, dunkel: false, ..MOTIV },
    Motiv { name: "4_einstellungen", ansicht: Ansicht::Einstellungen, ..MOTIV },
    Motiv { name: "5_litellm_uebersicht", ..LITELLM },
    Motiv { name: "6_litellm_modelle", nr: 1, ..LITELLM },
    Motiv { name: "14_litellm_verbrauch", nr: 3, ..LITELLM },
    Motiv { name: "15_litellm_verbrauch_hell", nr: 3, dunkel: false, ..LITELLM },
    Motiv { name: "7_litellm_anbieter", nr: 2, ..LITELLM },
    Motiv { name: "9_comfy_uebersicht", ..COMFY },
    Motiv { name: "37_comfy_vorlagen", nr: 1, ..COMFY },
    Motiv { name: "38_comfy_vorlage", nr: 1, hinzufuegen: Some("video_wan2_2_14B_i2v"), ..COMFY },
    Motiv { name: "39_comfy_vorlage_hell", nr: 1, dunkel: false, hinzufuegen: Some("video_ltx2_5_i2v"), ..COMFY },
    Motiv { name: "40_comfy_vorlagen_bild", nr: 1, klick: Some((108.0, 222.0)), ..COMFY },
    Motiv { name: "10_comfy_bildmodelle", nr: 2, ..COMFY },
    Motiv { name: "19_comfy_startoptionen", nr: 3, ..COMFY },
    Motiv { name: "29_audio", hinzufuegen: Some(""), ..AUDIO },
    Motiv { name: "36_audio_hell", dunkel: false, ..AUDIO },
    Motiv { name: "41_audio_download", hinzufuegen: Some("pocket_tts_german_q8_0"), ..AUDIO },
    Motiv { name: "42_audio_einrichtung", klick: Some((80.0, 732.0)), ..AUDIO },
    Motiv { name: "12_anderes_modell", nr: 2, laeuft: true, ..MOTIV },
    Motiv { name: "16_startfrage", nr: 3, dialog: Some(|| Dialog::PasstNicht { kontext: 24_576 }), ..MOTIV },
    Motiv { name: "20_neues_profil", dialog: Some(|| Dialog::NeuesProfil("Lange Texte".into())), ..MOTIV },
    Motiv { name: "21_profil_loeschen", dunkel: false, dialog: Some(|| Dialog::ProfilLoeschen), ..MOTIV },
    Motiv { name: "17_klick_info_profil", klick: Some((368.0, 176.0)), ..MOTIV },
    Motiv { name: "18_klick_klappkarte", klick: Some((413.0, 556.0)), ..MOTIV },
    Motiv { name: "22_hilfsmodell", hilfsmodell: true, ..MOTIV },
    Motiv { name: "23_hinzufuegen", hinzufuegen: Some(""), ..MOTIV },
    Motiv { name: "24_suche", hinzufuegen: Some("beliebt"), ..MOTIV },
    Motiv { name: "25_modell_ansehen", hinzufuegen: Some("unsloth/Qwen4-35B-A3B-GGUF"), klick: Some((392.0, 518.0)), ..MOTIV },
    Motiv { name: "26_modell_ansehen_hell", dunkel: false, hinzufuegen: Some("unsloth/gemma-4-12b-it-GGUF"), ..MOTIV },
    Motiv { name: "27_vergleich", nr: 1, laeuft: true, vergleich: true, ..MOTIV },
    Motiv { name: "28_vergleich_hell", nr: 1, dunkel: false, vergleich: true, ..MOTIV },
    Motiv { name: "13_protokoll", nr: 4, ..LITELLM },
    Motiv { name: "11_litellm_modelle_hell", nr: 1, dunkel: false, ..LITELLM },
];

pub struct Bilderlauf {
    ordner: PathBuf,
    beginn: Instant,
    motiv: usize,
    /// so viele Bilder ist das Motiv schon zu sehen
    bilder: u8,
    gespeichert: Arc<AtomicBool>,
}

pub fn rendern(ordner: &str, groesse: &str) -> eframe::Result {
    if groesse == "schnellchat" {
        return schnellchat_rendern(ordner);
    }
    let (b, h) = groesse.split_once('x').and_then(|(b, h)| Some((b.parse().ok()?, h.parse().ok()?))).unwrap_or((1200.0, 780.0));
    let ansicht = egui::ViewportBuilder::default()
        .with_title("Llama Control Bilder")
        .with_position([-32000.0, -32000.0])
        .with_inner_size([b, h])
        .with_taskbar(false)
        .with_active(false);
    nutzung::beispiel();
    // Modelllisten der Anbieter holen, ohne etwas zu schreiben oder zu starten
    std::thread::spawn(|| litellm::konfiguration(konfig::einstellungen_laden().weiche_port));
    let (beginn, gespeichert) = (Instant::now(), Default::default());
    let lauf = Bilderlauf { ordner: ordner.into(), beginn, motiv: 0, bilder: 0, gespeichert };
    let erzeugen = move |cc: &eframe::CreationContext| {
        let (_, wuensche) = std::sync::mpsc::channel();
        let z = Geteilt::default();
        z.aendern(|z| *z = beispiel(false));
        let mut app = App::neu(&cc.egui_ctx, z, Steuerung::ohne_kern(), crate::fenster::Fenster::neu().0, wuensche, false);
        app.bilder = Some(lauf);
        if let Some(zoom) = std::env::var("BILDER_ZOOM").ok().and_then(|z| z.parse().ok()) {
            cc.egui_ctx.set_zoom_factor(zoom);
        }
        app
    };
    let optionen = eframe::NativeOptions { viewport: ansicht, ..Default::default() };
    eframe::run_native("llama_control_bilder", optionen, Box::new(|cc| Ok(Box::new(erzeugen(cc)))))
}

/// Beispielzustand statt des echten Kerns
fn beispiel(laeuft: bool) -> Zustand {
    let (gpu_belegt, gpu_frei, ram_frei) = if laeuft { (23_900.0, 676.0, 17_000.0) } else { (1_500.0, 23_076.0, 21_000.0) };
    let mut z = Zustand {
        laeuft,
        bereit: laeuft,
        port: 8080,
        api_port: 8099,
        speicher: Speicher { gpu_gesamt: 24_576.0, gpu_belegt, gpu_frei, ram_gesamt: 32_700.0, ram_frei, ..Default::default() },
        ..Zustand::default()
    };
    if std::env::var_os("BILDER_FREMD").is_some() {
        z.speicher.gpu_belegt += 4_500.0;
        z.speicher.gpu_frei -= 4_500.0;
        z.speicher.ram_frei = 7_800.0;
        z.speicher.zusage = crate::speicher::Zusage { frei: 20_000.0, wachstum: 3_000.0, volles_laufwerk: Some('C') };
    }
    z.karte = Some(match laeuft {
        true => Grafikkarte { grad: 61, watt: Some(287.0), last: 96, gedrosselt: false },
        false => Grafikkarte { grad: 38, watt: Some(24.0), last: 2, gedrosselt: false },
    });
    if laeuft {
        z.modell_id = Some("qwen4".into());
        z.modell_name = Some("Qwen4 35B-A3B (IQ4_XS)".into());
        (z.modell_gpu, z.modell_ram) = (22_400.0, 2_100.0);
        z.schlaeft = std::env::var_os("BILDER_SCHLAF").is_some();
        (z.tok_prompt, z.tok_ausgabe) = (1_940.0, 108.3);
        z.entladen_in = Some(430);
    }
    z.zeile(Zeile::neu("LiteLLM gestartet auf Port 4000 (20 Modelle)", Art::Info));
    z
}

/// Das fertige Bild speichern und danach Bescheid sagen
fn aufnehmen(ctx: &egui::Context, ordner: &Path, name: &'static str, gespeichert: &Arc<AtomicBool>) {
    let (ordner, gespeichert) = (ordner.to_path_buf(), gespeichert.clone());
    ctx.request_screenshot(move |bild| {
        let rohdaten: Vec<u8> = bild.pixels().iter().flat_map(|p| p.to_array()).collect();
        let [breite, hoehe] = bild.resolution();
        std::fs::write(ordner.join(format!("{name}_{breite}x{hoehe}.rgba")), rohdaten).expect("Bild speichern");
        gespeichert.store(true, Ordering::Relaxed);
    });
}

// ---------------------------------------------------------------- Schnellchat

/// Name, dunkel und was darin steht
type Chatmotiv = (&'static str, bool, fn(&mut Schnellchat));

const CHATS: &[Chatmotiv] = &[
    ("30_schnellchat", true, |_| {}),
    ("31_schnellchat_hell", false, |c| {
        c.nachsehen =
            || Ok(Modellstand { name: "Ein Modell mit langem Namen 235B-A22B (UD-IQ4_XXS)".into(), lage: Lage::Aus, ..modellstand() });
        c.eingabe = "Wie viele Liter sind drei Gallonen?".into();
    }),
    ("32_schnellchat_antwort", true, |c| c.gespraech.vorgeben(gespraech(2), None, None)),
    ("33_schnellchat_antwort_hell", false, |c| c.gespraech.vorgeben(gespraech(4), Some(Schritt::Schreibt), None)),
    ("34_schnellchat_laedt", true, |c| {
        c.nachsehen = || Ok(Modellstand { denkt: false, lage: Lage::Laedt(42), ..modellstand() });
        c.gespraech.vorgeben(gespraech(1), Some(Schritt::Wartet), None);
    }),
    ("35_schnellchat_fehler", false, |c| {
        c.nachsehen = || Err("Llama Control antwortet nicht.".into());
        c.gespraech.vorgeben(Vec::new(), None, Some("Das Modell passt nicht in den freien Speicher.".into()));
    }),
];

fn modellstand() -> Modellstand {
    Modellstand { id: "qwen4".into(), name: "Qwen4 35B-A3B (IQ4_XS)".into(), denkt: true, lage: Lage::Bereit }
}

/// Die ersten Nachrichten eines Beispiels
fn gespraech(anzahl: usize) -> Vec<Nachricht> {
    const TEXTE: [&str; 4] = [
        "Wie bekomme ich in Rust den Montag dieser Woche?",
        "Am einfachsten mit `chrono`:\n\n```rust\nlet heute = chrono::Local::now().date_naive();\nlet tage = heute.weekday().num_days_from_monday() as i64; // Montag ist 0, Sonntag ist 6\nlet montag = heute - chrono::Duration::days(tage);\n```\n\n### Worauf es ankommt\n- **Montag** ist der *erste* Tag der Woche, `num_days_from_sunday` zählt anders.\n- Ohne Zeitzone rechnen, sonst liegt das Ergebnis bei der Umstellung auf Sommerzeit einen Tag daneben.",
        "Danke! Und wo beginnt die Woche wann?",
        "Das ist je nach Land verschieden:\n\n| Land | Woche beginnt | Bemerkung |\n|---|---|---|\n| Deutschland | Montag | seit 1976, so steht es auch in der Norm ISO 8601 |\n| USA | Sonntag | im Kalender, die Arbeitswoche beginnt auch dort am Montag |\n| Ägypten | Samstag | |\n\n1. Für Kalenderwochen gilt ISO 8601.\n2. Für die Anzeige zählt, was der Computer eingestellt hat.",
    ];
    let nachricht = |(i, text): (usize, &&str)| Nachricht { vom_modell: i % 2 == 1, text: text.to_string() };
    TEXTE.iter().take(anzahl).enumerate().map(nachricht).collect()
}

struct Chatlauf {
    chat: Schnellchat,
    ordner: PathBuf,
    motiv: usize,
    bilder: u8,
    gespeichert: Arc<AtomicBool>,
}

fn schnellchat_rendern(ordner: &str) -> eframe::Result {
    let chat = Schnellchat::neu(std::sync::mpsc::channel().1, Gespraech::neu(9, || {}), || Ok(modellstand()));
    let lauf = Chatlauf { chat, ordner: ordner.into(), motiv: 0, bilder: 0, gespeichert: Default::default() };
    let erzeugen = |cc: &eframe::CreationContext| {
        stil::schriften_laden(&cc.egui_ctx);
        lauf
    };
    let optionen = eframe::NativeOptions { viewport: schnellchat::ansicht(), ..Default::default() };
    eframe::run_native("llama_control_bilder", optionen, Box::new(|cc| Ok(Box::new(erzeugen(cc)))))
}

impl eframe::App for Chatlauf {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        ui.ctx().request_repaint();
        if self.gespeichert.swap(false, Ordering::Relaxed) {
            self.motiv += 1;
            self.bilder = 0;
        }
        let Some((name, dunkel, einstellen)) = CHATS.get(self.motiv) else { std::process::exit(0) };
        if self.bilder == 0 {
            stil::anwenden(ui.ctx(), *dunkel);
            self.chat = Schnellchat::neu(std::sync::mpsc::channel().1, Gespraech::neu(9, || {}), || Ok(modellstand()));
            einstellen(&mut self.chat);
        }
        self.chat.zeichnen(ui);
        self.bilder = self.bilder.saturating_add(1);
        // bis dahin hat das Fenster seine Groesse
        if self.bilder == 20 {
            aufnehmen(ui.ctx(), &self.ordner, name, &self.gespeichert);
        }
    }
}

impl App {
    /// Klick des laufenden Motivs einspeisen: hinzeigen, druecken, loslassen
    pub(super) fn klick_einspeisen(&self, eingabe: &mut egui::RawInput) {
        let Some(b) = &self.bilder else { return };
        let Some((x, y)) = MOTIVE.get(b.motiv).and_then(|m| m.klick) else { return };
        let pos = egui::pos2(x, y);
        let taste =
            |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        match b.bilder {
            2 => eingabe.events.push(egui::Event::PointerMoved(pos)),
            3 => eingabe.events.push(taste(true)),
            4 => eingabe.events.push(taste(false)),
            _ => {}
        }
    }

    /// Am Anfang jedes Bildes: naechstes Motiv einstellen, nach ein paar Bildern aufnehmen
    pub(super) fn bilderlauf(&mut self, ctx: &egui::Context) {
        let Some(b) = self.bilder.as_mut() else { return };
        ctx.request_repaint();
        // GGUF-Koepfe, Modelllisten und Versionen brauchen einen Moment
        if b.beginn.elapsed() < Duration::from_secs(12) {
            return;
        }
        if b.gespeichert.swap(false, Ordering::Relaxed) {
            b.motiv += 1;
            b.bilder = 0;
        }
        let nur = std::env::var("BILDER_NUR").ok();
        let gewuenscht = |m: &Motiv| nur.as_ref().is_none_or(|n| n.split(',').any(|nr| m.name.split('_').next() == Some(nr)));
        while MOTIVE.get(b.motiv).is_some_and(|m| !gewuenscht(m)) {
            b.motiv += 1;
        }
        let Some(motiv) = MOTIVE.get(b.motiv) else { std::process::exit(0) };
        let neues = b.bilder == 0;
        // aufgenommen wird erst, wenn Hugging Face geantwortet hat
        if neues || !(self.bibliothek.suche.wartet() || self.dienste.vorlagen.wartet()) {
            b.bilder = b.bilder.saturating_add(1);
        }
        if b.bilder == 8 {
            aufnehmen(ctx, &b.ordner, motiv.name, &b.gespeichert);
        }
        if neues {
            self.motiv_einstellen(ctx, motiv);
        }
    }

    fn motiv_einstellen(&mut self, ctx: &egui::Context, m: &Motiv) {
        if std::env::var_os("BILDER_OHNE_HILFE").is_some() || m.klick.is_some() {
            self.einst.hilfe_gelesen = hilfe::EINFUEHRUNGEN.iter().map(|e| e.0.to_string()).collect();
        }
        stil::anwenden(ctx, m.dunkel);
        self.z.aendern(|z| *z = beispiel(m.laeuft));
        self.ansicht = m.ansicht;
        let erstes = || hilfsmodelle::alle().first().map(|h| h.id.clone());
        self.hilfsmodell = m.hilfsmodell.then(erstes).flatten();
        self.dialog = m.dialog.map(|d| d());
        self.protokoll_offen = false;
        match m.ansicht {
            Ansicht::Dienst(d) => {
                self.dienste.reiter_waehlen(d, m.nr);
                if let (Dienst::AudioCpp, Some(download)) = (d, m.hinzufuegen) {
                    self.dienste.audio.vorfuehren(Some(download).filter(|d| !d.is_empty()));
                }
            }
            Ansicht::Modelle => {
                self.gewaehlt = m.nr;
                self.protokoll_offen = m.nr > 0;
                // ungespeicherte Aenderung, damit „Speichern“ zu sehen ist
                self.profil.kontext = self.profil_gespeichert.kontext + if m.nr > 0 { 1024 } else { 0 };
            }
            Ansicht::Einstellungen => {}
        }
        self.seite = if m.hinzufuegen.is_some() { Seite::Neue } else { Seite::Modell };
        match m.hinzufuegen {
            name if m.ansicht == COMFY.ansicht => self.dienste.vorlagen.zeigen(name),
            _ if m.ansicht == AUDIO.ansicht => {}
            Some(id) if id.contains('/') => {
                let speicher = self.z.lesen().speicher;
                self.bibliothek.suche.oeffnen(id.into(), speicher.an_gewoehnlichen_tagen());
            }
            Some("") => self.modelle_suchen(),
            Some(_) => self.bibliothek.suche.suchen(),
            None => {}
        }
        if m.vergleich {
            self.modell_waehlen(m.nr);
            self.vergleich_oeffnen();
        }
    }
}
