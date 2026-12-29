//! Abschnitt „Programme anschließen“ in den Einstellungen: fertige Zeilen fuer Claude Code und Codex, fuer alle anderen
//! die Adresse. Die Zeilen gelten nur fuer einen Start; sonst arbeiten beide weiter mit dem Konto ihres Anbieters.

use super::App;
use super::elemente::*;
use crate::konfig;
use eframe::egui;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
enum Programm {
    #[default]
    ClaudeCode,
    Codex,
    Andere,
}

/// Was im Abschnitt gewaehlt ist
#[derive(Default)]
pub struct Anschluss {
    programm: Programm,
    /// id; None = das Modell, das auch in der Liste gewaehlt ist
    modell: Option<String>,
}

/// Mit weniger Kontext fasst Claude Code nach jeder Frage zusammen: Allein seine Anweisungen brauchen rund 13.500 Token
const KONTEXT_MINDESTENS: u32 = 32_768;

impl App {
    pub(super) fn programme_anschliessen(&mut self, ui: &mut egui::Ui) {
        let wahl = self.anschluss.modell.as_ref();
        let Some(m) = self.daten.modelle.iter().find(|m| Some(&m.id) == wahl).or(self.modell()) else {
            hinweis(ui, "Dafür braucht es zuerst ein Modell.");
            return;
        };
        let (mut id, anzeige, profil) = (m.id.clone(), m.anzeige().to_string(), konfig::profil_zuletzt(m));
        let programme = [(Programm::ClaudeCode, "Claude Code"), (Programm::Codex, "Codex"), (Programm::Andere, "Andere")];
        zeile(ui, "Programm", |ui| segmente(ui, &mut self.anschluss.programm, &programme));
        zeile(ui, "Sprachmodell", |ui| {
            let alle = self.daten.modelle.iter().map(|m| (m.id.clone(), m.anzeige().to_string()));
            if klappliste(ui, "anschluss_modell", 320.0, &mut id, &anzeige, alle) {
                self.anschluss.modell = Some(id.clone());
            }
        });
        let port = self.einst.weiche_port;
        let (text, erklaerung) = match self.anschluss.programm {
            Programm::ClaudeCode => (
                claude_code(port, &id, profil.kontext),
                "In PowerShell einfügen. Das gilt nur für dieses eine Fenster, sonst benutzt Claude Code weiter dein Konto.",
            ),
            Programm::Codex => (
                codex(port, &id, profil.kontext),
                "In PowerShell einfügen. Codex bekommt dafür ein eigenes Profil, ohne „--profile“ bleibt dort alles wie bisher.",
            ),
            Programm::Andere => {
                zeile(ui, "Adresse", |ui| {
                    let adresse = format!("http://127.0.0.1:{port}/v1");
                    ui.label(fest(&adresse));
                    self.kopieren(ui, adresse);
                });
                zeile(ui, "Modellname", |ui| ui.label(fest(&id)));
                hinweis(ui, "Für Programme, die mit OpenAI oder Claude reden können. Verlangen sie einen Schlüssel, geht jeder Text.");
                return;
            }
        };
        ui.add_space(4.0);
        ui.add(egui::Label::new(fest(&text)).wrap());
        ui.horizontal(|ui| {
            self.kopieren(ui, text);
            hinweis(ui, erklaerung);
        });
        if profil.kontext < KONTEXT_MINDESTENS {
            let zu_klein = format!(
                "Das Profil „{}“ hat nur {}K Kontext. Dafür sollten es mindestens 32K sein, besser 64K.",
                profil.name,
                profil.kontext / 1024
            );
            meldung(ui, Ton::Warnung, zu_klein);
        }
    }

    fn kopieren(&mut self, ui: &mut egui::Ui, text: String) {
        if knopf(ui, true, None, "Kopieren").clicked() {
            ui.ctx().copy_text(text);
            self.melden("In die Zwischenablage kopiert");
        }
    }
}

/// Die Vorgabe von 32.000 Token je Antwort liesse bei wenig Kontext keinen Platz fuer die Unterhaltung
fn claude_code(port: u16, modell: &str, kontext: u32) -> String {
    let zeile = |(name, wert): (&str, String)| format!("$env:{name} = \"{wert}\"\n");
    let werte = [
        ("ANTHROPIC_BASE_URL", format!("http://127.0.0.1:{port}")),
        ("ANTHROPIC_AUTH_TOKEN", "lokal".into()),
        ("ANTHROPIC_MODEL", modell.into()),
        ("ANTHROPIC_DEFAULT_HAIKU_MODEL", modell.into()),
        ("CLAUDE_CODE_SUBAGENT_MODEL", modell.into()),
        ("CLAUDE_CODE_MAX_CONTEXT_TOKENS", kontext.to_string()),
        ("CLAUDE_CODE_MAX_OUTPUT_TOKENS", (kontext / 4).clamp(4_096, 32_000).to_string()),
    ];
    werte.map(zeile).concat() + "claude"
}

/// Die Websuche von Codex laeuft bei OpenAI und geht mit eigenen Modellen nicht
fn codex(port: u16, modell: &str, kontext: u32) -> String {
    format!(
        r#"New-Item -ItemType Directory -Force "$HOME\.codex" | Out-Null
@'
model = "{modell}"
model_provider = "llama-control"
model_context_window = {kontext}
web_search = "disabled"

[model_providers.llama-control]
name = "Llama Control"
base_url = "http://127.0.0.1:{port}/v1"
'@ | Set-Content "$HOME\.codex\llama-control.config.toml"
codex --profile llama-control"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zeilen_zum_kopieren() {
        let c = claude_code(8098, "qwen4", 65_536);
        assert!(c.starts_with("$env:ANTHROPIC_BASE_URL = \"http://127.0.0.1:8098\"\n") && c.ends_with("\nclaude"), "{c}");
        assert!(c.contains("CLAUDE_CODE_MAX_CONTEXT_TOKENS = \"65536\"") && c.contains("MAX_OUTPUT_TOKENS = \"16384\""), "{c}");
        assert!(claude_code(1, "x", 8_192).contains("MAX_OUTPUT_TOKENS = \"4096\""));
        assert!(claude_code(1, "x", 262_144).contains("MAX_OUTPUT_TOKENS = \"32000\""));
        let c = codex(8098, "qwen4", 65_536);
        assert!(c.contains("\nmodel = \"qwen4\"\n") && c.contains("model_context_window = 65536") && c.contains(":8098/v1\""), "{c}");
        // PowerShell beendet den Text nur, wenn das Zeichen ganz am Zeilenanfang steht
        assert!(c.contains("\n'@ | Set-Content"), "{c}");
    }
}
