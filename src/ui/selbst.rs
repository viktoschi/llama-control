//! Llama Control selbst im Reiter „Einstellungen“: Version, neues Release, aktualisieren.
//! Nach neuen Versionen sieht er beim Start und danach einmal am Tag selbst nach.

use super::elemente::*;
use crate::fenster::{Fenster, Wunsch};
use crate::kern::{Art, Geteilt};
use crate::selbstupdate::{self, Neu, Wieder};
use crate::vorgang::Vorgang;
use crate::{comfy, konfig, litellm, threads};
use eframe::egui;
use std::sync::{Arc, Mutex, MutexGuard};

/// Kopien teilen sich den Stand; so benutzen ihn Fenster und Hintergrundarbeit gemeinsam
#[derive(Clone)]
pub struct Selbst {
    /// None, bis GitHub einmal geantwortet hat; Some(None) = dieser Stand ist aktuell
    stand: Arc<Mutex<Option<Option<Neu>>>>,
    vorgang: Vorgang,
    z: Geteilt,
    fenster: Fenster,
}

impl Selbst {
    pub fn neu(z: Geteilt, fenster: Fenster) -> Selbst {
        let s = Selbst { stand: Default::default(), vorgang: Default::default(), z, fenster };
        let h = s.clone();
        threads::regelmaessig(24, move || h.pruefen());
        s
    }

    fn stand(&self) -> MutexGuard<'_, Option<Option<Neu>>> {
        threads::sperren(&self.stand)
    }

    /// Fuer den Reiter: „v0.1.30“, falls es eine neue Version gibt
    pub fn update(&self) -> Option<String> {
        self.stand().as_ref()?.as_ref().map(|n| format!("v{}", n.version))
    }

    /// false, wenn GitHub nicht antwortet
    fn pruefen(&self) -> bool {
        let r = self.vorgang.ausfuehren("Prüfe auf eine neue Version …", |_| {
            let neu = selbstupdate::pruefen()?;
            let vorher = self.stand().replace(neu.clone()).flatten();
            if let Some(n) = neu.filter(|n| vorher.is_none_or(|v| v.version != n.version)) {
                self.z.log(format!("Llama Control v{} ist verfügbar (Reiter Einstellungen)", n.version), Art::Info);
            }
            Ok(String::new())
        });
        !matches!(r, Some(Err(_)))
    }

    /// Laden, die exe ersetzen, die neue starten und diese beenden
    fn aktualisieren(&self, neu: Neu) {
        let wieder = Wieder {
            modell: self.z.lesen().eigen.map(|(modell, profil)| (modell, profil.name)),
            comfy: comfy::pid().is_some(),
            // mit „LiteLLM mit Llama Control starten“ tut die neue das ohnehin
            litellm: litellm::pid().is_some() && !konfig::einstellungen_laden().litellm,
        };
        let h = self.clone();
        self.vorgang.starten(&format!("Llama Control v{} wird geladen …", neu.version), move |v| {
            let exe = selbstupdate::einspielen(&neu, v).inspect_err(|e| h.z.log(format!("Llama Control: {e}"), Art::Fehler))?;
            selbstupdate::neu_starten(&exe, &wieder)?;
            h.fenster.bitten(Wunsch::Beenden);
            Ok("Startet neu …".into())
        });
    }

    pub fn zeigen(&self, ui: &mut egui::Ui) {
        let stand = self.stand().clone();
        let frei = self.vorgang.frei();
        karte(ui, |ui| {
            titel_einfach(ui, "Llama Control");
            zeile(ui, "Version", |ui| {
                let hier = selbstupdate::version();
                ui.label(fett(if hier.is_empty() { "selbst gebaut".into() } else { format!("v{hier}") }));
                match &stand {
                    Some(Some(n)) => {
                        hinweis(ui, format!("v{} ist verfügbar", n.version));
                        let hilfe = "Lädt das neue Release von GitHub, ersetzt das Programm und startet neu. \
                                     Ein laufendes Modell und ComfyUI werden danach wieder gestartet.";
                        let text = format!("Auf v{} aktualisieren", n.version);
                        if hauptknopf(ui, frei, symbol::HERUNTERLADEN, &text).on_hover_text(hilfe).clicked() {
                            self.aktualisieren(n.clone());
                        }
                        ui.hyperlink_to("Was ist neu?", &n.seite);
                    }
                    Some(None) if !hier.is_empty() => {
                        hinweis(ui, "aktuell");
                    }
                    _ => {}
                }
                if symbolknopf(ui, frei, symbol::NEU_LADEN, "Jetzt nach neuer Version sehen").clicked() {
                    let h = self.clone();
                    threads::im_hintergrund(move || h.pruefen());
                }
            });
            vorgang_zeile(ui, &self.vorgang);
        });
    }
}
