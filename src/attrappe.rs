//! Nur in Debug-Builds: ein Ersatz fuer llama-server und audio.cpp ohne GPU, um Laden, Wechseln und Entladen mit
//! echten Prozessen zu pruefen. Mit gesetzter Umgebungsvariable LLAMA_ATTRAPPE startet die Steuerung statt
//! llama-server.exe oder audiocpp_server.exe sich selbst mit denselben Argumenten; `befehlszeile` landet dann hier.

use crate::{argumente, felder, netz, threads};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub fn aktiv() -> bool {
    std::env::var_os("LLAMA_ATTRAPPE").is_some()
}

/// Antwortet wie llama-server: 3 Sekunden „laden“, danach auf jede Anfrage 4 Woerter
pub fn lauf(argv: &[String]) {
    let wert = |name: &str| argumente::wert(argv, name).unwrap_or_default();
    let (modell, alias) = (wert("-m"), wert("--alias"));
    let server = tiny_http::Server::http(("127.0.0.1", wert("--port").parse().unwrap_or(8080))).expect("Port");
    let start = Instant::now();
    let mut token = 0u64;
    for anfrage in server.incoming_requests() {
        let bereit = start.elapsed() > Duration::from_secs(3);
        let (code, text) = match anfrage.url() {
            "/health" if !bereit => (503, json!({"error": {"message": "Loading model"}}).to_string()),
            "/health" => (200, json!({"status": "ok"}).to_string()),
            "/props" => (200, json!({"model_path": modell, "is_sleeping": std::env::var_os("LLAMA_TEST_SCHLAF").is_some()}).to_string()),
            "/metrics" => {
                let zaehler = format!("llamacpp:prompt_tokens_total {}\nllamacpp:tokens_predicted_total {}\n", token * 10, token * 4);
                (200, zaehler + "llamacpp:requests_processing 0\n")
            }
            "/v1/embeddings" => (200, json!({"model": alias, "data": [{"index": 0, "embedding": [1.0, 0.0]}]}).to_string()),
            "/v1/rerank" => (200, json!({"model": alias, "results": [{"index": 0, "relevance_score": 1.0}]}).to_string()),
            "/v1/chat/completions" => {
                token += 1;
                let antwort = json!({"role": "assistant", "content": format!("Hier ist {alias}")});
                let a = json!({"id": "x", "object": "chat.completion", "created": 1, "model": alias,
                    "choices": [{"index": 0, "finish_reason": "stop", "message": antwort}],
                    "usage": {"prompt_tokens": 10, "completion_tokens": 4, "total_tokens": 14},
                    "timings": {"prompt_n": 10, "prompt_per_second": 800.0, "predicted_n": 4, "predicted_per_second": 40.0}});
                (200, a.to_string())
            }
            _ => (404, String::new()),
        };
        netz::antworten(anfrage, code, text);
    }
}

// ---------------------------------------------------------------- audio.cpp

/// Wie `audiocpp_server --ui --ui-management`; laeuft, bis der Prozess beendet wird
pub fn audio_lauf(argv: &[String]) {
    let wert = |name: &str| argumente::wert(argv, name).unwrap_or_default();
    audio(wert("--port").parse().expect("Port"), wert("--models-root").into());
    loop {
        std::thread::park();
    }
}

/// Antwortet auf `port` wie audio.cpp. „Laden“ schreibt nur die Begleitdatei in den Modellordner, ein Modell zu benutzen
/// dauert `LLAMA_TEST_TON` Sekunden. Nach dem Laden von `LLAMA_TEST_ABSTURZ` stuerzt es ab.
pub fn audio(port: u16, ordner: PathBuf) {
    let gewaehlt = Mutex::new(ordner);
    /// angemeldete Modelle: Name, Aufgabe und ob es im Speicher ist
    static ANGEMELDET: Mutex<Vec<(String, String, bool)>> = Mutex::new(Vec::new());
    netz::server("attrappe", port, move |mut anfrage| {
        let (bytes, wert) = netz::rumpf(&mut anfrage);
        let id = felder::text(&wert, "id").to_string();
        let ordner = threads::sperren(&gewaehlt).clone();
        let begleiter = |id: &str| ordner.join(id).join(format!(".audiocpp-package-{id}.json"));
        let fehler = |code: u16, text: &str| (code, json!({"error": {"message": text}}));
        let benutzen = || {
            let dauer = std::env::var("LLAMA_TEST_TON").ok().and_then(|s| s.parse().ok()).unwrap_or(0);
            std::thread::sleep(Duration::from_secs(dauer));
            threads::sperren(&ANGEMELDET).iter_mut().for_each(|m| m.2 = m.0 == felder::text(&wert, "model"));
        };
        let (code, antwort) = match (anfrage.method().as_str(), anfrage.url().split('?').next().unwrap_or("")) {
            ("GET", "/health") => (200, json!({"status": "ok", "version": "0.0.0"})),
            ("GET", "/") => (200, json!({"seite": "audio.cpp"})),
            ("GET", "/v1/models") => {
                let liste = threads::sperren(&ANGEMELDET);
                let eintrag = |(id, task, loaded): &(String, String, bool)| json!({"id": id, "task": task, "loaded": loaded, "path": ""});
                (200, json!({"object": "list", "data": liste.iter().map(eintrag).collect::<Vec<Value>>()}))
            }
            ("POST", "/v1/models/load") if wert["path"].as_str().is_some_and(|p| !PathBuf::from(p).exists()) => {
                fehler(404, "file not found")
            }
            ("POST", "/v1/models/load") if wert["path"].is_null() && !begleiter(&id).exists() => fehler(404, "package is not installed"),
            ("POST", "/v1/models/load") => {
                let mut liste = threads::sperren(&ANGEMELDET);
                liste.iter_mut().for_each(|m| m.2 = false);
                liste.retain(|m| m.0 != id);
                liste.push((id, felder::text(&wert, "task").into(), true));
                (200, json!({"ok": true}))
            }
            ("POST", "/v1/tasks/unload_all_models") => {
                threads::sperren(&ANGEMELDET).iter_mut().for_each(|m| m.2 = false);
                (200, json!({"ok": true}))
            }
            ("GET", "/v1/audio/voices") => (200, json!({"voices": ["demo_01_man", "vera"]})),
            ("POST", "/v1/audio/speech") => {
                benutzen();
                (200, wert.clone())
            }
            ("POST", "/v1/audio/transcriptions") => {
                benutzen();
                (200, json!({"text": format!("{} Bytes", bytes.len())}))
            }
            ("POST", "/v1/ui/models/install") => {
                let ziel = begleiter(&id);
                let _ = std::fs::create_dir_all(ziel.parent().unwrap());
                let _ = std::fs::write(ziel, json!({"package_id": id, "files": {"modell.gguf": {"size": 2_000_000_000u64}}}).to_string());
                if std::env::var("LLAMA_TEST_ABSTURZ").is_ok_and(|a| a == id) {
                    threads::im_hintergrund(|| {
                        std::thread::sleep(Duration::from_millis(200));
                        std::process::exit(0xc0000374u32 as i32)
                    });
                }
                (200, json!({"id": id, "state": "queued"}))
            }
            ("GET", "/v1/ui/models/install-status") => {
                let fertig = json!({"state": "complete", "downloaded_bytes": 5, "total_bytes": 5});
                (200, if anfrage.url().contains("id=") { fertig } else { json!({"data": [fertig]}) })
            }
            (methode, "/v1/ui/models-root") => {
                if methode == "POST" {
                    *threads::sperren(&gewaehlt) = felder::text(&wert, "path").into();
                }
                (200, json!({"models_root": *threads::sperren(&gewaehlt)}))
            }
            ("POST", "/v1/ui/models/delete") => match std::fs::remove_file(begleiter(&id)) {
                Ok(()) => (200, json!({"ok": true})),
                Err(e) => fehler(404, &e.to_string()),
            },
            _ => fehler(404, "not found"),
        };
        netz::antworten(anfrage, code, antwort.to_string());
    })
    .expect("Port");
}
