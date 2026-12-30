//! Was die Knoepfe im Fenster tun: ein Modell laden, entladen und sich seine Stimme anhoeren.

use super::modelle::{Tonart, Tonmodell};
use super::{dienst, modelle, tor};
use crate::kern::{Geteilt, Steuerung};
use crate::vorgang::{Ergebnis, Vorgang};
use crate::{platz, system};
use serde_json::json;

/// Das Modell im Speicher und womit es vorlesen kann
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Geladen {
    pub id: String,
    pub stimmen: Vec<String>,
}

pub fn geladen() -> Option<Geladen> {
    let id = dienst::im_speicher()?;
    let liest_vor = modelle::alle().iter().any(|m| m.id == id && m.art == Tonart::Stimme);
    let stimmen = if liest_vor { tor::stimmen(dienst::port()?, &id) } else { Vec::new() };
    Some(Geladen { id, stimmen })
}

/// Schon jetzt laden, sonst geschieht es bei der ersten Anfrage. Reicht der Platz nicht, macht das Sprachmodell welchen.
pub fn laden(m: &Tonmodell, v: &Vorgang, z: &Geteilt, kern: &Steuerung) -> Ergebnis {
    bereitstellen(m, v, z, kern).map(|_| String::new())
}

/// Solange der zweite Wert lebt, nimmt ihm niemand den Platz weg
fn bereitstellen(m: &Tonmodell, v: &Vorgang, z: &Geteilt, kern: &Steuerung) -> Result<(u16, Option<platz::Ton>), String> {
    v.schritt("audio.cpp startet …");
    let port = dienst::sicherstellen(z)?;
    v.schritt("wartet auf freien Speicher …");
    let platz = tor::platz_holen(&m.id, &tor::angaben(m, false), true, z, kern).map_err(|(_, e)| e)?;
    v.schritt("wird geladen …");
    tor::anmelden(port, m, false)?;
    Ok((port, platz))
}

pub fn entladen() -> Ergebnis {
    platz::AUDIO.abgeben();
    Ok(String::new())
}

/// Liest einen Satz vor und kehrt zurueck, wenn er verklungen ist
pub fn anhoeren(m: &Tonmodell, stimme: &str, v: &Vorgang, z: &Geteilt, kern: &Steuerung) -> Ergebnis {
    system::abspielen(&probe(m, stimme, v, z, kern)?)?;
    Ok(String::new())
}

/// Der Satz als WAV-Datei
fn probe(m: &Tonmodell, stimme: &str, v: &Vorgang, z: &Geteilt, kern: &Steuerung) -> Result<Vec<u8>, String> {
    let (port, _platz) = bereitstellen(m, v, z, kern)?;
    v.schritt("spricht …");
    let (sprache, satz) = probesatz(&m.sprachen);
    let mut wert = json!({"input": satz, "voice": stimme, "response_format": "wav"});
    if m.familie == "chatterbox" {
        wert["language"] = json!(sprache);
    }
    dienst::ton_holen(port, "/v1/audio/speech", tor::ergaenzen(port, m, "application/json", Vec::new(), wert))
}

/// Sprache und Satz zum Anhoeren: am liebsten in der Sprache von Windows, sonst in einer, die das Modell kann
fn probesatz(sprachen: &[String]) -> (&'static str, &'static str) {
    const SAETZE: [(&str, &str); 6] = [
        ("en", "Hello! This is how I sound when I read something to you. Do you like my voice?"),
        ("de", "Hallo! So klinge ich, wenn ich dir etwas vorlese. Gefällt dir meine Stimme?"),
        ("es", "¡Hola! Así sueno cuando te leo algo. ¿Te gusta mi voz?"),
        ("fr", "Bonjour ! Voilà ma voix quand je te lis un texte. Est-ce qu'elle te plaît ?"),
        ("it", "Ciao! Ecco come suono quando ti leggo qualcosa. Ti piace la mia voce?"),
        ("pt", "Olá! É assim que eu soo quando leio um texto. Gostas da minha voz?"),
    ];
    let kann = |kurz: &str| sprachen.is_empty() || sprachen.iter().any(|s| s == kurz);
    let eigene = system::sprache();
    let passt = |s: &&(&str, &str)| kann(s.0);
    *SAETZE.iter().find(|s| s.0 == eigene && kann(s.0)).or_else(|| SAETZE.iter().find(passt)).unwrap_or(&SAETZE[0])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probesatz_in_einer_sprache_des_modells() {
        let satz = |sprachen: &[&str]| probesatz(&sprachen.iter().map(|s| s.to_string()).collect::<Vec<_>>()).0;
        assert_eq!((satz(&["it"]), satz(&["ko", "fr"]), satz(&["ko"])), ("it", "fr", "en"));
        let eigene = system::sprache();
        assert_eq!(satz(&["en", "de", "es", "fr", "it", "pt"]), satz(&[]), "alle oder keine Angabe: wie Windows");
        assert!(!["de", "es", "fr", "it", "pt"].contains(&eigene.as_str()) || satz(&[]) == eigene);
    }
}
