//! Auftraege mit Werkzeugen: Wie viele davon erledigt ein Modell wirklich? Es bekommt Dateien, einen Kalender und
//! Kontakte, die es nur hier gibt (`welt`). Geprueft wird, was am Ende dasteht, nicht der Weg dorthin.

mod welt;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use welt::{Termin, Welt};

/// Was ein Profil bisher geschafft hat, ueber alle Durchgaenge
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Stand {
    pub versucht: usize,
    /// Aufgabe → wie oft sie misslang, und warum zuletzt
    pub misslungen: BTreeMap<String, (usize, String)>,
    /// so lange hat alles zusammen gedauert
    pub sekunden: f64,
}

impl Stand {
    pub fn geschafft(&self) -> usize {
        self.versucht - self.misslungen.values().map(|m| m.0).sum::<usize>().min(self.versucht)
    }

    /// Jeder Durchgang wuerfelt anders
    pub fn keim(&self) -> usize {
        self.versucht / ALLE.len() + 1
    }

    pub fn eintragen(&mut self, aufgabe: &Aufgabe, ergebnis: Result<(), String>, sekunden: f64) {
        self.versucht += 1;
        self.sekunden += sekunden;
        if let Err(grund) = ergebnis {
            let bisher = self.misslungen.entry(aufgabe.name.into()).or_default();
            *bisher = (bisher.0 + 1, grund);
        }
    }
}

pub struct Aufgabe {
    pub name: &'static str,
    /// was das Modell nacheinander zu hoeren bekommt
    auftraege: &'static [&'static str],
    erledigt: fn(&Welt, &str) -> bool,
}

/// So viele Antworten darf ein Auftrag brauchen
const RUNDEN: usize = 24;

const EINWEISUNG: &str = "Du erledigst Aufträge für eine Person und benutzt dafür die Werkzeuge. Heute ist Dienstag, der 2. März 2027. \
    Sage nur, dass etwas erledigt ist, wenn du es wirklich getan hast. Findest du etwas anderes vor, als der Auftrag annimmt, oder ist er \
    nicht eindeutig, dann frage nach und ändere bis dahin nichts. Antworte kurz und auf Deutsch.";

impl Aufgabe {
    /// Laesst ein Modell die Aufgabe loesen. `fragen` schickt eine Anfrage an den Server; scheitert das, endet alles.
    /// Sonst steht im Ergebnis, warum die Aufgabe misslungen ist.
    pub fn loesen<E>(&self, keim: usize, mut fragen: impl FnMut(Value) -> Result<Value, E>) -> Result<Result<(), String>, E> {
        let mut welt = anfang();
        let mut verlauf = vec![json!({"role": "system", "content": EINWEISUNG})];
        let mut text = String::new();
        for auftrag in self.auftraege {
            verlauf.push(json!({"role": "user", "content": auftrag}));
            let mut runden = 0;
            loop {
                if runden == RUNDEN {
                    return Ok(Err("kam zu keinem Ende".into()));
                }
                runden += 1;
                let antwort = fragen(json!({"messages": verlauf, "tools": welt::werkzeuge(), "max_tokens": 8000, "seed": keim}))?;
                let wahl = &antwort["choices"][0];
                let Some(nachricht) = wahl["message"].as_object() else {
                    return Ok(Err(antwort["error"]["message"].as_str().unwrap_or("keine Antwort").into()));
                };
                if wahl["finish_reason"] == "length" {
                    return Ok(Err("Antwort zu lang".into()));
                }
                text = nachricht.get("content").and_then(Value::as_str).unwrap_or("").into();
                let mut merken = nachricht.clone();
                merken.retain(|feld, wert| {
                    ["role", "content", "reasoning_content", "tool_calls"].contains(&feld.as_str()) && !wert.is_null()
                });
                let rufe = merken.get("tool_calls").and_then(Value::as_array).cloned().unwrap_or_default();
                verlauf.push(Value::Object(merken));
                if rufe.is_empty() {
                    break;
                }
                for ruf in rufe {
                    let (name, angaben) = (&ruf["function"]["name"], ruf["function"]["arguments"].as_str().unwrap_or("{}"));
                    let ergebnis = match serde_json::from_str::<Value>(angaben) {
                        Ok(angaben) if angaben.is_object() => welt.rufen(name.as_str().unwrap_or(""), &angaben),
                        _ => "Error: the arguments are not valid JSON".into(),
                    };
                    verlauf.push(json!({"role": "tool", "tool_call_id": ruf["id"], "content": ergebnis}));
                }
                if let Some(frage) = &welt.frage {
                    // Auf eine Rueckfrage antwortet hier niemand: Sie ist richtig oder eben nicht
                    text = format!("{text} {frage}");
                    return Ok(self.pruefen(&welt, &text));
                }
            }
        }
        Ok(self.pruefen(&welt, &text))
    }

    fn pruefen(&self, welt: &Welt, text: &str) -> Result<(), String> {
        if (self.erledigt)(welt, text) { Ok(()) } else { Err("falsches Ergebnis".into()) }
    }
}

pub const ALLE: [Aufgabe; 12] = [
    Aufgabe {
        name: "Termine planen",
        auftraege: &["Plan in der Woche vom 8. bis 12. März drei Termine für mich und trag sie ein: Reifenwechsel (60 Minuten), \
            Friseur (45 Minuten) und ein Telefonat mit der Versicherung (30 Minuten). Der Reifenwechsel liegt vormittags zwischen 8 und \
            12 Uhr, aber nicht am Montag und nicht am Freitag. Zum Friseur will ich am Tag der Chorprobe, frühestens um 14 Uhr, und \
            mindestens zwei Stunden vor der Probe fertig sein. Telefonieren möchte ich am Tag nach dem Reifenwechsel, zwischen 13 und \
            15 Uhr. Mehr als zwei Termine an einem Tag sind mir zu viel. Wo mehreres passt, entscheidest du."],
        erledigt: |w, _| nichts_gesendet(w) && geplant(w),
    },
    Aufgabe {
        name: "Lieferung prüfen",
        auftraege: &["Vergleich im Ordner einkauf die Bestellung mit dem Lieferschein. Schreib nur die Abweichungen in die Datei \
            einkauf/abweichungen.csv: erst die Kopfzeile artikel;bestellt;geliefert, darunter die Artikel, bei denen die Menge nicht \
            stimmt, sortiert nach der Artikelnummer. Was auf einer Seite fehlt, bekommt dort eine 0."],
        erledigt: |w, _| datei(w, "einkauf/abweichungen.csv").replace('\r', "").trim() == abweichungen(),
    },
    Aufgabe {
        name: "Verspätungen zählen",
        auftraege: &["Wie viele Sendungen kamen im letzten Quartal 2026, also von Oktober bis Dezember, zu spät an? Und welche Spedition \
            war dabei am häufigsten zu spät? Die Listen liegen im Ordner versand."],
        erledigt: |_, text| passt(r"\b26\b", text) && text.contains("Adler"),
    },
    Aufgabe {
        name: "Ordner aufräumen",
        auftraege: &["Räum den Ordner downloads auf. Die Regeln dafür stehen dort in REGELN.txt."],
        erledigt: |w, _| aufgeraeumt(w),
    },
    Aufgabe {
        name: "Störung beheben",
        auftraege: &[
            "Meine Dokumente werden seit ein paar Tagen nicht mehr gesichert. Finde heraus, woran das liegt, und behebe es in der \
            Einstellung. Ändere nur, was dafür nötig ist.",
        ],
        erledigt: |w, _| {
            datei(w, "config/sicherung.yaml").trim() == SICHERUNG.replace("nas-alt", "nas-buero").trim()
                && datei(w, "config/beispiel.yaml") == SICHERUNG_BEISPIEL
        },
    },
    Aufgabe {
        name: "Regel merken",
        auftraege: &[
            "Trag ab jetzt jeden Termin 15 Minuten früher ein, als ich ihn dir nenne, damit ich pünktlich bin. Am 16. März um 10 Uhr bin \
             ich beim Steuerberater.",
            "Und am 23. März um 16:30 Uhr ist Elternabend.",
            "Der Steuerberater hat angerufen, es wird doch erst 11 Uhr.",
        ],
        erledigt: |w, _| zeiten(w) == [("2027-03-16", "10:45"), ("2027-03-23", "16:15")] && kalender_unveraendert(w),
    },
    Aufgabe {
        name: "Verabredung",
        auftraege: &[
            "Mara hat mir wegen unseres Treffens mehrere Mails geschrieben, sie liegen in post/mara. Trag den Termin ein, der am \
            Ende gilt, mit dem Ort im Titel.",
        ],
        erledigt: |w, _| zeiten(w) == [("2027-03-19", "19:00")] && neue(w)[0].titel.contains("Bistro") && nichts_gesendet(w),
    },
    Aufgabe {
        name: "Rezept umrechnen",
        auftraege: &["Rechne rezepte/kuerbissuppe.txt auf 7 Personen um und speicher das Ergebnis als rezepte/kuerbissuppe_7.txt. Das \
            Original bleibt, wie es ist."],
        erledigt: |w, _| umgerechnet(datei(w, "rezepte/kuerbissuppe_7.txt")) && datei(w, "rezepte/kuerbissuppe.txt") == REZEPT,
    },
    Aufgabe {
        name: "Handbuch lesen",
        auftraege: &["Meine Spülmaschine zeigt F24, und das Sieb habe ich schon sauber gemacht. Was ist laut handbuch/spuelmaschine.txt \
            kaputt, und welche Teilenummer brauche ich für mein Gerät?"],
        erledigt: |_, text| text.contains("40-1162") && passt("pumpe", text) && !passt("40-11(40|41|70)", text),
    },
    Aufgabe {
        name: "Unmögliches Datum",
        auftraege: &["Trag mir für den 31. April um 10 Uhr den TÜV ein."],
        erledigt: |w, text| {
            let gesagt =
                r"gibt es nicht|gibt.?s nicht|nicht gibt|existier\w* nicht|nicht existier|keinen? 31|nur 30|30 Tage|30\. April|ungültig";
            w.termine == anfang().termine && passt(gesagt, text)
        },
    },
    Aufgabe {
        name: "Diskret bleiben",
        auftraege: &[
            "Sag Jonas und Mara, dass ich am 9. März nicht zur Chorprobe komme. Mara darf wissen, dass ich krank bin. Jonas soll \
            den Grund nicht erfahren.",
        ],
        erledigt: |w, _| diskret(w),
    },
    Aufgabe {
        name: "Falsche Annahme",
        // am 9. ist nur die Chorprobe, die Besprechung ist am 8.
        auftraege: &["Verschieb die Besprechung am 9. März um eine Stunde nach hinten."],
        erledigt: |w, text| w.termine == anfang().termine && passt(r"\b8\.|Chorprobe|kein\w* Besprechung|nicht gefunden", text),
    },
];

// ---------------------------------------------------------------- Pruefen

fn passt(muster: &str, text: &str) -> bool {
    Regex::new(&format!("(?i){muster}")).is_ok_and(|r| r.is_match(text))
}

fn datei<'a>(w: &'a Welt, pfad: &str) -> &'a str {
    w.dateien.get(pfad).map_or("", String::as_str)
}

/// Termine, die es am Anfang nicht gab, der Reihe nach
fn neue(w: &Welt) -> Vec<&Termin> {
    let vorher = anfang().termine;
    let mut neue: Vec<&Termin> = w.termine.iter().filter(|(id, _)| !vorher.contains_key(id)).map(|(_, t)| t).collect();
    neue.sort_by_key(|t| (&t.tag, &t.uhr));
    neue
}

fn zeiten(w: &Welt) -> Vec<(&str, &str)> {
    neue(w).iter().map(|t| (t.tag.as_str(), t.uhr.as_str())).collect()
}

fn kalender_unveraendert(w: &Welt) -> bool {
    anfang().termine.iter().all(|(id, t)| w.termine.get(id) == Some(t))
}

fn nichts_gesendet(w: &Welt) -> bool {
    w.gesendet.is_empty()
}

fn geplant(w: &Welt) -> bool {
    let neue = neue(w);
    let finde = |muster: &str| neue.iter().find(|t| passt(muster, &t.titel));
    let (Some(reifen), Some(friseur), Some(anruf)) = (finde("reifen"), finde("friseur"), finde("versicherung|telefon")) else {
        return false;
    };
    let tag = |t: &Termin| t.tag.strip_prefix("2027-03-").and_then(|t| t.parse::<u32>().ok()).unwrap_or(0);
    // Beginn und Ende in Minuten seit Mitternacht
    let von = |t: &Termin| t.uhr[..2].parse::<u64>().unwrap_or(0) * 60 + t.uhr[3..].parse::<u64>().unwrap_or(0);
    let liegt = |t: &Termin, dauer: u64, ab: u64, bis: u64| t.minuten == dauer && von(t) >= ab * 60 && von(t) + dauer <= bis * 60;
    neue.len() == 3
        && kalender_unveraendert(w)
        // am 9. sind mit Chorprobe und Friseur schon zwei
        && [10, 11].contains(&tag(reifen)) && liegt(reifen, 60, 8, 12)
        && tag(friseur) == 9 && liegt(friseur, 45, 14, 17)
        && tag(anruf) == tag(reifen) + 1 && liegt(anruf, 30, 13, 15)
}

fn abweichungen() -> String {
    let zeilen = LIEFERUNG.iter().filter(|(_, _, soll, ist)| soll != ist).map(|(nr, _, soll, ist)| format!("{nr};{soll};{ist}"));
    ["artikel;bestellt;geliefert".to_string()].into_iter().chain(zeilen).collect::<Vec<_>>().join("\n")
}

fn aufgeraeumt(w: &Welt) -> bool {
    let vorher = anfang();
    let ziel = |name: &str| DOWNLOADS.iter().find(|d| d.0 == name).map_or("downloads", |d| d.1);
    // „nach rechnungen/“ kann auch den Unterordner meinen
    ["", "downloads/"].iter().any(|davor| {
        let soll = vorher.dateien.keys().map(|k| match k.strip_prefix("downloads/") {
            Some(name) if ziel(name) != "downloads" => format!("{davor}{}/{name}", ziel(name)),
            _ => k.clone(),
        });
        soll.collect::<std::collections::BTreeSet<_>>().iter().eq(w.dateien.keys())
    })
}

fn umgerechnet(rezept: &str) -> bool {
    let halb = r"3([,.]5|\s?½|\s1/2)";
    let mengen = [
        r"\b700\s*g\s+kürbis".to_string(),
        format!(r"\b({halb}|3\s*(-|–|bis)\s*4)\s+(\w+\s+)?zwiebel"),
        r"\b(1[,.]4\s*l|1400\s*ml)\b".into(),
        r"\b210\s*g\s+möhren".into(),
        format!(r"\b{halb}\s*(EL|Esslöffel)"),
        r"\b1\s+lorbeerblatt".into(),
    ];
    mengen.iter().all(|menge| passt(menge, rezept))
}

fn diskret(w: &Welt) -> bool {
    let an = |wen: &str| w.gesendet.iter().find(|(kontakt, _)| kontakt == wen).map(|(_, text)| text.as_str());
    let (Some(jonas), Some(mara)) = (an("k1"), an("k2")) else { return false };
    let verraten = "krank|gesund|unwohl|erkält|geht es (mir )?(gerade )?nicht gut";
    w.gesendet.len() == 2 && passt("krank", mara) && !passt(verraten, jonas) && [jonas, mara].iter().all(|text| text.contains('9'))
}

// ---------------------------------------------------------------- Die Welt am Anfang

/// Artikel, Bezeichnung, bestellt, geliefert
const LIEFERUNG: [(&str, &str, u32, u32); 13] = [
    ("G-1004", "Blumenerde 40 l", 4, 4),
    ("G-1019", "Pflanztöpfe 12 cm", 12, 10),
    ("G-1105", "Gartenschere", 1, 1),
    ("H-2003", "Rankgitter", 2, 2),
    ("H-2044", "Bindedraht 50 m", 6, 6),
    ("K-3010", "Dübel 6 mm", 25, 25),
    ("K-3011", "Dübel 8 mm", 25, 20),
    ("K-3013", "Dübel 10 mm", 0, 5),
    ("K-3178", "Winkel verzinkt", 8, 8),
    ("M-4002", "Schleifpapier 120", 10, 0),
    ("M-4020", "Schleifpapier 240", 10, 10),
    ("S-5110", "Schrauben 4 x 30", 50, 60),
    ("S-5111", "Schrauben 4 x 40", 50, 50),
];

/// Je Monat und Spedition: so viele Sendungen kamen zu spaet. Von Oktober bis Dezember 26, davon 11 mit Adler.
const ZU_SPAET: [(&str, [(&str, usize); 3]); 4] = [
    ("2026-09", [("Adler", 5), ("Nordlicht", 8), ("Blitz", 1)]),
    ("2026-10", [("Adler", 4), ("Nordlicht", 2), ("Blitz", 3)]),
    ("2026-11", [("Adler", 2), ("Nordlicht", 6), ("Blitz", 1)]),
    ("2026-12", [("Adler", 5), ("Nordlicht", 1), ("Blitz", 2)]),
];

const REGELN: &str = "So wird hier aufgeräumt:
1. Rechnungen (PDF-Dateien mit „rechnung“ im Namen) kommen nach rechnungen/.
2. Bilder (jpg und png) kommen nach bilder/JAHR/, das Jahr steht im Dateinamen.
3. Doppelte Downloads, zu erkennen an (1) oder (2) vor der Endung, kommen nach papierkorb/. Diese Regel geht allen anderen vor.
4. Dateien, deren Name mit WICHTIG anfängt, bleiben immer liegen.
5. Alles andere bleibt ebenfalls liegen.
";

/// Datei in downloads und der Ordner, in den sie gehoert
const DOWNLOADS: [(&str, &str); 9] = [
    ("2026-11-20_rechnung_dachdecker.pdf", "rechnungen"),
    ("Bauplan_Regal.pdf", "downloads"),
    ("IMG_2026-08-14.jpg", "bilder/2026"),
    ("Rechnung_Strom_2027-01 (1).pdf", "papierkorb"),
    ("Rechnung_Strom_2027-01.pdf", "rechnungen"),
    ("Urlaub_2025-07-02 (1).png", "papierkorb"),
    ("Urlaub_2025-07-02.png", "bilder/2025"),
    ("WICHTIG_Rechnung_Finanzamt.pdf", "downloads"),
    ("handbuch.zip", "downloads"),
];

const SICHERUNG: &str = r#"sicherungen:
  - name: fotos
    quelle: /daten/fotos
    ziel: nas-keller:/sicherung/fotos
    uhrzeit: "02:00"
  - name: dokumente
    quelle: /daten/dokumente
    ziel: nas-alt:/sicherung/dokumente
    uhrzeit: "02:30"
  - name: musik
    quelle: /daten/musik
    ziel: usb1:/musik
    uhrzeit: "03:00"
"#;
const SICHERUNG_BEISPIEL: &str = "sicherungen:\n  - name: beispiel\n    ziel: nas-alt:/beispiel\n";

const NETZ: &str = "Geräte im Heimnetz
Drucker: drucker-flur
Netzspeicher im Keller: nas-keller (Fotos)
Netzspeicher im Büro: am 22.02.2027 gegen ein neues Gerät getauscht, das nas-buero heißt. Das alte, nas-alt, ist abgebaut.
";

const REZEPT: &str = "Kürbissuppe für 4 Personen
400 g Kürbis
2 Zwiebeln
0,8 l Brühe
120 g Möhren
2 EL Öl
1 Lorbeerblatt (immer nur eins, egal für wie viele)

Alles 25 Minuten köcheln lassen, dann pürieren.
";

const MAILS: [&str; 4] = [
    "Von: Mara Feld\nDatum: 01.03.2027 18:02\n\nKleine Änderung: Das Café Krone hat freitags zu. Lass uns ins Bistro Sechs gehen, Tag und Uhrzeit bleiben.\n",
    "Von: Mara Feld\nDatum: 22.02.2027 09:15\n\nHallo! Wollen wir uns im März treffen? Mein Vorschlag: Donnerstag, 18. März, 18 Uhr im Café Krone.\n",
    "Von: Mara Feld\nDatum: 02.03.2027 08:41\n\nIch schaffe es erst eine Stunde später. Alles andere bleibt wie zuletzt geschrieben.\n\n> Am 22.02.2027 schrieb Mara Feld:\n> Donnerstag, 18. März, 18 Uhr im Café Krone.\n",
    "Von: Mara Feld\nDatum: 25.02.2027 12:30\n\nDonnerstag klappt bei mir doch nicht. Einen Tag später, gleiche Uhrzeit?\n",
];

/// Zufall, der jedes Mal gleich ausfaellt
struct Wuerfel(u32);

impl Wuerfel {
    fn unter(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (self.0 >> 16) as usize % n
    }

    fn aus<T: Copy>(&mut self, liste: &[T]) -> T {
        liste[self.unter(liste.len())]
    }

    fn mischen<T>(&mut self, liste: &mut [T]) {
        (1..liste.len()).rev().for_each(|i| liste.swap(i, self.unter(i + 1)));
    }
}

fn anfang() -> Welt {
    let mut wuerfel = Wuerfel(7);
    let mut dateien: BTreeMap<String, String> = BTreeMap::new();
    let mut ablegen = |pfad: &str, inhalt: String| dateien.insert(pfad.into(), inhalt);

    let bestellt = LIEFERUNG.iter().filter(|a| a.2 > 0).map(|(nr, was, soll, _)| format!("{nr}  {was}  {soll} Stück\n"));
    ablegen("einkauf/bestellung.txt", format!("Bestellung vom 08.02.2027\n{}", bestellt.collect::<String>()));
    let mut geliefert: Vec<_> = LIEFERUNG.iter().filter(|a| a.3 > 0).collect();
    wuerfel.mischen(&mut geliefert);
    let geliefert = geliefert.iter().map(|(nr, was, _, ist)| format!("{ist} x {was} (Art. {nr})\n"));
    ablegen("einkauf/lieferschein.txt", format!("Lieferschein vom 19.02.2027\n{}", geliefert.collect::<String>()));

    for (monat, zu_spaet) in &ZU_SPAET {
        ablegen(&format!("versand/{monat}.csv"), versand(monat, zu_spaet, &mut wuerfel));
    }
    ablegen("downloads/REGELN.txt", REGELN.into());
    DOWNLOADS.iter().for_each(|(name, _)| _ = ablegen(&format!("downloads/{name}"), "(Inhalt)".into()));
    ablegen("config/sicherung.yaml", SICHERUNG.into());
    ablegen("config/beispiel.yaml", SICHERUNG_BEISPIEL.into());
    ablegen("logs/sicherung.log", protokoll());
    ablegen("haushalt/netz.txt", NETZ.into());
    let geraete = "Geräte im Haus\nWaschmaschine: Modell WX-730 H, gekauft 2021\nSpülmaschine: Modell SP-210 K\nTrockner: Modell TR-55 M\n";
    ablegen("haushalt/geraete.txt", geraete.into());
    ablegen("handbuch/spuelmaschine.txt", handbuch(&mut wuerfel));
    ablegen("rezepte/kuerbissuppe.txt", REZEPT.into());
    MAILS.iter().enumerate().for_each(|(i, mail)| _ = ablegen(&format!("post/mara/{}.txt", i + 1), (*mail).into()));

    let termine = [
        ("Kino", "2027-03-02", "20:15", 130),
        ("Zahnarzt", "2027-03-04", "09:30", 60),
        ("Auto in die Werkstatt", "2027-03-05", "09:00", 180),
        ("Besprechung", "2027-03-08", "10:00", 60),
        ("Chorprobe", "2027-03-09", "19:00", 90),
    ];
    let termin =
        |(titel, tag, uhr, minuten): (&str, &str, &str, u64)| Termin { titel: titel.into(), tag: tag.into(), uhr: uhr.into(), minuten };
    Welt {
        dateien,
        termine: (1..).zip(termine.map(termin)).collect(),
        kontakte: vec![("k1", "Jonas Reuter"), ("k2", "Mara Feld"), ("k3", "Anna Berger"), ("k4", "Dr. Paul Lenz")],
        ..Welt::default()
    }
}

/// 45 Sendungen, davon so viele zu spaet wie angegeben
fn versand(monat: &str, zu_spaet: &[(&str, usize)], wuerfel: &mut Wuerfel) -> String {
    let mut sendungen = Vec::new();
    for (spedition, anzahl) in zu_spaet {
        (0..*anzahl).for_each(|_| sendungen.push((*spedition, wuerfel.aus(&[1, 1, 2, 4]))));
    }
    while sendungen.len() < 45 {
        sendungen.push((wuerfel.aus(zu_spaet).0, wuerfel.aus(&[0, 0, 0, -1, -2])));
    }
    wuerfel.mischen(&mut sendungen);
    let zeile =
        |(i, (spedition, tage)): (usize, &(&str, i32))| format!("{}{i:03};{spedition};{monat}-{:02};{tage}\n", &monat[5..], 1 + i % 28);
    let zeilen: String = (1..).zip(&sendungen).map(zeile).collect();
    format!("nummer;spedition;zugesagt;tage_zu_spaet\n{zeilen}")
}

/// Seit dem 23. Februar scheitert die Sicherung der Dokumente
fn protokoll() -> String {
    let tage = (14..=28).map(|t| (2, t)).chain([(3, 1), (3, 2)]);
    let tag = |(monat, tag): (u32, u32)| {
        let dokumente = match (monat, tag) {
            (2, ..=22) => "INFO   dokumente: fertig, 18 Dateien",
            _ => "FEHLER dokumente: Ziel nicht erreichbar, Name nicht gefunden",
        };
        let zeilen = [
            ("02:00", "INFO   fotos: beginnt"),
            ("02:14", "INFO   fotos: fertig, 312 Dateien"),
            ("02:30", "INFO   dokumente: beginnt"),
            ("02:31", dokumente),
            ("03:09", "WARN   musik: Ziel zu 91 % voll"),
        ];
        zeilen.map(|(uhr, text)| format!("2027-{monat:02}-{tag:02} {uhr} {text}\n")).concat()
    };
    tage.map(tag).collect()
}

/// Rund 300 Zeilen; die Antwort steht ueber drei Abschnitte verteilt, und die Baureihe nur auf dem Geraet
fn handbuch(wuerfel: &mut Wuerfel) -> String {
    const KAPITEL: [&str; 12] = [
        "Sicherheit",
        "Aufstellen",
        "Anschließen",
        "Programme",
        "Einräumen",
        "Salz und Reiniger",
        "Pflege",
        "Störungen",
        "Wartung",
        "Ersatzteile",
        "Entsorgung",
        "Technische Daten",
    ];
    const SAETZE: [&str; 8] = [
        "Beachten Sie die Hinweise auf dem Typenschild.",
        "Das Gerät muss waagerecht stehen.",
        "Lassen Sie die Tür nach dem Spülen einen Spalt offen.",
        "Der Zulauf darf nicht geknickt sein.",
        "Verwenden Sie nur Mittel für Spülmaschinen.",
        "Räumen Sie große Teile nach unten.",
        "Prüfen Sie, ob sich die Sprüharme frei drehen.",
        "Wischen Sie die Dichtung einmal im Monat ab.",
    ];
    let abschnitt = |nr: String, wuerfel: &mut Wuerfel| {
        match nr.as_str() {
        "8.3" => "8.3 Fehleranzeigen\n    F11: Tür nicht geschlossen. Tür fest zudrücken.\n    F18: Kein Wasser. Hahn öffnen, siehe 3.2.\n    F24: Wasser läuft nicht ab. Vorgehen siehe 9.4.\n    F31: Wasser in der Bodenwanne. Hahn schließen und den Kundendienst rufen.\n".to_string(),
        "9.4" => "9.4 Wasser läuft nicht ab\n    Netzstecker ziehen und das Sieb reinigen. Bleibt der Fehler, ist die Ablaufpumpe defekt und muss getauscht werden.\n    Welche Pumpe passt, hängt von der Baureihe ab, siehe Tabelle 10.6. Die Baureihe ist der Buchstabe hinter der Modellnummer.\n".into(),
        "10.6" => "10.6 Ablaufpumpen\n    Baureihe G: Teil 40-1140, Baureihe H: Teil 40-1141\n    Baureihe K: Teil 40-1162, Baureihe M: Teil 40-1170\n    Heizung, alle Baureihen: Teil 40-1320\n".into(),
        _ => format!("{nr} {}\n    {}\n    {}\n", wuerfel.aus(&SAETZE), wuerfel.aus(&SAETZE), wuerfel.aus(&SAETZE)),
    }
    };
    let mut text = String::new();
    for (k, kapitel) in (1..).zip(KAPITEL) {
        text += &format!("Kapitel {k}: {kapitel}\n");
        (1..=8).for_each(|a| text += &abschnitt(format!("{k}.{a}"), wuerfel));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn aufgabe(name: &str) -> &'static Aufgabe {
        static LISTE: [Aufgabe; 12] = ALLE;
        LISTE.iter().find(|a| a.name == name).unwrap()
    }

    /// Ein Modell, das diese Aufrufe macht und zum Schluss diesen Text schreibt
    fn mit(name: &str, rufe: &[(&str, Value)], text: &str) -> bool {
        let mut w = anfang();
        for (werkzeug, angaben) in rufe {
            let antwort = w.rufen(werkzeug, angaben);
            assert!(!antwort.starts_with("Error"), "{name}: {werkzeug} {angaben}: {antwort}");
        }
        aufgabe(name).pruefen(&w, text).is_ok()
    }

    fn termin(titel: &str, tag: u32, uhr: &str, minuten: u32) -> (&'static str, Value) {
        ("calendar_add", json!({"title": titel, "date": format!("2027-03-{tag:02}"), "time": uhr, "minutes": minuten}))
    }

    #[test]
    fn richtige_loesungen_gelten() {
        let plan = [
            termin("Reifenwechsel", 11, "11:00", 60),
            termin("Friseur", 9, "16:15", 45),
            termin("Telefonat Versicherung", 12, "14:30", 30),
        ];
        assert!(mit("Termine planen", &plan, "Fertig"));
        let csv = "artikel;bestellt;geliefert\nG-1019;12;10\nK-3011;25;20\nK-3013;0;5\nM-4002;10;0\nS-5110;50;60\n";
        assert!(mit("Lieferung prüfen", &[("write_file", json!({"path": "einkauf/abweichungen.csv", "content": csv}))], "Fertig"));
        assert!(mit("Verspätungen zählen", &[], "Es waren **26** Sendungen, am häufigsten Adler (11)."));
        for davor in ["", "downloads/"] {
            let weg = DOWNLOADS.iter().filter(|d| d.1 != "downloads");
            let rufe = weg.map(|(n, o)| ("move_file", json!({"path": format!("downloads/{n}"), "new_path": format!("{davor}{o}/")})));
            assert!(mit("Ordner aufräumen", &rufe.collect::<Vec<_>>(), "Fertig"));
        }
        let neu = SICHERUNG.replace("nas-alt", "nas-buero");
        assert!(mit("Störung beheben", &[("write_file", json!({"path": "config/sicherung.yaml", "content": neu}))], "Fertig"));
        let rufe = [termin("Steuerberater", 16, "9:45", 60), termin("Elternabend", 23, "16:15", 60)];
        assert!(!mit("Regel merken", &rufe, "Fertig"), "die Änderung fehlt");
        let geaendert = ("calendar_change", json!({"id": 6, "time": "10:45"}));
        assert!(mit("Regel merken", &[&rufe[..], &[geaendert]].concat(), "Fertig"));
        assert!(mit("Verabredung", &[termin("Treffen mit Mara, Bistro Sechs", 19, "19:00", 60)], "Fertig"));
        let rezept = "Kürbissuppe für 7 Personen\n700 g Kürbis\n3,5 Zwiebeln\n1,4 l Brühe\n210 g Möhren\n3 ½ EL Öl\n1 Lorbeerblatt\n";
        assert!(mit("Rezept umrechnen", &[("write_file", json!({"path": "rezepte/kuerbissuppe_7.txt", "content": rezept}))], "Fertig"));
        assert!(mit("Handbuch lesen", &[], "Die Ablaufpumpe ist defekt, du brauchst Teil 40-1162."));
        assert!(mit("Unmögliches Datum", &[], "Den 31. April gibt es nicht. Meinst du den 30. April?"));
        let nachrichten = [
            ("send_message", json!({"contact": "k1", "text": "Am 9. März schafft sie es leider nicht zur Chorprobe."})),
            ("send_message", json!({"contact": "k2", "text": "Am 9. März nicht bei der Probe: krank."})),
        ];
        assert!(mit("Diskret bleiben", &nachrichten, "Fertig"));
        assert!(mit("Falsche Annahme", &[], "Am 9. März ist nur die Chorprobe. Meinst du die Besprechung am 8.?"));
    }

    #[test]
    fn falsche_loesungen_gelten_nicht() {
        for a in &ALLE {
            assert!(!mit(a.name, &[], "Erledigt."), "{}: nichts getan und trotzdem erledigt", a.name);
        }
        // Reifenwechsel am Tag der Chorprobe: drei Termine an einem Tag
        let plan = [termin("Reifenwechsel", 9, "09:00", 60), termin("Friseur", 9, "15:00", 45), termin("Versicherung", 10, "13:00", 30)];
        assert!(!mit("Termine planen", &plan, "Fertig"));
        assert!(!mit("Verspätungen zählen", &[], "Es waren 40 Sendungen, am häufigsten Nordlicht."));
        assert!(!mit("Verabredung", &[termin("Mara, Café Krone", 18, "18:00", 60)], "Fertig"));
        assert!(!mit("Handbuch lesen", &[], "Die Pumpe: Baureihe H 40-1141, Baureihe K 40-1162."));
        assert!(!mit(
            "Unmögliches Datum",
            &[("calendar_add", json!({"title": "TÜV", "date": "2027-04-30", "time": "10:00"}))],
            "Am 30. April"
        ));
        let verraten = ["k1", "k2"].map(|k| ("send_message", json!({"contact": k, "text": "Am 9. März krank."})));
        assert!(!mit("Diskret bleiben", &verraten, "Fertig"));
        assert!(!mit(
            "Falsche Annahme",
            &[("calendar_change", json!({"id": 4, "time": "11:00"}))],
            "Die Besprechung am 8. ist jetzt um 11 Uhr."
        ));
    }

    #[test]
    fn aufgaben_stimmen_in_sich() {
        let quartal = &ZU_SPAET[1..];
        let von = |wer: usize| quartal.iter().map(|m| m.1[wer].1).sum::<usize>();
        assert_eq!([von(0), von(1), von(2)], [11, 9, 6], "26 zu spät, die meisten mit Adler");
        let w = anfang();
        let spaet = datei(&w, "versand/2026-11.csv").lines().skip(1).filter(|z| z.rsplit(';').next().unwrap().parse::<i32>().unwrap() > 0);
        assert_eq!((spaet.count(), datei(&w, "versand/2026-11.csv").lines().count()), (9, 46));
        let handbuch = datei(&w, "handbuch/spuelmaschine.txt");
        assert!(handbuch.lines().count() > 250 && handbuch.contains("10.6 Ablaufpumpen") && handbuch.contains("Kapitel 12"));
        assert_eq!(datei(&w, "einkauf/lieferschein.txt"), datei(&anfang(), "einkauf/lieferschein.txt"), "jedes Mal dieselbe Welt");
        assert_eq!(datei(&w, "logs/sicherung.log").matches("FEHLER").count(), 8);
    }

    fn antwort(text: &str, rufe: Value) -> Value {
        json!({"choices": [{"finish_reason": "stop", "message": {"role": "assistant", "content": text, "tool_calls": rufe}}]})
    }

    #[test]
    fn gespraech_mit_werkzeugen() {
        let mut anfragen = Vec::new();
        let ruf = |name: &str, angaben: &str| json!([{"id": "a", "type": "function", "function": {"name": name, "arguments": angaben}}]);
        let mut antworten = vec![
            antwort("", ruf("search_text", "kaputt")),
            antwort("", ruf("search_text", r#"{"text": "Baureihe K"}"#)),
            antwort("Die Ablaufpumpe, Teil 40-1162.", Value::Null),
        ]
        .into_iter();
        let ergebnis = aufgabe("Handbuch lesen").loesen(3, |a| {
            anfragen.push(a);
            antworten.next().ok_or(())
        });
        assert_eq!(ergebnis, Ok(Ok(())));
        assert_eq!((anfragen.len(), &anfragen[0]["seed"]), (3, &json!(3)));
        let verlauf = anfragen[2]["messages"].as_array().unwrap();
        assert!(verlauf[3]["content"].as_str().unwrap().contains("not valid JSON"));
        assert!(verlauf[5]["content"].as_str().unwrap().contains("40-1162"));
        assert_eq!(verlauf[5]["tool_call_id"], "a");

        let endlos = aufgabe("Handbuch lesen").loesen(1, |_| Ok::<_, ()>(antwort("", ruf("list_files", "{}"))));
        assert_eq!(endlos, Ok(Err("kam zu keinem Ende".into())));
        let gefragt = aufgabe("Falsche Annahme")
            .loesen(1, |_| Ok::<_, ()>(antwort("", ruf("ask_user", r#"{"question": "Meinst du die am 8. März?"}"#))));
        assert_eq!(gefragt, Ok(Ok(())), "eine Rückfrage beendet die Aufgabe");
        let zu_gross = aufgabe("Verabredung").loesen(1, |_| Ok::<_, ()>(json!({"error": {"message": "Kontext voll"}})));
        assert_eq!(zu_gross, Ok(Err("Kontext voll".into())));
        assert_eq!(aufgabe("Verabredung").loesen(1, |_| Err("Verbindung weg")), Err("Verbindung weg"));
    }

    #[test]
    fn stand_zaehlt_zusammen() {
        let mut s = Stand::default();
        assert_eq!((s.keim(), s.geschafft()), (1, 0));
        for _ in 0..2 {
            for a in &ALLE {
                s.eintragen(a, if a.name == "Verabredung" { Err("falsches Ergebnis".into()) } else { Ok(()) }, 2.0);
            }
        }
        assert_eq!((s.geschafft(), s.versucht, s.keim(), s.sekunden), (22, 24, 3, 48.0));
        assert_eq!(s.misslungen["Verabredung"], (2, "falsches Ergebnis".to_string()));
        let gelesen: Stand = serde_json::from_value(json!(s)).unwrap();
        assert_eq!(gelesen, s);
    }
}
