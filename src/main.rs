//! Llama Control: Steuerung fuer llama.cpp-Server mit Fenster und Infobereich-Symbol.
//! Fenster schliessen = in den Infobereich; beenden ueber das Menue am Symbol.
//!
//! Jeder Teil laeuft in seinem eigenen Thread: der Kern (`kern`), die Steuer-API (`api`), die Weiche fuer andere
//! Programme (`weiche`), das Symbol (`tray`) und hier im Hauptthread das Fenster (`ui`).
#![windows_subsystem = "windows"]

// Dienste und Schnittstellen
mod anpassung;
mod api;
mod arbeitsordner;
mod audio;
mod bildwerkzeug;
mod comfy;
mod fenster;
mod grafikkarte;
mod hilfsmodelle;
mod kern;
mod litellm;
mod llamacpp;
mod mcp;
mod nutzung;
mod platz;
mod schnellchat;
mod tray;
mod ui;
mod websuche;
mod weiche;
// Modelle und Werte
mod analyse;
mod gguf;
mod huggingface;
mod konfig;
mod modelldownload;
mod plan;
mod startbefehl;
mod startmodelle;
// Helfer
mod argumente;
#[cfg(debug_assertions)]
mod attrappe;
mod aufgaben;
mod befehlszeile;
mod felder;
mod gespraech;
mod kodierung;
mod netz;
mod pakete;
mod protokoll;
mod prozess;
mod selbstupdate;
mod speicher;
mod system;
mod threads;
mod vergleich;
mod vorgang;
mod waechter;
mod zeit;

use fenster::Fenster;
use kern::{Art, Geteilt, Steuerung};
use protokoll::Zeile;
use std::time::Duration;
use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
use windows_sys::Win32::System::Threading::CreateMutexW;

fn main() -> eframe::Result {
    let argv: Vec<String> = std::env::args().collect();
    if befehlszeile::ausfuehren(&argv) {
        return Ok(());
    }
    #[cfg(debug_assertions)]
    if let Some(i) = argv.iter().position(|a| a == "--bilder") {
        return ui::bilder::rendern(&argv[i + 1], argv.get(i + 2).map_or("1200x780", String::as_str));
    }
    // nach einem Update erst weitermachen, wenn die alte Version beendet ist
    let nach_update = selbstupdate::Wieder::lesen(&argv);
    if let Some((pid, _)) = &nach_update {
        selbstupdate::warten_auf(*pid);
    }
    if !erste_instanz() {
        // die laufende holt ihr Fenster nach vorn
        let port = konfig::modelle_laden().api_port;
        let _ = netz::agent_lokal(Duration::from_secs(2)).post(&format!("http://127.0.0.1:{port}/fenster")).send_empty();
        return Ok(());
    }
    selbstupdate::aufraeumen();
    let (fenster, wuensche) = Fenster::neu();
    let (z, kern) = kern::starten(fenster.clone());
    abstuerze_melden(z.clone());
    z.log(format!("{} v{} gestartet", konfig::NAME, selbstupdate::version()), Art::Info);
    waechter::starten(z.clone());
    dienste_starten(&z, &kern, &fenster);
    if let Some((_, wieder)) = nach_update {
        wieder.ausfuehren(&z, &kern);
    }
    schnellchat::starten(z.clone());
    tray::starten(z.clone(), kern.clone(), fenster.clone());
    let versteckt = argv.iter().any(|a| a == "--versteckt");
    let ende = ui::oeffnen(z.clone(), kern, fenster, wuensche, versteckt);
    z.log(format!("{} beendet", konfig::NAME), Art::Info);
    ende
}

/// Stuerzt ein Thread ab, steht der Grund im Protokoll; eine Konsole, die ihn zeigen koennte, gibt es nicht
fn abstuerze_melden(z: Geteilt) {
    std::panic::set_hook(Box::new(move |absturz| {
        let zeile = Zeile::neu(&format!("Programmfehler: {absturz}"), Art::Fehler);
        protokoll::schreiben(&zeile);
        // ins Fenster ueber einen anderen Thread: Der abstuerzende haelt vielleicht gerade die Sperre des Zustands
        let z = z.clone();
        std::thread::spawn(move || z.aendern(|z| z.zeile(zeile)));
    }));
}

/// false, wenn Llama Control schon laeuft
fn erste_instanz() -> bool {
    // ein Testlauf mit eigenem Datenordner darf daneben laufen
    let test = cfg!(debug_assertions) && std::env::var_os("LLAMA_CONTROL_DATEN").is_some();
    let name = system::breit(if test { "Local\\LlamaControlTest" } else { "Local\\LlamaControl" });
    // die Sperre bleibt bis zum Programmende bestehen
    unsafe {
        CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        GetLastError() != ERROR_ALREADY_EXISTS
    }
}

/// API, Weiche, audio.cpp und LiteLLM
fn dienste_starten(z: &Geteilt, kern: &Steuerung, fenster: &Fenster) {
    let port = konfig::modelle_laden().api_port;
    z.aendern(|z| z.api_port = port);
    if let Err(e) = api::starten(port, z.clone(), kern.clone(), fenster.clone()) {
        let meldung = format!("API-Port {port} belegt ({e}) – läuft schon eine andere Steuerung?");
        z.aendern(|z| z.api_meldung = Some(meldung));
    }
    let port = konfig::einstellungen_laden().weiche_port;
    if let Err(e) = weiche::starten(port, z.clone(), kern.clone()) {
        z.log(format!("Weiche: Port {port} belegt ({e})"), Art::Warn);
    }
    if let Err(e) = audio::starten(z.clone(), kern.clone()) {
        z.log(format!("audio.cpp: Port belegt ({e})"), Art::Warn);
    }
    // beim Start und danach alle 6 Stunden: neue Modelle der Anbieter holen; Neustart nur bei Aenderung
    let z = z.clone();
    threads::regelmaessig(6, move || {
        litellm::aktualisieren(&z);
        true
    });
}
