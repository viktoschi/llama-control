//! Bedient die ganze Oberflaeche ohne Fenster: sucht Elemente ueber ihren Namen (wie ein Vorleseprogramm), klickt
//! und tippt, und sieht nach, was in den Dateien steht und welche Befehle der Kern bekommt.
//! Laeuft in einem eigenen Prozess mit eigenem Datenordner, damit nie echte Daten beruehrt werden.

use super::{App, MIN_BREITE};
use crate::comfy::{self, BildEinstellungen};
use crate::gguf::tests::{beispiel, dflash, embedding};
use crate::huggingface::tests::nachgebaut;
use crate::kern::{Befehl, Geteilt, Steuerung};
use crate::konfig;
use crate::litellm;
use eframe::egui::{self, Event, Key, Role, accesskit::Node};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[test]
fn bedienen() {
    let eigener = std::env::temp_dir().join(format!("llama_control_klick_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&eigener);
    // lange Pfade duerfen keine Knoepfe aus dem Fenster schieben
    let ordner = eigener.join("Ein ziemlich langer Ordnername, wie ihn manche haben").join("und noch einer darunter");
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let adresse = format!("http://{}", server.server_addr().to_ip().unwrap());
    std::thread::spawn(move || nachgebaut(server));
    let test = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["ui::klicktest::im_eigenen_prozess", "--exact", "--ignored", "--nocapture"])
        .env("LLAMA_CONTROL_DATEN", &ordner)
        .env("LLAMA_TEST_HUGGINGFACE", adresse)
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&eigener);
    let (aus, fehler) = (String::from_utf8_lossy(&test.stdout), String::from_utf8_lossy(&test.stderr));
    assert!(test.status.success() && aus.contains("1 passed"), "{aus}\n{fehler}");
}

#[test]
#[ignore = "braucht einen eigenen Datenordner; `bedienen` startet ihn"]
fn im_eigenen_prozess() {
    let Some(ordner) = std::env::var_os("LLAMA_CONTROL_DATEN").map(PathBuf::from) else { return };
    assert!(ordner.starts_with(std::env::temp_dir()));
    let mut p = Probe::neu(&ordner);
    erster_start(&mut p, &ordner);
    modelle_hinzufuegen(&mut p, &ordner);
    download_unterbrechen(&mut p, &ordner);
    profile(&mut p, &ordner);
    vorhersage(&mut p, &ordner);
    vergleichen(&mut p);
    verschobene_dateien(&mut p, &ordner);
    hilfsmodelle(&mut p, &ordner);
    starten_und_wechseln(&mut p);
    einstellungen(&mut p);
    litellm_formulare(&mut p, &ordner);
    comfy_formulare(&mut p);
    comfy_vorlagen(&mut p);
    audio_reiter(&mut p, &ordner);
}

// ---------------------------------------------------------------- Ablauf

fn erster_start(p: &mut Probe, ordner: &Path) {
    assert!(p.sichtbar("Willkommen bei Llama Control"));
    p.klick("Los geht’s");
    assert!(p.sichtbar("Willkommen bei Llama Control"), "ohne Modell geht es nicht weiter");
    assert!(p.sichtbar("MiniCPM5 1B (0,7 GB)") && p.sichtbar("MiniCPM5 2B (1,6 GB)"));
    p.klick("2 übernehmen");
    let ids: Vec<String> = konfig::modelle_laden().modelle.into_iter().map(|m| m.id).collect();
    assert_eq!(ids, ["alpha", "beta"]);
    p.klick("Los geht’s");
    p.warten_auf("Speicherplan");

    // spaeter kommt noch eins dazu; gefunden heisst noch nicht uebernommen
    std::fs::write(ordner.join("modelle").join("gamma.gguf"), beispiel()).unwrap();
    p.klick("Modelle hinzufügen");
    assert!(p.sichtbar("Auf diesem PC") && p.sichtbar("0 übernehmen") && !p.sichtbar("Speicherplan"));
    p.klick("gamma.gguf");
    p.klick("1 übernehmen");
    assert_eq!(konfig::modelle_laden().modelle.len(), 3);
    p.warten_auf("Speicherplan");
    assert!(!p.sichtbar("Auf diesem PC") && p.app.modell().unwrap().id == "gamma", "das neue ist zu sehen");
}

/// Bei einem nachgebauten Hugging Face suchen, ansehen und herunterladen
fn modelle_hinzufuegen(p: &mut Probe, ordner: &Path) {
    p.klick("Modelle hinzufügen");
    assert!(p.sichtbar("Keine neuen Modelle in diesem Ordner.") && p.sichtbar("MiniCPM5 1B (0,7 GB)"));
    p.klick("Beliebte zeigen");
    p.warten_auf("Winzig-GGUF");
    assert!(p.sichtbar("test · 1,3 Mio. Downloads · 28.12.2026") && p.sichtbar("etwa 0,5 GB") && p.sichtbar("nur mit Konto"));
    p.klick("Name oder Link, etwa „gemma 4“");
    p.tippen("nichts");
    p.taste(Key::Enter);
    p.warten_auf("Nichts gefunden. Versuch es mit weniger oder mit englischen Wörtern.");
    p.klick("nichts");
    p.taste(Key::End);
    (0..6).for_each(|_| p.taste(Key::Backspace));
    assert!(p.sichtbar("MiniCPM5 1B (0,7 GB)"), "leeres Feld: wieder wie am Anfang");
    p.klick("Beliebte zeigen");
    p.warten_auf("Nur-mit-Konto-GGUF");
    p.klick("Nur-mit-Konto-GGUF");
    p.warten_bis("nur mit einem Konto", |p| p.mit_text("Dieses Modell gibt es nur mit einem Konto"));
    p.klick("Zurück zur Suche");
    p.klick("Winzig-GGUF");
    p.warten_auf("passt ganz auf die Grafikkarte");
    assert!(p.sichtbar("Q4_K_M · 0,0 GB") && p.sichtbar("test · Lizenz mit · Kontext bis 256K · versteht Bilder"));
    p.klick("Alle Fassungen");
    assert!(p.sichtbar("Q4_K_M herunterladen"));
    p.klick("Herunterladen");
    p.warten_auf("Winzig-Q4_K_M ist geladen und steht in der Liste.");
    assert!(p.sichtbar("Steht schon in der Liste.") && !ordner.join("download.json").exists());
    p.klick("Anzeigen");
    let neu = p.app.modell().unwrap().clone();
    assert_eq!(
        (neu.id.as_str(), neu.datei.as_str()),
        ("winzig-q4_k_m", ordner.join(r"modelle\Winzig-GGUF\Winzig-Q4_K_M.gguf").to_str().unwrap())
    );
    assert!(neu.mmproj.unwrap().ends_with("mmproj-F16.gguf") && !p.sichtbar("Auf diesem PC"));
    p.klick("Modelle hinzufügen");
    assert!(p.sichtbar("Keine neuen Modelle in diesem Ordner."));
    p.klick("Schließen");

    // danach wieder weg, die uebrigen Schritte zaehlen drei Modelle
    std::fs::remove_dir_all(ordner.join("modelle").join("Winzig-GGUF")).unwrap();
    p.app.modelle_entfernen(&[neu.id]);
    p.ruhe();
}

/// Ein Download laesst sich anhalten, fortsetzen und verwerfen
fn download_unterbrechen(p: &mut Probe, ordner: &Path) {
    let merkzettel = ordner.join("download.json");
    let halbe = ordner.join(r"modelle\Langsam-GGUF\Langsam-Q4_K_M.gguf.teil");
    p.klick("Modelle hinzufügen");
    p.klick("Zurück zur Suche");
    p.klick("Langsam-GGUF");
    p.warten_auf("Herunterladen");
    p.klick("Herunterladen");
    for knopf in ["Anhalten", "Weiterladen", "Anhalten"] {
        p.warten_auf(knopf);
        assert!(merkzettel.exists());
        p.klick(knopf);
    }
    p.warten_auf("Weiterladen");
    assert!(halbe.exists() && p.app.modell().unwrap().id != "langsam-q4_k_m");
    p.klick("Verwerfen");
    assert!(p.mit_text("Was davon schon da ist"));
    p.klick("Abbrechen");
    assert!(halbe.exists() && p.sichtbar("Weiterladen"));
    p.klick("Verwerfen");
    p.klick("Verwerfen");
    assert!(!halbe.parent().unwrap().exists() && !merkzettel.exists() && !p.sichtbar("Weiterladen"));
    p.klick("Schließen");
}

fn profile(p: &mut Probe, ordner: &Path) {
    // Marken in der Liste erklaeren sich beim Zeigen
    p.ruhe();
    let moe = unterstes(p.finden("MoE").into_iter()).unwrap();
    p.bild(vec![Event::PointerMoved(moe)]);
    p.ruhe();
    let erklaert = p.knoten.iter().filter_map(|k| k.label().or(k.value())).any(|t| t.starts_with("Mixture of Experts"));
    assert!(erklaert, "Hinweis zu MoE fehlt");
    let datei = |name: &str| ordner.join("profile").join("alpha").join(format!("{name}.json"));
    p.klick("alpha");
    p.klick("Neues Profil mit den aktuellen Werten");
    p.klick("Anlegen");
    assert!(p.sichtbar("Anlegen"), "ohne Namen passiert nichts");
    p.tippen("Lange Texte");
    p.klick("Anlegen");
    assert!(datei("Lange Texte").exists() && !p.sichtbar("Anlegen"));
    assert_eq!(p.app.profil.name, "Lange Texte");

    p.klick("Weitere Einstellungen");
    p.klick("vor der Antwort nachdenken");
    assert!(!p.app.profil.denken && p.sichtbar("geändert"));
    p.klick("Verwerfen");
    assert!(p.app.profil.denken && !p.sichtbar("geändert"));
    p.klick("vor der Antwort nachdenken");
    p.klick("f16");
    p.klick("Speichern");
    let m = p.app.modell().unwrap().clone();
    let gespeichert = konfig::profil_laden(&m, "Lange Texte");
    assert_eq!((gespeichert.denken, gespeichert.kv.as_str()), (false, "f16"));

    // anderes Profil waehlen und zurueck; das zuletzt benutzte gilt auch fuer Anfragen
    p.klick_liste("Lange Texte", "Standard");
    assert!(p.app.profil.denken);
    p.klick_liste("Standard", "Lange Texte");
    assert_eq!(konfig::profil_zuletzt(&m).kv, "f16");

    p.klick("Profil löschen");
    p.klick("Abbrechen");
    assert!(datei("Lange Texte").exists());
    p.klick("Profil löschen");
    p.klick("Löschen");
    assert!(!datei("Lange Texte").exists());
    assert_eq!((p.app.profil.name.as_str(), p.sichtbar("Löschen")), ("Standard", false));

    // mit der Eingabetaste anlegen, mit Escape abbrechen
    p.klick("Neues Profil mit den aktuellen Werten");
    p.tippen("Kurz");
    p.taste(Key::Enter);
    assert!(datei("Kurz").exists() && !p.sichtbar("Anlegen"));
    p.klick("Neues Profil mit den aktuellen Werten");
    p.taste(Key::Escape);
    assert!(!p.sichtbar("Anlegen"));
}

/// Eine DFlash2-Datei neben dem Modell faellt von selbst auf und steht dann zur Wahl
fn vorhersage(p: &mut Probe, ordner: &Path) {
    const ZEILE: &str = "Schneller decodieren";
    let datei = ordner.join("modelle").join("dflash2.gguf");
    p.klick("alpha");
    assert!(p.sichtbar("Genauigkeit KV-Cache") && !p.sichtbar(ZEILE));
    std::fs::write(&datei, dflash(4096, 300, 1)).unwrap();
    p.dateien_pruefen();
    p.warten_auf(ZEILE);
    assert!(!p.sichtbar("MTP") && p.sichtbar("Tiefe"));
    p.klick_neben(ZEILE, "Aus");
    assert_eq!((p.app.profil.mtp.as_str(), p.sichtbar("Tiefe")), ("aus", false));
    p.klick_neben(ZEILE, "DFlash2");
    assert_eq!((p.app.profil.mtp.as_str(), p.sichtbar("Tiefe")), ("dflash", true));

    // ohne die Datei gilt „Auto“, und der Speicherplan sagt es
    std::fs::remove_file(datei).unwrap();
    p.dateien_pruefen();
    let fehlt = "Im Ordner des Modells liegt keine passende DFlash2-Datei";
    p.warten_bis(fehlt, |p| p.mit_text(fehlt));
    p.klick_neben(ZEILE, "Auto");
    assert!(!p.mit_text(fehlt) && !p.sichtbar(ZEILE) && !p.sichtbar("geändert"));
}

/// Zwei Profile messen lassen; den Kern gibt es hier nicht, also bekommt er nur die Befehle
fn vergleichen(p: &mut Probe) {
    p.klick("alpha");
    p.klick_liste("Kurz", "Standard");
    p.klick("Vergleichen");
    assert!(p.sichtbar("Profile vergleichen") && !p.sichtbar("Speicherplan"));
    assert!(p.sichtbar("2 Profile messen") && p.finden("noch nicht gemessen").len() >= 2);
    p.klick("Standard");
    p.klick("Kurz");
    assert!(p.sichtbar("0 Profile messen"));
    p.klick("Kurz");
    p.klick("1 Profil messen");
    let mut befehl = || {
        let befehl = std::cell::RefCell::new(None);
        p.warten_bis("der nächste Befehl", |p| {
            let neu = p.befehl();
            let da = neu.is_some();
            *befehl.borrow_mut() = neu;
            da
        });
        befehl.into_inner().unwrap()
    };
    assert!(matches!(befehl(), Befehl::Probe { modell, profil } if modell == "alpha" && profil.name == "Kurz"));
    assert!(matches!(befehl(), Befehl::Stopp), "vorher lief nichts");
    p.warten_auf("1 Profil messen");
    assert!(p.sichtbar("Zeitüberschreitung in der Steuerung.") && p.sichtbar("noch nicht gemessen"), "der Grund steht in der Zeile");
    p.klick("Profil „Kurz“ öffnen");
    assert!(p.sichtbar("Speicherplan") && p.app.profil.name == "Kurz");
    p.klick("Vergleichen");
    p.klick("Schließen");
    assert!(p.sichtbar("Speicherplan"));
}

/// Verschobene Dateien zieht die Liste nach, geloeschte lassen sich herausnehmen
fn verschobene_dateien(p: &mut Probe, ordner: &Path) {
    let modelle = ordner.join("modelle");
    let vorher = konfig::modelle_laden();
    std::fs::create_dir(modelle.join("neuer Ordner")).unwrap();
    std::fs::rename(modelle.join("beta.gguf"), modelle.join("neuer Ordner").join("beta.gguf")).unwrap();
    p.dateien_pruefen();
    let datei = |id: &str| konfig::modell_finden(id).unwrap().datei;
    assert!(datei("beta").ends_with(r"neuer Ordner\beta.gguf") && !p.mit_text("Datei fehlt"), "{}", datei("beta"));

    let gamma = std::fs::read(modelle.join("gamma.gguf")).unwrap();
    std::fs::remove_file(modelle.join("gamma.gguf")).unwrap();
    p.dateien_pruefen();
    assert!(p.mit_text("Datei fehlt"));
    p.klick("gamma");
    assert!(p.mit_text("Die Datei ist nicht mehr da"));
    p.klick("Aus der Liste nehmen");
    assert!(konfig::modell_finden("gamma").is_err() && !p.mit_text("Datei fehlt"));

    // zurueck zum Stand davor, die uebrigen Schritte zaehlen drei Modelle
    std::fs::write(modelle.join("gamma.gguf"), gamma).unwrap();
    std::fs::rename(modelle.join("neuer Ordner").join("beta.gguf"), modelle.join("beta.gguf")).unwrap();
    konfig::modelle_speichern(&vorher).unwrap();
    p.app.neu_einlesen();
    p.klick("alpha");
}

/// Embedding und Reranker stehen unter den Sprachmodellen und haben eine eigene Ansicht
fn hilfsmodelle(p: &mut Probe, ordner: &Path) {
    let datei = ordner.join("modelle").join("sucher.gguf");
    std::fs::write(&datei, embedding()).unwrap();
    crate::hilfsmodelle::neu_suchen();
    p.ruhe();
    p.klick("sucher");
    assert!(p.mit_text("Adresse für Programme") && p.mit_text("gestoppt") && !p.mit_text("Speicherplan"));
    p.klick("Modelle hinzufügen");
    assert!(!p.mit_text("sucher.gguf"), "kein Sprachmodell");
    p.klick("alpha");
    assert!(p.mit_text("Speicherplan") && !p.mit_text("Adresse für Programme"));
    std::fs::remove_file(datei).unwrap();
    crate::hilfsmodelle::neu_suchen();
    p.ruhe();
    assert!(!p.mit_text("Hilfsmodelle"));
}

fn starten_und_wechseln(p: &mut Probe) {
    // genug Platz: sofort, mit den ungespeicherten Werten im Fenster
    p.klick("q4_0");
    p.klick("Starten");
    match p.befehl() {
        Some(Befehl::Start { modell, profil: Some(profil) }) => {
            assert_eq!((modell.as_str(), profil.name.as_str(), profil.kv.as_str()), ("alpha", "Kurz", "q4_0"))
        }
        b => panic!("{b:?}"),
    }
    // zu wenig: erst fragen
    p.speicher(1_500.0);
    p.klick("Starten");
    assert!(p.befehl().is_none() && p.sichtbar("Das Modell passt nicht in den freien Grafikspeicher"));
    p.klick("Abbrechen");
    p.klick("Starten");
    let kuerzen = p.name_mit("Kontext auf ");
    p.klick(&kuerzen);
    assert!(p.app.profil.kontext < 8192 && p.befehl().is_none());
    p.speicher(100.0);
    p.klick("Starten");
    p.klick("Trotzdem starten");
    assert!(matches!(p.befehl(), Some(Befehl::Start { .. })));
    p.klick("Verwerfen");

    // laeuft ein anderes, wird daraus ein Wechsel
    p.speicher(20_000.0);
    p.z.aendern(|z| {
        (z.laeuft, z.bereit) = (true, true);
        z.modell_id = Some("beta".into());
    });
    p.ruhe();
    p.klick("Zu diesem wechseln");
    assert!(matches!(p.befehl(), Some(Befehl::Wechsel { modell, .. }) if modell == "alpha"));
    p.klick("beta");
    p.klick("Neu starten");
    assert!(matches!(p.befehl(), Some(Befehl::Wechsel { modell, .. }) if modell == "beta"));
    assert!(p.mit_text("läuft auf Port"));
    p.z.aendern(|z| z.schlaeft = true);
    p.ruhe();
    assert!(p.mit_text("schläft auf Port") && !p.mit_text("läuft auf Port"));
    p.z.aendern(|z| z.schlaeft = false);
    p.klick("Stopp");
    assert!(matches!(p.befehl(), Some(Befehl::Stopp)));
    p.z.aendern(|z| z.laeuft = false);
    p.ruhe();
}

fn einstellungen(p: &mut Probe) {
    p.klick("Helles Design");
    assert!(!konfig::einstellungen_laden().dunkel && !p.z.lesen().dunkel);
    p.klick("Dunkles Design");
    assert!(p.z.lesen().dunkel);
    p.klick("Verstanden");
    assert_eq!(konfig::einstellungen_laden().hilfe_gelesen, ["Modelle"]);
    p.klick("Hilfe ausblenden");
    assert!(!p.sichtbar("Hilfe: Kontext"));
    p.klick("Hilfe und Einführungen zeigen");
    assert!(p.sichtbar("Hilfe: Kontext") && p.sichtbar("Verstanden"));
    p.klick("Einstellungen");
    p.klick_liste("30 Minuten", "5 Minuten");
    assert_eq!(konfig::einstellungen_laden().comfy_entladen_nach_min, 5);
    p.klick_liste("30 Minuten", "1 Stunde");
    let e = konfig::einstellungen_laden();
    assert_eq!((e.entladen_nach_min, e.comfy_entladen_nach_min), (60, 5), "getrennte Zeiten");
    p.klick("Websuche im Chat");
    assert!(konfig::einstellungen_laden().websuche);
    assert!(!p.sichtbar("Arbeitsordner"));
    p.klick("Agent-Modus");
    assert!(konfig::einstellungen_laden().agent);
    assert!(p.sichtbar("Arbeitsordner"));
    assert!(p.sichtbar("Mit der Websuche zusammen könnten Inhalte gelesener Dateien nach außen gelangen."));
    assert!(!konfig::einstellungen_laden().agent_verlassen, "nur mit eigenem Haken");
    p.klick("Darf den Arbeitsordner verlassen und Befehle ausführen");
    assert!(konfig::einstellungen_laden().agent_verlassen);
    p.klick("Agent-Modus");
    p.klick("Agent-Modus");
    let e = konfig::einstellungen_laden();
    assert!(e.agent && !e.agent_verlassen, "nach dem Ausschalten muss der Haken neu gesetzt werden");
    p.klick("Bei Anfragen laden");
    assert!(!konfig::einstellungen_laden().auto_wechsel);
    assert!(!p.sichtbar("Tastenkombination"), "der Schnellchat ist erst einmal aus");
    p.klick("Aus jedem Programm mit einer Tastenkombination öffnen");
    p.klick_liste("Alt + Leertaste", "Strg + Leertaste");
    let e = konfig::einstellungen_laden();
    assert_eq!((e.schnellchat, e.schnellchat_taste.as_str()), (true, "strg"));

    p.klick("Programme anschließen");
    assert!(p.mit_text("$env:ANTHROPIC_BASE_URL") && !p.mit_text("Das Profil"));
    let beta = konfig::modell_finden("beta").unwrap();
    konfig::profil_speichern(&beta, &konfig::Profil { kontext: 8192, ..konfig::profil_laden(&beta, "Standard") }).unwrap();
    p.ruhe();
    assert!(p.mit_text("Das Profil „Standard“ hat nur 8K Kontext"));
    konfig::profil_loeschen(&beta, "Standard").unwrap();
    p.klick("Codex");
    p.klick_liste("beta", "alpha");
    p.klick("Kopieren");
    assert!(p.kopiert.contains("model = \"alpha\"") && p.sichtbar("In die Zwischenablage kopiert"), "{}", p.kopiert);
    p.klick("Andere");
    p.klick("Kopieren");
    assert_eq!(p.kopiert, "http://127.0.0.1:8098/v1");
}

fn litellm_formulare(p: &mut Probe, ordner: &Path) {
    p.klick("LiteLLM");
    assert!(p.sichtbar("nicht installiert"));
    let exe = ordner.join("litellm").join("venv").join("Scripts").join("litellm.exe");
    std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
    std::fs::write(exe, "").unwrap();
    p.ruhe();

    p.klick("Anbieter");
    p.klick("Schlüssel hinzufügen");
    p.klick("NAME_DES_SCHLUESSELS");
    p.tippen("MEIN_KEY");
    p.klick("Schlüssel einfügen");
    p.tippen("geheim");
    p.klick("Anzeigen");
    // ein anderer Reiter darf das Ungespeicherte nicht verlieren
    p.klick("Übersicht");
    p.klick("Anbieter");
    p.klick("Anbieter hinzufügen");
    assert!(p.sichtbar("nicht gespeichert"));
    p.speichern();
    assert_eq!(litellm::env_datei().get("MEIN_KEY").map(String::as_str), Some("geheim"));
    p.klick_liste("keiner", "MEIN_KEY");
    p.klick("automatisch holen");
    p.speichern();
    let anbieter = litellm::anbieter_laden().anbieter;
    assert_eq!((anbieter.len(), anbieter[0].schluessel_env.as_str(), anbieter[0].modelle_holen), (1, "MEIN_KEY", false));

    p.klick("Übersicht");
    p.klick("Modelle");
    p.klick("lokal/alpha");
    p.taste(Key::End);
    p.tippen("-x");
    p.speichern();
    let namen: Vec<Option<String>> = konfig::modelle_laden().modelle.into_iter().map(|m| m.litellm_name).collect();
    assert_eq!(namen, [Some("lokal/alpha-x".into()), None, None], "die Vorgabe wird nicht gespeichert");
    p.klick("Verbrauch");
    assert!(p.sichtbar("Noch keine Anfragen in diesem Zeitraum"));
    p.app.dienste.reiter_waehlen(super::dienste::Dienst::LiteLLM, 4); // „Protokoll“ heisst auch der Knopf unten
    p.ruhe();
    p.klick("config.yaml");
}

fn comfy_formulare(p: &mut Probe) {
    let einstellungen = comfy::einstellungen_laden;
    let ordner = konfig::daten_pfad(comfy::ORDNER);
    for datei in ["python_embeded/python.exe", "ComfyUI/main.py"] {
        std::fs::create_dir_all(ordner.join(datei).parent().unwrap()).unwrap();
        std::fs::write(ordner.join(datei), "").unwrap();
    }
    let loras = ordner.join("ComfyUI").join("models").join("loras");
    std::fs::create_dir_all(loras.join("unter")).unwrap();
    std::fs::write(loras.join("unter").join("stil.safetensors"), "").unwrap();
    comfy::uebernehmen(&konfig::daten_ordner()).unwrap();

    p.klick("ComfyUI");
    p.klick("Startoptionen"); // der Knopf in der Uebersicht, er steht unter dem Reiter
    assert!(p.sichtbar("Alle Optionen"));
    // gewaehlt gilt der Modellordner sofort
    p.app.dienste.comfy_modelle_gewaehlt(loras.to_string_lossy().into_owned());
    p.warten_auf("Standard");
    p.warten_auf("Gespeichert.");
    assert_eq!(einstellungen().modell_ordner, loras.to_string_lossy());
    p.klick("Standard");
    p.warten_auf("Gespeichert.");
    assert!(einstellungen().modell_ordner.is_empty() && !p.sichtbar("nicht gespeichert"));
    p.klick("Minimal");
    p.klick("Bild schon beim Rechnen zeigen");
    p.speichern();
    let a = einstellungen().comfy_argumente;
    assert!(a.contains(&"--novram".into()) && a.ends_with(&["--preview-method".into(), "auto".into()]), "{a:?}");
    p.klick("Automatisch");
    p.klick("Zurücksetzen");
    p.speichern();
    assert_eq!(einstellungen().comfy_argumente, comfy::argumente_vorgabe());

    p.klick("Bildmodelle");
    p.klick("Bildmodell hinzufügen");
    p.klick_liste("keins", r"unter\stil.safetensors");
    p.speichern();
    let BildEinstellungen { bildmodelle, .. } = einstellungen();
    let loras: Vec<&str> = bildmodelle.iter().map(|m| m.lora.as_str()).collect();
    assert!(loras.contains(&r"unter\stil.safetensors") && bildmodelle[1].id == "flux3-klein-neu", "{loras:?}");

    // ein SDXL-Checkpoint wird am Inhalt erkannt und steht nach dem Speichern in der Liste
    let kopf = r#"{"conditioner.embedders.1.x":{}}"#;
    let checkpoints = ordner.join("ComfyUI").join("models").join("checkpoints");
    std::fs::create_dir_all(&checkpoints).unwrap();
    std::fs::write(checkpoints.join("Mein Pony.safetensors"), [&(kopf.len() as u64).to_le_bytes()[..], kopf.as_bytes()].concat()).unwrap();
    p.klick("Bildmodelle suchen");
    assert!(p.sichtbar("1 Bildmodelle gefunden. „Speichern“ übernimmt sie."));
    p.speichern();
    let neu = einstellungen().bildmodelle.pop().unwrap();
    assert_eq!((neu.id.as_str(), neu.art, neu.cfg), ("mein-pony", comfy::Familie::Sdxl, 6.0));
}

/// Eine Vorlage aussuchen und ihre Modelldateien laden
fn comfy_vorlagen(p: &mut Probe) {
    let ordner = konfig::daten_pfad(comfy::ORDNER);
    let modelle = ordner.join("ComfyUI").join("models");
    comfy::tests_vorlagen::beispiel(&ordner);
    p.klick("Vorlagen");
    p.warten_auf("Kleiner Film");
    assert!(p.sichtbar("Kleiner Film zum Testen") && !p.sichtbar("Nur in der Cloud") && !p.sichtbar("Kleines Bild"));
    p.klick("Bild");
    assert!(p.sichtbar("Kleines Bild") && !p.sichtbar("Kleiner Film"));
    p.klick("Video");
    p.klick("Suchen, etwa „Lip-Sync“ oder „Wan“");
    p.tippen("konto");
    assert!(p.sichtbar("Film mit Konto") && !p.sichtbar("Kleiner Film"));

    // was ein Konto braucht, laesst sich von hier nicht laden
    p.klick("Film mit Konto");
    p.warten_auf("0,0 GB, nur mit Konto");
    assert!(p.mit_text("Eine Datei gibt es nur mit einem Konto") && !p.sichtbar("Herunterladen · 0,0 GB"));
    p.klick("Zurück zu den Vorlagen");
    p.klick("konto");
    p.taste(Key::End);
    (0..5).for_each(|_| p.taste(Key::Backspace));

    p.klick("Kleiner Film");
    p.warten_auf("Herunterladen · 0,0 GB");
    assert!(p.sichtbar("film.safetensors") && p.sichtbar("text_encoders") && p.sichtbar("Anleitung") && p.sichtbar("In ComfyUI öffnen"));
    p.klick("Herunterladen · 0,0 GB");
    p.warten_auf("auf diesem PC");
    p.warten_bis("alles geladen", |p| !p.sichtbar("fehlt") && !p.sichtbar("Herunterladen · 0,0 GB"));
    for datei in [r"diffusion_models\film.safetensors", r"text_encoders\worte.safetensors", r"vae\bild.safetensors"] {
        assert_eq!(std::fs::read(modelle.join(datei)).unwrap(), [3; 3000], "{datei}");
    }
    assert!(!konfig::daten_pfad("download_comfy.json").exists());
    p.klick("Zurück zu den Vorlagen");
    assert!(p.sichtbar("auf diesem PC"), "in der Liste steht, was fertig ist");
}

fn audio_reiter(p: &mut Probe, ordner: &Path) {
    let programm = ordner.join("audio.cpp");
    p.klick("audio.cpp");
    assert!(p.sichtbar("nicht installiert") && p.sichtbar("Installieren") && !p.sichtbar("Vorlesen"));
    // wie nach der Installation, mit zwei Modellen
    crate::audio::tests::beispiel(&programm);
    std::fs::write(programm.join("audiocpp_server.exe"), "").unwrap();
    p.app.dienste.audio_ordner_gewaehlt();
    p.warten_auf("Chatterbox laden");
    assert!(["Vorlesen", "Mitschreiben", "Musik"].iter().all(|g| p.sichtbar(g)) && !p.sichtbar("Werkzeuge"), "davon ist keins da");
    assert!(p.sichtbar("Cohere Transcribe 2.0 Q8_0") && p.sichtbar("Nur Deutsch"));
    let anzahl = |name: &str| p.finden(name).len();
    assert_eq!(anzahl("Chatterbox"), anzahl("Pocket TTS Deutsch"), "vorgeschlagen und vorhanden: trotzdem nur einmal");
    assert!(p.sichtbar("ACE Music V1 Flash herunterladen") && !p.sichtbar("Chatterbox herunterladen"));
    assert!(p.sichtbar("TinyASR Deutsch/Französisch herunterladen") && p.sichtbar("41 MB"), "winzige Modelle stehen in MB");
    assert!(p.sichtbar("Meine Stimme laden") && !p.sichtbar("Anhören"), "selbst umgewandelt, noch nicht geladen");
    p.klick("Meine Stimme laden");
    p.warten_bis("Fehler in der Zeile", |p| p.mit_text("audio.cpp startet nicht"));
    p.app.dienste.audio.vorfuehren(Some("pocket_tts_german_q8_0"));
    p.warten_auf("161 von 292 MB");
    assert!(p.sichtbar("Download von Pocket TTS Deutsch abbrechen") && !p.sichtbar("Pocket TTS Deutsch herunterladen"));
    assert!(p.sichtbar("Chatterbox entladen") && p.sichtbar("Anhören") && p.sichtbar("Vera"), "die eigene Stimme zuerst");
    p.klick("Vera");
    p.klick("Beispiel 3 (Frau)");
    assert_eq!(konfig::einstellungen_laden().stimmen["chatterbox_q8_0"], "demo_3_woman");
    assert!(p.sichtbar("Beispiel 3 (Frau)") && !p.sichtbar("Vera"));
    assert!(p.sichtbar("Im Browser öffnen") && !p.sichtbar("Rechnet mit"), "die Einrichtung ist zugeklappt");
    p.klick("Einrichtung");
    p.klick("Prozessor");
    assert!(konfig::einstellungen_laden().audio_cpu);
    p.klick("Grafikkarte");
    assert!(!konfig::einstellungen_laden().audio_cpu);
    p.klick("Protokoll");
    p.klick("LiteLLM");
    p.klick("Übersicht");
    p.klick("Modelle");
    assert!(p.sichtbar("audio/chatterbox-q8-0") && p.sichtbar("audio/cohere-transcribe-2-q8-0"));
}

// ---------------------------------------------------------------- Bedienung

struct Probe {
    ctx: egui::Context,
    app: App,
    z: Geteilt,
    befehle: Box<dyn Fn() -> Option<Befehl>>,
    /// alles, was gerade zu sehen ist
    knoten: Vec<Node>,
    /// zuletzt in die Zwischenablage gelegt
    kopiert: String,
    zeit: f64,
}

impl Probe {
    /// Leerer PC mit zwei Modelldateien
    fn neu(ordner: &Path) -> Probe {
        let modelle = ordner.join("modelle");
        std::fs::create_dir_all(&modelle).unwrap();
        for name in ["alpha.gguf", "beta.gguf"] {
            std::fs::write(modelle.join(name), beispiel()).unwrap();
        }
        konfig::einstellungen_aendern(|e| e.litellm = false);
        // nie mit einem ComfyUI reden, das auf diesem PC gerade laeuft
        let b = BildEinstellungen { comfy_url: "http://127.0.0.1:9".into(), ..Default::default() };
        comfy::einstellungen_speichern(&b).unwrap();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let (steuerung, befehle) = Steuerung::aufzeichnen();
        let (_, wuensche) = std::sync::mpsc::channel();
        let z = Geteilt::default();
        let app = App::neu(&ctx, z.clone(), steuerung, crate::fenster::Fenster::neu().0, wuensche, false);
        let mut p = Probe { ctx, app, z, befehle: Box::new(befehle), knoten: Vec::new(), kopiert: String::new(), zeit: 0.0 };
        p.speicher(20_000.0);
        p
    }

    /// So viel Grafikspeicher ist frei
    fn speicher(&mut self, gpu_frei: f64) {
        self.z.aendern(|z| {
            let s = &mut z.speicher;
            (s.gpu_gesamt, s.gpu_frei, s.ram_gesamt, s.ram_frei) = (24_000.0, gpu_frei, 32_000.0, 20_000.0);
        });
        self.ruhe();
    }

    /// Das geschieht sonst alle paar Sekunden
    fn dateien_pruefen(&mut self) {
        self.app.fehlend_zeit = None;
        self.ruhe();
    }

    fn befehl(&self) -> Option<Befehl> {
        (self.befehle)()
    }

    fn bild(&mut self, events: Vec<Event>) {
        let flaeche = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(MIN_BREITE, 3000.0));
        let eingabe = egui::RawInput { screen_rect: Some(flaeche), time: Some(self.zeit), events, focused: true, ..Default::default() };
        self.zeit += 0.2;
        self.app.vorbereiten(&self.ctx);
        let mut aus = self.ctx.run_ui(eingabe, |ui| self.app.zeichnen(ui));
        aus.textures_delta.clear(); // malt hier niemand
        for befehl in &aus.platform_output.commands {
            if let egui::OutputCommand::CopyText(text) = befehl {
                self.kopiert.clone_from(text);
            }
        }
        self.knoten = aus.platform_output.accesskit_update.unwrap().nodes.into_iter().map(|(_, k)| k).collect();
    }

    /// Ein paar Bilder ohne Eingabe, bis Einblendungen und Aufklappen fertig sind
    fn ruhe(&mut self) {
        (0..4).for_each(|_| self.bild(Vec::new()));
        let rechts = |k: &&Node| k.bounds().is_some_and(|b| b.x1 > f64::from(MIN_BREITE) + 1.0);
        let zu_breit: Vec<_> = self.knoten.iter().filter(rechts).filter_map(|k| k.label().or(k.value())).collect();
        assert!(zu_breit.is_empty(), "ragt aus dem Fenster: {zu_breit:?}");
    }

    /// Elemente mit diesem Namen, Inhalt oder Vorschlagstext; Knoepfe beginnen oft mit einem Symbol
    fn finden(&self, name: &str) -> Vec<&Node> {
        let ohne_symbol = |t: &str| t.trim_start_matches(|c: char| ('\u{E000}'..='\u{F8FF}').contains(&c)).to_string();
        let passt = |k: &&Node| [k.label(), k.value(), k.placeholder()].into_iter().flatten().any(|t| ohne_symbol(t) == name);
        self.knoten.iter().filter(passt).collect()
    }

    fn sichtbar(&self, name: &str) -> bool {
        !self.finden(name).is_empty()
    }

    fn mit_text(&self, anfang: &str) -> bool {
        self.knoten.iter().filter_map(|k| k.label().or(k.value())).any(|t| t.starts_with(anfang))
    }

    /// Voller Name des Elements, das so beginnt
    fn name_mit(&self, anfang: &str) -> String {
        let alle = self.knoten.iter().filter_map(|k| k.label()).map(|t| t.trim_start_matches(|c: char| c as u32 >= 0xE000));
        alle.into_iter().find(|t| t.starts_with(anfang)).unwrap_or_else(|| panic!("„{anfang}…“ fehlt")).to_string()
    }

    /// Klickt das Element mit diesem Namen; gibt es mehrere, das unterste. Blosser Text zaehlt nur, wenn sonst nichts passt.
    fn klick(&mut self, name: &str) {
        let treffer = self.finden(name);
        let nur_text = |k: &&Node| matches!(k.role(), Role::Label | Role::TextRun);
        let bedienbar = unterstes(treffer.iter().copied().filter(|k| !nur_text(k)));
        let Some(pos) = bedienbar.or_else(|| unterstes(treffer.into_iter())) else {
            let da: Vec<_> = self.knoten.iter().filter_map(|k| k.label().or(k.value())).collect();
            panic!("„{name}“ ist nicht zu sehen, sondern: {da:?}");
        };
        self.klick_auf(pos);
    }

    /// Klickt von mehreren das Element auf der Hoehe dieser Beschriftung
    fn klick_neben(&mut self, beschriftung: &str, name: &str) {
        let hoehe = |k: &Node| k.bounds().map(|b| b.y0 + b.y1);
        let ziel = self.finden(beschriftung).into_iter().find_map(hoehe).unwrap_or_else(|| panic!("„{beschriftung}“ ist nicht zu sehen"));
        let abstand = |k: &&Node| hoehe(k).map_or(f64::MAX, |h| (h - ziel).abs());
        let naechstes = self.finden(name).into_iter().min_by(|a, b| abstand(a).total_cmp(&abstand(b)));
        let pos = unterstes(naechstes.into_iter()).unwrap_or_else(|| panic!("„{name}“ ist nicht zu sehen"));
        self.klick_auf(pos);
    }

    fn klick_auf(&mut self, pos: egui::Pos2) {
        let taste = |pressed| Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        self.bild(vec![Event::PointerMoved(pos)]);
        self.bild(vec![taste(true)]);
        self.bild(vec![taste(false)]);
        // Maus aus dem Weg, sonst verdecken Hinweise das naechste Ziel
        self.bild(vec![Event::PointerMoved(egui::pos2(1.0, 2999.0))]);
        self.ruhe();
    }

    /// Klappliste oeffnen, die gerade `jetzt` zeigt, und etwas anderes waehlen
    fn klick_liste(&mut self, jetzt: &str, neu: &str) {
        let listen = self.finden(jetzt).into_iter().filter(|k| k.role() == Role::ComboBox);
        let pos = unterstes(listen).unwrap_or_else(|| panic!("keine Klappliste mit „{jetzt}“"));
        self.klick_auf(pos);
        self.klick(neu);
    }

    /// In das Feld, das die Eingabe hat
    fn tippen(&mut self, text: &str) {
        self.bild(vec![Event::Text(text.into())]);
        self.ruhe();
    }

    fn taste(&mut self, key: Key) {
        for pressed in [true, false] {
            self.bild(vec![Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Default::default() }]);
        }
        self.ruhe();
    }

    /// „Speichern“ klicken und warten, bis die Arbeit dahinter fertig ist
    fn speichern(&mut self) {
        self.klick("Speichern");
        self.warten_auf("Gespeichert.");
        assert!(!self.sichtbar("nicht gespeichert"));
    }

    fn warten_auf(&mut self, name: &str) {
        self.warten_bis(name, |p| p.sichtbar(name));
    }

    fn warten_bis(&mut self, was: &str, da: impl Fn(&Probe) -> bool) {
        let beginn = Instant::now();
        while !da(self) {
            assert!(beginn.elapsed() < Duration::from_secs(20), "„{was}“ erscheint nicht");
            std::thread::sleep(Duration::from_millis(50));
            self.ruhe();
        }
    }
}

/// Mitte des untersten Elements
fn unterstes<'a>(knoten: impl Iterator<Item = &'a Node>) -> Option<egui::Pos2> {
    let b = knoten.filter_map(Node::bounds).max_by(|a, b| a.y0.total_cmp(&b.y0))?;
    Some(egui::pos2((b.x0 + b.x1) as f32 / 2.0, (b.y0 + b.y1) as f32 / 2.0))
}
