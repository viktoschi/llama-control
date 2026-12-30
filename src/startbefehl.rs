//! Der Aufruf von llama-server aus Modell, Profil und Speicherplan.

use crate::analyse::{Analyse, ZUSATZ_UBATCH};
use crate::arbeitsordner::{BEFEHL_SEKUNDEN, VERLASSEN};
use crate::argumente;
use crate::konfig::{self, Einstellungen, Modell, Profil};
use crate::plan::{Modus, Plan, Vorhersage};
use crate::{bildwerkzeug, weiche};
use serde_json::json;
use std::fmt::Display;
use std::path::Path;

/// Kuerzer schliefe das Modell schon ein, waehrend man seine Antwort liest; laenger muesste man auf jedes Bild warten
pub const SCHLAF_NACH_S: u64 = 45;

/// Eigene MCP-Server fuer den Chat, als Wert fuer `--mcp-servers-json`; alle sind diese exe
fn mcp_server(e: &Einstellungen) -> Option<String> {
    let exe = std::env::current_exe().unwrap_or_default();
    let mut server = serde_json::Map::new();
    if e.websuche {
        server.insert("exa".into(), json!({"command": exe, "args": ["--websuche"], "timeout_ms": 45_000}));
    }
    if e.bilder_chat {
        let argumente = ["--bildwerkzeug".to_string(), e.weiche_port.to_string()];
        server.insert("bild".into(), json!({"command": exe, "args": argumente, "timeout_ms": bildwerkzeug::SEKUNDEN * 1000}));
    }
    if e.agent {
        let mut argumente = vec!["--arbeitsordner".to_string(), konfig::arbeitsordner(e).display().to_string()];
        argumente.extend(e.agent_verlassen.then(|| VERLASSEN.to_string()));
        let ms = (BEFEHL_SEKUNDEN + 10) * 1000;
        server.insert("agent".into(), json!({"command": exe, "args": argumente, "timeout_ms": ms}));
    }
    (!server.is_empty()).then(|| json!({"mcpServers": server}).to_string())
}

/// Der Befehl fuers Protokoll: Schluessel aus den zusaetzlichen Argumenten gehoeren in keine Datei
pub fn ohne_schluessel(befehl: &str) -> String {
    let schluessel = regex::Regex::new(r#"(--api-key|--hf-token|-hft)\s+("[^"]*"|\S+)"#).unwrap();
    schluessel.replace_all(befehl, "$1 …").into_owned()
}

/// Woher Browser an einen llama-server schreiben duerfen (`--cors-origins`): nur von seinem eigenen Chat, der immer darf.
/// Der Name von Docker Desktop steht dabei, damit auch Container diesen PC unter ihm erreichen. Ohne die Angabe
/// beantwortet llama-server die Anfragen jeder Webseite.
pub fn erlaubte_herkunft(port: u16) -> String {
    format!("http://host.docker.internal:{port}")
}

/// Wie viele Zwischenstaende llama-server je Gespraech behaelt. Modelle mit eigenem Zustand (Qwen4) oder gleitendem Fenster
/// koennen nur von dort aus weiterlesen, sonst laesen sie den ganzen Text neu. Sie liegen im RAM, zaehlen aber nicht zum
/// Prompt-Cache: Bei Qwen4 sind es je Stand 70 MiB und dazu 5 KiB je Token, mit der Vorgabe von 32 also viele GB.
fn zwischenstaende(p: &Profil) -> i32 {
    (p.cache_ram_mib / 256).clamp(4, 32)
}

/// Argumente fuer llama-server, ohne den Programmnamen
pub fn bauen(modell: &Modell, a: &Analyse, p: &Profil, plan: &Plan, e: &Einstellungen) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    let mut add = |teile: &[&dyn Display]| v.extend(teile.iter().map(|t| t.to_string()));
    let q = &p.parameter;
    add(&[&"-m", &modell.datei]);
    if let Some(e) = &plan.engram {
        if let Some(pfad) = &e.pfad {
            add(&[&"--ple", &pfad.display()]);
        }
        add(&[&"--lazy-mode", &if p.engram_ablage == "ram" { "off" } else { "on" }]);
        add(&[&"-ot", &"per_layer_token_embd=CPU"]);
    }
    // Im Cache-Modus liegen die Experten bewusst eingeblendet im RAM (mmap). Sonst bliebe die Modelldatei dort nur im Weg,
    // deshalb laedt sie direkt (dio), auch am Zwischenspeicher von Windows vorbei: Sie wuerde daraus die Engram-Zeilen
    // verdraengen, und jede Antwort muesste sie wieder von der SSD lesen.
    let nur_cpu = plan.modus == Modus::Cpu;
    let mmap = plan.modus == Modus::Cache || (q.ngl < 999 && !nur_cpu);
    add(&[&"--load-mode", &if mmap { "mmap" } else { "dio" }]);
    add(&[&"--cache-ram", &p.cache_ram_mib]);
    if !["--ctx-checkpoints", "--swa-checkpoints", "-ctxcp"].iter().any(|n| p.extra.contains(n)) {
        add(&[&"--ctx-checkpoints", &zwischenstaende(p)]);
    }
    add(&[&"-lv", &4]);
    if nur_cpu {
        add(&[&"-dev", &"none"]);
    }
    add(&[&"-ngl", &if nur_cpu { 0 } else { q.ngl }, &"--fit", &"off", &"-np", &1, &"-fa", &q.flash]);
    add(&[&"-ctk", &p.kv, &"-ctv", &p.kv, &"-c", &p.kontext, &"-b", &q.batch, &"-ub", &q.ubatch]);
    add(&[&"-t", &q.threads, &"-tb", &q.threads_batch]);
    add(&[&"--host", &"127.0.0.1", &"--port", &p.port, &"--alias", &modell.id, &"--jinja", &"--metrics"]);
    if !p.extra.contains("--cors-origins") {
        add(&[&"--cors-origins", &erlaubte_herkunft(p.port)]);
    }
    if plan.modus == Modus::Cache {
        // passt fast alles in den Cache, soll jeder Fehlgriff ihn fuellen (Anteil 0)
        let anteil = if plan.cache_mib >= 0.9 * a.experten_mib { 0.0 } else { p.cpu_share };
        add(&[&"-cmoe", &"--moe-cache-mib", &plan.cache_mib, &"--moe-cache-cpu-share", &format!("{anteil:.2}")]);
    }
    if plan.bild_an
        && let Some(m) = &modell.mmproj
    {
        add(&[&"--mmproj", m]);
        if !plan.bild_gpu {
            add(&[&"--no-mmproj-offload"]);
        }
    }
    match (plan.vorhersage, &a.dflash) {
        (Vorhersage::Mtp, _) => add(&[&"--spec-type", &"draft-mtp", &"--spec-draft-n-max", &p.mtp_n.max(1)]),
        (Vorhersage::Dflash, Some(z)) => {
            // „draft-dflash“ steht fuer die ganze Familie; welche es ist, sagt die Datei
            add(&[&"-md", &z.pfad.display(), &"--spec-type", &"draft-dflash"]);
            add(&[&"--spec-draft-n-max", &p.dflash_n.clamp(1, z.hoechstens), &"--spec-draft-n-ubatch", &ZUSATZ_UBATCH]);
        }
        _ => {}
    }
    if p.denken {
        add(&[&"--temp", &q.temp, &"--top-p", &q.top_p, &"--top-k", &q.top_k, &"--min-p", &q.min_p]);
        add(&[&"--repeat-penalty", &q.repeat_penalty, &"--presence-penalty", &q.presence_penalty]);
        add(&[&"--frequency-penalty", &q.frequency_penalty]);
    } else {
        let o = &p.ohne_denken;
        add(&[&"--reasoning", &"off"]);
        add(&[&"--temp", &o.temp, &"--top-p", &o.top_p, &"--top-k", &o.top_k, &"--min-p", &o.min_p]);
        add(&[&"--presence-penalty", &o.presence_penalty]);
    }
    add(&[&"--seed", &q.seed, &"-n", &q.n_predict]);
    // Passt kein Bildmodell daneben, gibt llama-server den Grafikspeicher nach einer Pause frei; die naechste Nachricht laedt neu
    let rest = plan.speicher.gpu_frei - plan.gpu_bedarf();
    if p.chat_extras && e.bilder_chat && plan.modus != Modus::Cpu && rest < weiche::BILD_PLATZ_MIB {
        add(&[&"--sleep-idle-seconds", &SCHLAF_NACH_S]);
    }
    // Der Chat fragt vor jedem Aufruf, bis man ein Werkzeug dauerhaft erlaubt
    if let Some(server) = mcp_server(e).filter(|_| p.chat_extras) {
        add(&[&"--mcp-servers-json", &server]);
    }
    v.extend(argumente::teilen(&p.extra));
    v
}

/// Der ganze Befehl zum Lesen und Kopieren
pub fn als_text(server: &Path, argumente: &[String]) -> String {
    format!("\"{}\" {}", server.display(), argumente::text(argumente))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyse::Zusatzmodell;
    use crate::analyse::tests::zusatz;

    #[test]
    fn befehl_aus_profil_und_plan() {
        let modell = Modell { id: "m".into(), datei: r"D:\mein modell.gguf".into(), mmproj: Some("b.gguf".into()), ..Default::default() };
        let mut p = Profil { extra: r#"--x "a b""#.into(), ..Default::default() };
        let a = Analyse { experten_mib: 10_000.0, ..Default::default() };
        let text = |p: &Profil, plan: &Plan| als_text(Path::new(r"C:\l.exe"), &bauen(&modell, &a, p, plan, &Einstellungen::default()));
        let t = text(&p, &Plan { bild_an: true, ..Default::default() });
        assert!(t.starts_with(r#""C:\l.exe" -m "D:\mein modell.gguf" --load-mode dio --cache-ram 2048 --ctx-checkpoints 8 -lv 4"#), "{t}");
        assert!(t.contains("--mmproj b.gguf --no-mmproj-offload --temp 0.8 --top-p 0.95"), "{t}");
        assert!(t.ends_with(r#"--seed -1 -n -1 --x "a b""#), "{t}");
        assert!(t.contains("--port 8080 ") && t.contains("--cors-origins http://host.docker.internal:8080 "), "{t}");
        let eigene = Profil { extra: "--cors-origins https://chat.example".into(), ..Default::default() };
        assert_eq!(text(&eigene, &Plan::default()).matches("--cors-origins").count(), 1, "die eigene Angabe gilt");
        let eigene = Profil { extra: "-ctxcp 3".into(), ..Default::default() };
        assert!(!text(&eigene, &Plan::default()).contains("--ctx-checkpoints"), "auch hier");
        let staende = |cache_ram_mib| zwischenstaende(&Profil { cache_ram_mib, ..Default::default() });
        assert_eq!([0, 2048, 8192, 32_768, -1].map(staende), [4, 8, 32, 32, 4]);

        let werkzeuge = |agent| bauen(&modell, &a, &p, &Plan::default(), &Einstellungen { agent, websuche: true, ..Default::default() });
        let mit_agent = werkzeuge(true).join(" ");
        assert!(mit_agent.contains("--arbeitsordner") && !mit_agent.contains("--tools"), "{mit_agent}");
        assert!(!mit_agent.contains(VERLASSEN), "ohne den eigenen Haken bleibt er im Ordner");
        let nur_haken = Einstellungen { agent_verlassen: true, ..Default::default() };
        assert!(!bauen(&modell, &a, &p, &Plan::default(), &nur_haken).join(" ").contains("--arbeitsordner"));
        let beides = Einstellungen { agent: true, ..nur_haken };
        assert!(bauen(&modell, &a, &p, &Plan::default(), &beides).join(" ").contains(VERLASSEN));
        let mut e = Einstellungen { bilder_chat: true, ..Default::default() };
        let mut plan = Plan::default();
        plan.speicher.gpu_frei = 24_000.0;
        assert!(!bauen(&modell, &a, &p, &plan, &e).join(" ").contains("--sleep-idle-seconds"), "genug Platz neben dem Modell");
        plan.speicher.gpu_frei = 5_000.0;
        let eng = bauen(&modell, &a, &p, &plan, &e).join(" ");
        assert!(eng.contains("--bildwerkzeug") && eng.contains("--sleep-idle-seconds 45"), "{eng}");
        let nur_programme = Profil { chat_extras: false, ..p.clone() };
        let e_alles = Einstellungen { websuche: true, agent: true, ..e.clone() };
        let ohne = bauen(&modell, &a, &nur_programme, &plan, &e_alles).join(" ");
        assert!(!ohne.contains("--sleep") && !ohne.contains("--mcp-servers-json"), "{ohne}");
        e.bilder_chat = false;
        assert!(!bauen(&modell, &a, &p, &plan, &e).join(" ").contains("--sleep"));
        let mit_suche = werkzeuge(false);
        let i = mit_suche.iter().position(|t| t == "--mcp-servers-json").unwrap();
        let server: serde_json::Value = serde_json::from_str(&mit_suche[i + 1]).unwrap();
        assert_eq!(server["mcpServers"]["exa"]["args"][0], "--websuche");
        assert!(!t.contains("--mcp-servers-json") && !t.contains("--tools"), "{t}");

        let t = text(&p, &Plan { modus: Modus::Cpu, ..Default::default() });
        assert!(t.contains("--load-mode dio") && t.contains("-dev none -ngl 0 --fit off"), "{t}");

        p.denken = false;
        let t = text(&p, &Plan { modus: Modus::Cache, cache_mib: 5000.0, vorhersage: Vorhersage::Mtp, ..Default::default() });
        assert!(t.contains("--load-mode mmap") && t.contains("-cmoe --moe-cache-mib 5000 --moe-cache-cpu-share 0.90"), "{t}");
        assert!(t.contains("--spec-type draft-mtp --spec-draft-n-max 2 --reasoning off --temp 0.7"), "{t}");
        assert!(!t.contains("--mmproj") && !t.contains("--repeat-penalty"), "{t}");
    }

    #[test]
    fn vorhersage_mit_eigener_datei() {
        let z = Zusatzmodell { pfad: r"D:\m\dflash2 q8.gguf".into(), hoechstens: 7, ..zusatz() };
        let a = Analyse { dflash: Some(z), ..Default::default() };
        let plan = Plan { vorhersage: Vorhersage::Dflash, ..Default::default() };
        let text = |a: &Analyse, n| {
            let p = Profil { dflash_n: n, ..Default::default() };
            argumente::text(&bauen(&Modell::default(), a, &p, &plan, &Einstellungen::default()))
        };
        let t = text(&a, 4);
        let erwartet = r#"-md "D:\m\dflash2 q8.gguf" --spec-type draft-dflash --spec-draft-n-max 4 --spec-draft-n-ubatch 256"#;
        assert!(t.contains(erwartet) && !t.contains("draft-mtp"), "{t}");
        assert!(text(&a, 20).contains("--spec-draft-n-max 7 "), "mehr kann diese Datei nicht");
        assert!(!text(&Analyse::default(), 4).contains("--spec"), "ohne Datei auch kein Befehl");
    }
}
