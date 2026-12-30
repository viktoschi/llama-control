//! Aufrufe ohne das Hauptfenster: `--mcp`, `--websuche`, `--arbeitsordner <Ordner>`, `--bildwerkzeug <Port>`,
//! `--schnellchat`, `--plan [Modell-id]`, `--update-pruefen`. In Debug-Builds auch `--einrichten …` (Schritte der
//! Einrichtung) und der Ersatz fuer llama-server und audio.cpp (`attrappe`).

use crate::analyse::Analyse;
use crate::konfig::{self, Modell};
use crate::speicher::{Speicher, gb};
use crate::{arbeitsordner, bildwerkzeug, llamacpp, mcp, plan, startbefehl, ui, websuche};
use std::time::Instant;

/// Fuehrt einen solchen Aufruf aus; false, wenn das Fenster gemeint ist
pub fn ausfuehren(argv: &[String]) -> bool {
    let stelle = |name: &str| argv.iter().position(|a| a == name);
    #[cfg(debug_assertions)]
    if crate::attrappe::aktiv() {
        if stelle("--version").is_some() {
            println!("audio.cpp 0.9.8");
            return true;
        }
        if stelle("--alias").is_some() {
            crate::attrappe::lauf(argv);
            return true;
        }
        if stelle("--ui-management").is_some() {
            crate::attrappe::audio_lauf(argv);
            return true;
        }
    }
    #[cfg(debug_assertions)]
    if let Some(i) = stelle("--einrichten") {
        einrichten(&argv[i + 1..]);
        return true;
    }
    if stelle("--mcp").is_some() {
        mcp::lauf();
    } else if stelle("--websuche").is_some() {
        websuche::lauf();
    } else if let Some(i) = stelle("--bildwerkzeug") {
        bildwerkzeug::lauf(argv.get(i + 1).map_or("8098", String::as_str));
    } else if let Some(i) = stelle("--arbeitsordner") {
        if let Some(ordner) = argv.get(i + 1) {
            arbeitsordner::lauf(ordner.as_ref(), stelle(arbeitsordner::VERLASSEN).is_some());
        }
    } else if stelle("--schnellchat").is_some() {
        let _ = ui::schnellchat::oeffnen();
    } else if stelle("--update-pruefen").is_some() {
        print!("{}", llamacpp::pruefen_text());
    } else if let Some(i) = stelle("--plan") {
        plaene_ausgeben(argv.get(i + 1));
    } else {
        return false;
    }
    true
}

/// Analyse, Speicherplan und Befehl fuer ein Modell oder alle
fn plaene_ausgeben(nur: Option<&String>) {
    let s = Speicher::jetzt();
    let (gpu, ram) = ((gb(s.gpu_frei), gb(s.gpu_gesamt)), (gb(s.ram_frei), gb(s.ram_gesamt)));
    println!("GPU frei {} von {} GB, RAM frei {} von {} GB", gpu.0, gpu.1, ram.0, ram.1);
    for m in konfig::modelle_laden().modelle.iter().filter(|m| nur.is_none_or(|n| *n == m.id)) {
        println!("\n== {} ({})", m.anzeige(), m.id);
        let beginn = Instant::now();
        match Analyse::lesen(m) {
            Ok(a) => plan_ausgeben(m, &a, beginn.elapsed().as_millis(), &s),
            Err(e) => println!("  nicht lesbar: {e}"),
        }
    }
}

fn plan_ausgeben(m: &Modell, a: &Analyse, ms: u128, speicher: &Speicher) {
    println!(
        "  {} · {} · dicht {} GB · Experten {} GB · Engram {} {} GB · MTP {} · Attn-Schichten {}/{} · KV q8 {:.1} KiB/Token + Fenster {:.1} KiB × {} · Kontext max {} · Bild {} GB  ({ms} ms)",
        a.architektur,
        a.haupt_typ,
        gb(a.dicht_mib),
        gb(a.experten_mib),
        a.ple_typ,
        gb(a.ple_mib),
        a.hat_mtp,
        a.attn_schichten,
        a.schichten,
        a.kv_kib_q8,
        a.kv_swa_kib_q8,
        a.fenster,
        a.kontext_max,
        gb(a.mmproj_mib),
    );
    for f in &a.engramme {
        println!("  Engram: {} · {} GB", f.titel(), gb(f.mib));
    }
    if let Some(z) = &a.dflash {
        let alt = if z.veraltet { " · veraltet" } else { "" };
        println!("  {}: {} · {:.0} MiB · Tiefe bis {}{alt}", z.name, z.pfad.display(), z.mib + z.kv_mib, z.hoechstens);
    }
    let p = konfig::profil_zuletzt(m);
    let plan = plan::planen(m, a, &p, plan::messungen_laden().get(&m.id), speicher);
    println!(
        "  Profil {} · Kontext {} · Modus {} · Vorhersage {} · GPU {} GB · RAM {} GB · Cache {} MiB · KV {:.1} KiB ({}) · Ampel {:?}",
        p.name,
        p.kontext,
        plan.modus,
        plan.vorhersage.name(a),
        gb(plan.gpu_bedarf()),
        gb(plan.ram_bedarf()),
        plan.cache_mib,
        plan.kv_kib,
        plan.kv_quelle,
        plan.ampel()
    );
    for h in &plan.hinweise {
        println!("  Hinweis: {h}");
    }
    let server = llamacpp::server_finden().unwrap_or_default();
    println!("  {}", startbefehl::als_text(&server, &startbefehl::bauen(m, a, &p, &plan, &konfig::einstellungen_laden())));
}

/// `--einrichten llama | llama-version <Build> | selbstupdate <Modell> <Profil> | modelle <Ordner> | huggingface [Suchtext | anbieter/name] | vergleich <Modell-id> [aufgaben] | aufgaben <Port> [Durchgaenge [Name]] | litellm | litellm-version <Version> | comfy <Ordner> | tonmodell <Paket> | vorlagen [Suchtext] | entpacken <7z> <Ziel>`;
/// mit LLAMA_CONTROL_DATEN in einem Testordner
#[cfg(debug_assertions)]
fn einrichten(a: &[String]) {
    use crate::modelldownload::{Download, Lage};
    use crate::{audio, aufgaben, comfy, fenster, huggingface, kern, litellm, netz, pakete, selbstupdate, startmodelle};
    use crate::{vergleich::Vergleich, vorgang::Vorgang};
    use std::path::Path;
    let z = kern::Geteilt::default();
    let angabe = |i: usize| Path::new(a.get(i).map_or("", String::as_str));
    let ergebnis = Vorgang::default().ausfuehren("Start", |v| match a.first().map_or("", String::as_str) {
        "llama" => {
            let f = llamacpp::neueste_fassung()?;
            println!("{} {} {:?}", f.build, f.variante, f.pakete.iter().map(|p| &p.name).collect::<Vec<_>>());
            llamacpp::installieren(&pakete::alle_holen(&f.pakete, v)?)?;
            Ok(format!("{:?}", llamacpp::installierter_build()))
        }
        "llama-version" => {
            let f = llamacpp::fassung(a[1].parse().map_err(|_| "Build als Zahl angeben")?)?;
            println!("{:?}", f.pakete.iter().map(|p| &p.name).collect::<Vec<_>>());
            llamacpp::installieren(&pakete::alle_holen(&f.pakete, v)?)?;
            Ok(format!("{:?}", llamacpp::installierter_build()))
        }
        // neues Release laden, die eigene exe ersetzen und als neue Version mit diesem Modell und Profil starten
        "selbstupdate" => {
            let neu = selbstupdate::pruefen()?.ok_or("nichts Neues")?;
            let exe = selbstupdate::einspielen(&neu, v)?;
            let wieder = selbstupdate::Wieder { modell: Some((a[1].clone(), a[2].clone())), ..Default::default() };
            selbstupdate::neu_starten(&exe, &wieder)?;
            Ok(format!("v{} eingespielt", neu.version))
        }
        // danach soll audio.cpp noch laufen
        "tonmodell" => {
            let geladen = audio::modell_holen(&a[1], &a[1], v, &z)?;
            std::thread::sleep(std::time::Duration::from_secs(3));
            Ok(format!("{geladen} PID danach: {:?}", audio::pid()))
        }
        "modelle" => {
            konfig::ordner_setzen(|e| e.modell_ordner = a[1].clone());
            let mut d = konfig::modelle_laden();
            for p in konfig::bibliothek_durchsuchen(&d.modelle) {
                let m = konfig::modell_aus_datei(&p, &d.modelle);
                println!("{:60} {:>7} Bildteil {}", m.id, m.kontext, m.mmproj.is_some());
                d.modelle.push(m);
            }
            konfig::modelle_speichern(&d)?;
            Ok(d.modelle.len().to_string())
        }
        "startmodell" => {
            let download = Download::neu(z.clone(), konfig::daten_pfad("download.json"));
            download.starten(startmodelle::ALLE[a.get(1).and_then(|n| n.parse().ok()).unwrap_or(0)].auftrag())?;
            while let Some(s) = download.stand().filter(|s| s.lage != Lage::Fertig) {
                if let Lage::Angehalten(grund) = s.lage {
                    return Err(grund.unwrap_or_default());
                }
                println!("{}", s.text());
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
            let fertig = download.abholen().ok_or("nicht geladen")?;
            let mut d = konfig::modelle_laden();
            d.modelle.push(fertig.eintrag(&d.modelle));
            konfig::modelle_speichern(&d).map(|()| fertig.modell().display().to_string())
        }
        // Suchergebnisse oder die Fassungen eines Modells, und wie sie auf diesen PC passen; laedt nichts
        "huggingface" => {
            let text = a.get(1).map_or("", String::as_str);
            if !text.contains('/') {
                let treffer = huggingface::suchen(text)?;
                treffer.iter().for_each(|t| println!("{t:?}"));
                return Ok(treffer.len().to_string());
            }
            let p = huggingface::projekt(text)?;
            let s = Speicher::jetzt().an_gewoehnlichen_tagen();
            let eignung: Vec<_> = p.fassungen.iter().map(|f| plan::eignung(&f.analyse, &s)).collect();
            for (f, e) in p.fassungen.iter().zip(&eignung) {
                let (dicht, experten, engram) = (gb(f.analyse.dicht_mib), gb(f.analyse.experten_mib), gb(f.analyse.ple_mib));
                println!("{:24} {:>6} GB (dicht {dicht}, Experten {experten}, Engram {engram}) {e:?}", f.name, gb(f.mib()));
            }
            println!("Lizenz {}, Bildteil {:?}, llama.cpp zu alt: {}", p.lizenz, p.bildteil, p.llama_zu_alt);
            Ok(format!("{:?}", huggingface::empfohlen(&p.fassungen, &eignung, s.gpu_gesamt > 0.0).map(|i| &p.fassungen[i].name)))
        }
        // alle Profile dieses Modells mit dem echten llama-server messen
        "vergleich" => {
            let modell = konfig::modell_finden(a.get(1).map_or("", String::as_str))?;
            let (zustand, kern) = kern::starten(fenster::Fenster::neu().0);
            let vergleich = Vergleich::neu(zustand.clone(), kern.clone(), konfig::daten_pfad("vergleiche.json"));
            let profile = konfig::profile_liste(&modell).iter().map(|n| konfig::profil_laden(&modell, n)).collect();
            vergleich.starten(&modell, profile, a.get(2).is_some());
            let mut zuletzt = String::new();
            loop {
                std::thread::sleep(std::time::Duration::from_millis(50));
                let stand = vergleich.vorgang.stand();
                if let Some(ergebnis) = stand.ergebnis {
                    zustand.lesen().protokoll.iter().for_each(|zeile| println!("  {}", zeile.ohne_tag()));
                    let _ = kern.beenden().recv();
                    return ergebnis;
                }
                if let Some(text) = stand.arbeit.filter(|t| *t != zuletzt) {
                    println!("{text}");
                    zuletzt = text;
                }
            }
        }
        // die Aufgaben mit einem llama-server, der schon laeuft; zeigt bei jeder misslungenen den Ablauf
        "aufgaben" => {
            let url = format!("http://127.0.0.1:{}/v1/chat/completions", a[1]);
            let mut stand = aufgaben::Stand::default();
            for keim in 1..=a.get(2).and_then(|n| n.parse().ok()).unwrap_or(1) {
                for aufgabe in aufgaben::ALLE.iter().filter(|x| a.get(3).is_none_or(|nur| x.name.contains(nur.as_str()))) {
                    let (beginn, mut ablauf) = (Instant::now(), Vec::new());
                    let ergebnis = aufgabe.loesen(keim, |anfrage| {
                        let gesagt = anfrage["messages"].as_array().cloned().unwrap_or_default();
                        let antwort = netz::json(netz::agent_lokal(std::time::Duration::from_secs(300)).post(&url).send_json(&anfrage));
                        ablauf = gesagt;
                        ablauf.extend(antwort.iter().map(|a| a["choices"][0]["message"].clone()));
                        antwort
                    })?;
                    println!("{keim} {:20} {ergebnis:?} {:.1} s", aufgabe.name, beginn.elapsed().as_secs_f64());
                    if ergebnis.is_err() {
                        for n in ablauf.iter().skip(1) {
                            let rufe = n["tool_calls"].as_array().into_iter().flatten().map(|r| r["function"].to_string());
                            let text = rufe.fold(format!("{} {}", n["role"], n["content"]), |text, ruf| text + "\n      -> " + &ruf);
                            println!("    {}", text.chars().take(900).collect::<String>());
                        }
                    }
                    stand.eintragen(aufgabe, ergebnis, beginn.elapsed().as_secs_f64());
                }
            }
            Ok(format!("{} von {} in {:.0} s", stand.geschafft(), stand.versucht, stand.sekunden))
        }
        "litellm" => litellm::einrichten(v, &z),
        "litellm-version" => litellm::installieren(&a[1], &z),
        "comfy" => comfy::uebernehmen(angabe(1)),
        // gefundene Bildmodelle und ihre Arbeitsablaeufe, zum Pruefen mit ComfyUI
        "bildmodelle" => {
            let fund = comfy::neue_bildmodelle(&comfy::einstellungen_laden(), &[]);
            let auftrag = comfy::Auftrag { prompt: "a red apple".into(), breite: 832, hoehe: 1216, anzahl: 1, seed: 1 };
            for m in &fund.neu {
                println!("{}", serde_json::json!({"modell": m, "ablauf": comfy::arbeitsablauf(m, &auftrag)}));
            }
            Ok(format!("{:?}", fund.unvollstaendig))
        }
        // was ComfyUI an Vorlagen mitbringt: Dateien da/noetig, GB, Name, Titel
        "vorlagen" => {
            let mut alle = comfy::vorlagen(&comfy::einstellungen_laden())?;
            alle.retain(|m| m.passt_zu(a.get(1).map_or("", String::as_str)));
            for m in &alle {
                let da = m.dateien.len() - m.fehlende().count();
                println!("{:?} {da}/{} {} {} | {}", m.gebiet, m.dateien.len(), m.rest() >> 30, m.name, m.titel);
            }
            Ok(format!("{} Vorlagen", alle.len()))
        }
        "entpacken" => pakete::siebenz_entpacken(angabe(1), angabe(2), v).map(|()| format!("{:?}", v.stand().fortschritt)),
        x => Err(format!("unbekannt: {x}")),
    });
    println!("{ergebnis:?}");
    z.lesen().protokoll.iter().for_each(|zeile| println!("  {}", zeile.ohne_tag()));
    litellm::stoppen();
}
