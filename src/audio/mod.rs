//! Stimmen, Diktat, Gesang und Musik mit audio.cpp: `installation` laedt und aktualisiert das Programm, `dienst` startet
//! und beendet es, `modelle` kennt die Modelle auf diesem PC, und durch `tor` kommt jede Anfrage, damit vorher Platz auf der
//! Grafikkarte ist; wie viel, weiss `bedarf`. `bedienung` ist fuer die Knoepfe im Fenster da. Seine Downloads laufen ueber `umweg`.

mod bedarf;
mod bedienung;
mod dienst;
mod installation;
mod modelle;
mod tor;
mod umweg;

pub use bedienung::*;
pub use dienst::*;
pub use installation::*;
pub use modelle::*;
pub use tor::{annehmen, starten, stimme_waehlen};
