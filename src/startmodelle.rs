//! Kleine Modelle zum Loslegen, auf Klick von Hugging Face.
//! Stand und Pruefsumme sind fest eingetragen, damit genau die geprueften Dateien ankommen.

use crate::konfig::{self, Empfehlung, Modell};
use crate::modelldownload::Auftrag;
use crate::pakete::Paket;

pub struct Startmodell {
    pub name: &'static str,
    pub erklaerung: &'static str,
    datei: &'static str,
    /// Projekt auf Hugging Face und der gepruefte Stand
    projekt: &'static str,
    stand: &'static str,
    groesse: u64,
    sha256: &'static str,
    temp: f32,
}

pub const ALLE: [Startmodell; 2] = [
    Startmodell {
        name: "MiniCPM5 1B",
        erklaerung: "Schnell geladen, läuft auch ohne Grafikkarte. Gut zum Ausprobieren und für kurze Fragen.",
        datei: "MiniCPM5-1B-Q4_K_M.gguf",
        projekt: "openbmb/MiniCPM5-1B-GGUF",
        stand: "5385560dd3e232bcc3577fd9442c332cad2facbd",
        groesse: 688_065_920,
        sha256: "81b64d05a23b17b34c475f42b3e72fbde62d4b92cc34541f7a8031d0752deafa",
        temp: 0.9,
    },
    Startmodell {
        name: "MiniCPM5 2B",
        erklaerung: "Etwas klüger und besser beim Programmieren und mit Werkzeugen. Für große Aufgaben ist auch dieses zu klein.",
        datei: "MiniCPM5-2B-Q4_K_M.gguf",
        projekt: "openbmb/MiniCPM5-2B-GGUF",
        stand: "8ad02b786ab81e33d465e1c80562640c55ab2877",
        groesse: 1_561_318_368,
        sha256: "ec2d5801640099e97d8d7e8003ad4d81f336e757811f03a26173dddf386602fd",
        temp: 1.0,
    },
];

impl Startmodell {
    pub fn groesse_gb(&self) -> String {
        format!("{:.1} GB", self.groesse as f64 / 1e9).replace('.', ",")
    }

    pub fn in_der_liste(&self, modelle: &[Modell]) -> bool {
        modelle.iter().any(|m| m.datei.to_lowercase().ends_with(&self.datei.to_lowercase()))
    }

    /// Zum Herunterladen, mit den Werten, die der Hersteller empfiehlt
    pub fn auftrag(&self) -> Auftrag {
        let paket = Paket {
            name: self.datei.into(),
            url: format!("https://huggingface.co/{}/resolve/{}/{}", self.projekt, self.stand, self.datei),
            groesse: self.groesse,
            sha256: Some(self.sha256.into()),
        };
        let werte = Empfehlung { temp: self.temp, top_p: 0.95, top_k: 0, min_p: 0.0, presence_penalty: 0.0, repeat_penalty: 1.05 };
        Auftrag {
            titel: self.name.into(),
            ordner: konfig::modell_ordner().join("MiniCPM5"),
            dateien: vec![paket],
            name: Some(self.name.into()),
            sampling: Some(werte),
            ..Auftrag::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eintrag_mit_namen_und_werten() {
        for m in &ALLE {
            let eintrag = m.auftrag().eintrag(&[]);
            assert_eq!((eintrag.name.as_str(), eintrag.sampling.as_ref().unwrap().temp), (m.name, m.temp));
            assert!(m.in_der_liste(&[eintrag]));
        }
    }
}
