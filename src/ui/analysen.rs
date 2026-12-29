//! GGUF-Analysen der Modelle, im Hintergrund gelesen, damit das Fenster nicht stockt.

use crate::analyse::{self, Analyse, Beilagen};
use crate::konfig::Modell;
use crate::threads;
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};

type Ergebnis = Result<Analyse, String>;
/// Analyse und die Zusatzdateien, die dabei neben dem Modell lagen
type Gelesen = (Beilagen, Ergebnis);

pub struct Analysen {
    /// je Modell-id
    fertig: HashMap<String, Gelesen>,
    in_arbeit: Vec<String>,
    tx: Sender<(String, Gelesen)>,
    rx: Receiver<(String, Gelesen)>,
}

impl Analysen {
    pub fn neu() -> Analysen {
        let (tx, rx) = channel();
        Analysen { fertig: HashMap::new(), in_arbeit: Vec::new(), tx, rx }
    }

    /// None, solange noch gelesen wird
    pub fn von(&self, m: &Modell) -> Option<&Ergebnis> {
        self.fertig.get(&m.id).map(|(_, ergebnis)| ergebnis)
    }

    /// Nur, wenn sich das Modell lesen liess
    pub fn gelungene(&self, m: &Modell) -> Option<&Analyse> {
        self.von(m)?.as_ref().ok()
    }

    pub fn anfordern(&mut self, m: &Modell) {
        if !self.fertig.contains_key(&m.id) {
            self.lesen(m);
        }
    }

    /// Kam eine Zusatzdatei dazu oder ist eine weg? Bis neu gelesen ist, gilt die bisherige Analyse.
    pub fn beilagen_pruefen(&mut self, m: &Modell) {
        if self.fertig.get(&m.id).is_some_and(|(dabei, _)| *dabei != analyse::beilagen(m)) {
            self.lesen(m);
        }
    }

    fn lesen(&mut self, m: &Modell) {
        if self.in_arbeit.contains(&m.id) {
            return;
        }
        self.in_arbeit.push(m.id.clone());
        let (tx, m) = (self.tx.clone(), m.clone());
        threads::im_hintergrund(move || {
            let gelesen = (analyse::beilagen(&m), Analyse::lesen(&m));
            let _ = tx.send((m.id, gelesen));
        });
    }

    /// Das naechste Modell ohne Analyse lesen, immer nur eins zur selben Zeit
    pub fn weiterlesen(&mut self, modelle: &[Modell]) {
        if self.in_arbeit.is_empty()
            && let Some(m) = modelle.iter().find(|m| !self.fertig.contains_key(&m.id))
        {
            self.anfordern(m);
        }
    }

    /// Was inzwischen gelesen ist, uebernehmen
    pub fn abholen(&mut self) {
        while let Ok((id, gelesen)) = self.rx.try_recv() {
            self.in_arbeit.retain(|x| *x != id);
            self.fertig.insert(id, gelesen);
        }
    }

    /// Fehlgeschlagene duerfen neu versucht werden (z. B. Download inzwischen fertig)
    pub fn fehler_vergessen(&mut self) {
        self.fertig.retain(|_, (_, ergebnis)| ergebnis.is_ok());
    }

    pub fn alle_vergessen(&mut self) {
        self.fertig.clear();
    }
}
