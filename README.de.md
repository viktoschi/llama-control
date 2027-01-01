# Llama Control

**Windows-Programm für lokale Sprachmodelle mit llama.cpp: Speicherplan vor dem Start, automatischer Modellwechsel und eine
gemeinsame Adresse für alle Modelle.** Bilder und Videos kommen von ComfyUI, Stimmen und Musik von audio.cpp. In Rust geschrieben
(egui), ohne Weboberfläche.

[English version](README.md) · [Download](https://github.com/viktoschi/llama-control/releases/latest) · [MITNC-1.0-Lizenz](LICENSE)

![Modellansicht mit Speicherplan](docs/models.png)

![Vorlagen von ComfyUI mit Größe der Modelle](docs/templates.png)

![Modelle zum Vorlesen, Mitschreiben und für Musik](docs/audio.png)

![Verbrauch je Tag und Modell](docs/usage.png)

<sub>Die Bilder zeigen Beispielwerte.</sub>

## Einrichten

1. Zip vom [neuesten Release](https://github.com/viktoschi/llama-control/releases/latest) in einen eigenen Ordner entpacken.
   Die Einstellungen liegen neben der exe. Die exe ist nicht signiert, Windows warnt deshalb eventuell; eine SHA256-Datei liegt bei.
2. `LlamaControl.exe` starten und der Einrichtung folgen: llama.cpp installieren, Modellordner füllen oder wählen, auf Wunsch
   LiteLLM, ComfyUI und audio.cpp dazu. Alles landet unterhalb dieses Ordners (`llama.cpp`, `modelle`, `litellm`,
   `ComfyUI_windows_portable`, `audio.cpp`); bei jedem Schritt geht auch ein eigener Ordner oder eine vorhandene Installation.

Nötig sind Windows 10 oder 11 und am besten eine NVIDIA-Karte. Auf dem PC muss sonst nichts installiert sein:
- **llama.cpp** kommt von GitHub, passend zum Treiber und samt CUDA-Laufzeit (ohne NVIDIA-Karte die Vulkan-Fassung).
- **LiteLLM** bringt über [uv](https://github.com/astral-sh/uv) sein eigenes Python mit; dabei entsteht ein zufälliger Zugangsschlüssel.
- **ComfyUI** ist die portable Fassung für NVIDIA. Aktualisiert wird mit dessen eigenem Updater (stabile Fassung, mit Sicherungszweig).
- **[audio.cpp](https://github.com/0xShug0/audio.cpp)** kommt wie llama.cpp von GitHub, passend zum Treiber oder als Vulkan-Fassung.

Startoptionen von ComfyUI stehen im Reiter „Startoptionen“, darunter ein eigener Ordner für alle Bildmodelle (`--models-directory`).
Für llama-server gibt es je Profil „Weitere Argumente“ unter „Erweitert“.

Alle Downloads von GitHub werden mit der SHA-256-Summe verglichen. Eigene Ordner stehen in `einstellungen.json`
(`llama_ordner`, `modell_ordner`, `litellm_ordner`, `audio_ordner`, `audio_modelle`) und `bilder.json` (`comfy_ordner`).

**Hilfe für Einsteiger:** Info-Symbole erklären jede Einstellung mit einer Empfehlung, jeder Reiter hat eine Einführung. Das
Fragezeichen oben schaltet beides ab und wieder an. Die Texte stehen in `src\ui\hilfe.rs`.

## Bedienen

Fenster schließen = weiter im **Infobereich** neben der Uhr
(Sonne: grün = Modell läuft, orange = lädt, grau = gestoppt). Rechtsklick dort: Start, Stopp, Neustart,
Modell wechseln, Mit Windows starten, Dunkler Modus, Beenden. Linksklick öffnet das Fenster.
Eine zweite Instanz holt nur das Fenster der ersten nach vorn.

Das Fenster hat oben fünf Reiter: **Modelle**, **LiteLLM**, **ComfyUI**, **audio.cpp** und **Einstellungen** (Llama Control und
llama.cpp mit Version und Update, Chat, Laden und Entladen).
Nach neuen Versionen von llama.cpp, LiteLLM, ComfyUI, audio.cpp und sich selbst sieht es beim Start und einmal am Tag; dann steht
unter dem Reiter „… verfügbar“. Installiert wird erst auf Klick.
Unter jedem Namen steht der Zustand, rechts daneben GPU- und RAM-Belegung. Unten zeigt eine Zeile die letzte Meldung und rechts
Temperatur und Leistung der Grafikkarte; ein Klick auf den Pfeil öffnet das Protokoll.
Es steht mit Datum auch in `logs\llama-control.log` und übersteht Neustart und Absturz. Darin steht auch, wann der PC im
Standby war und wann Llama Control selbst plötzlich viel mehr Speicher belegt.

**Schnellchat:** Eine Tastenkombination (Alt + Leertaste oder eine von zwei anderen) öffnet aus jedem Programm ein kleines Chatfenster.
Es antwortet das geladene Modell, sonst wird das zuletzt benutzte geladen. In Vollbild-Programmen bleibt die Taste frei.
Ab Werk aus, der Schalter steht unter „Einstellungen“.

Ist Port 8099 schon belegt (etwa von einer zweiten, alten Steuerung), zeigt Llama Control das unten rechts an.

Autostart: `Llama Control.lnk` im Autostart-Ordner, startet `LlamaControl.exe --versteckt`.

## Updates und der Weg zurück

- **Llama Control** lädt sein neues Release, prüft die SHA-256-Prüfsumme, ersetzt die exe und startet neu. Ein laufendes
  Modell (mit seinem Profil), LiteLLM und ComfyUI laufen danach wieder.
- **llama.cpp:** Die vorige Fassung bleibt aufgehoben. Startet die neue gar nicht, kommt von allein die alte zurück, und
  „Zurück zu b…“ holt sie jederzeit. Ältere Downloads werden gelöscht.
- **LiteLLM:** Startet eine neue Version nicht, stellt Llama Control die vorige samt allen Paketen wieder her und empfiehlt
  die fehlgeschlagene nicht noch einmal.
- **Downloads:** Kommt eine Minute lang nichts mehr an, bricht der Download mit einer Meldung ab, statt stundenlang zu warten.

## Funktionen

- **Sampling-Empfehlung je Modell** steht in `modelle.json` unter `"sampling"` (temp, top_p, top_k, min_p,
  presence_penalty, repeat_penalty). Neue Profile starten damit; der Knopf „Empfehlung übernehmen“ erscheint
  nur, wenn das Feld da ist.
- **GGUF-Kopf wird gelesen:** Gewichte, Experten (MoE), Engram (`per_layer_token_embd`), MTP, Kontext,
  Attention-Schichten, Sliding Window (Muster je Schicht, Gemma 3 fest 5:1, Schleifen bei Inkling).
- **Speicherplan** vor dem Start: je ein Balken für GPU und RAM, Ampel (passt / knapp / passt nicht), Einzelheiten beim Überfahren.
  Werte: Messung vom letzten Start > `kv_kib_je_token` in `modelle.json` > Schätzung aus dem GGUF.
  Er warnt auch, wenn Windows danach kaum noch Speicher zusagen kann. RAM und Auslagerungsdatei zählen dabei zusammen, und
  belegter Grafikspeicher zählt mit; ist beides verplant, stürzen andere Programme ab.
- **Zwischenstände begrenzt:** llama-server hält je Gespräch bis zu 32 Zwischenstände im RAM, bei Qwen4 mit je 70 MiB und mehr. Sie zählen
  nicht zum Prompt-Cache. Llama Control richtet ihre Zahl nach dessen Größe (`--ctx-checkpoints` 4 bis 32); eine eigene Angabe
  unter „Weitere Argumente“ gilt.
- **Verteilung:** automatisch, nur GPU, nur CPU (Grafikkarte bleibt frei) oder Experten-Cache (`-cmoe --moe-cache-mib`). Die Automatik
  legt lieber den Bildteil auf die CPU, als in den Cache-Modus zu gehen.
- **Engram-Wahl:** alle Fassungen im Modellordner und in `engram\` (eingebaut IQ4_NL, Q5_1, Q8_0, BF16) mit
  Größe und KLD (Unsloth), dazu Dateien aus `"engram_dateien"` in `modelle.json`; Ablage SSD (`--lazy-mode on`) oder RAM (`off`). Externe Fassung über `--ple`.
- **Schneller decodieren:** Mehrere Wörter werden im Voraus geraten und in einem Schritt geprüft; die Antwort bleibt gleich gut.
  **MTP** bringen manche Modelle mit. **DFlash2** ist eine eigene kleine GGUF-Datei für genau ein Modell. Sie gehört in dessen Ordner
  oder in `dflash\` darunter und braucht „dflash“ im Namen. Llama Control sieht nach, ob sie zum Modell passt, und nimmt sie bei
  „Auto“ statt MTP. Reicht der Grafikspeicher nur ohne Vorhersage, lässt „Auto“ sie weg. Nötig ist llama.cpp ab Build 13382.
  Dateien für Qwen4, die vor Mitte Dezember 2026 umgewandelt wurden, fehlt ein Eintrag (`dflash.target_feature_tap`). Damit rät
  DFlash2 meist falsch, „Auto“ bleibt dann bei MTP.
- **Messungen:** Nach jedem Start liest die Steuerung die Puffer aus `logs\start.log` (`-lv 4`) und den
  GPU-Zuwachs und speichert sie in `messwerte.json`. Der nächste Plan rechnet damit. Was eine Stimme oder ein anderes Modell von
  audio.cpp braucht, misst sie beim ersten Rechnen (`messwerte_ton.json`); bis dahin ist es geschätzt.
- **Startmodelle:** Wer noch kein Modell hat, lädt beim ersten Start oder unter „Modelle hinzufügen“ mit einem Klick MiniCPM5 1B (0,7 GB)
  oder 2B (1,6 GB) von Hugging Face, mit fester Prüfsumme und den Werten des Herstellers.
- **Modelle von Hugging Face:** „Modelle hinzufügen“ sucht dort nach GGUF-Modellen und zeigt zu jeder Fassung vor dem Download,
  ob sie auf die Grafikkarte passt. Dafür liest es nur den Anfang der Datei. Downloads lassen sich anhalten und machen nach
  Abbruch, Standby oder Neustart dort weiter, wo sie waren; am Ende wird die Prüfsumme verglichen. Bildteil und geteilte Dateien
  kommen mit. Modelle, die ein Konto verlangen, gehen nicht.
- **Profile vergleichen:** Hat ein Modell mehrere Profile, lädt „Vergleichen“ eines nach dem anderen, misst Lesen und Schreiben in
  Token/s, GPU und RAM und merkt sich die Werte in `vergleiche.json`. Danach läuft wieder, was vorher lief.
  Mit **Aufgaben** löst jedes Profil dazu zwölf Aufträge mit Werkzeugen: Termine planen, in Dateien suchen, bei falschen Angaben
  nachfragen. Dateien, Kalender und Kontakte dafür sind erfunden und stehen nur im Speicher.
- **Agent-Modus:** Im Chat darf das Modell Dateien lesen und schreiben, aber nur im Arbeitsordner. Ab Werk aus.
  Verlassen darf es ihn nur mit einem eigenen Haken, der auch Befehle erlaubt und beim Ausschalten verfällt. Die Werkzeuge sind ein eigener MCP-Server statt `--tools`, denn die kennen keine Ordnergrenze.
- **Bilder im Chat:** Das Textmodell lässt ComfyUI malen, das Bild erscheint im Chat (`--bildwerkzeug`). Passen beide nicht zugleich auf die
  Grafikkarte, schläft das Textmodell dafür ein (`--sleep-idle-seconds`). Ab Werk aus.
- **Chat-Extras je Profil:** Jedes Profil kann Websuche, Bilder und Agent abschalten, etwa eines, das nur Programme benutzen.
  Dann schläft das Textmodell dafür auch nicht ein.
- **Websuche im Chat:** Der Schalter links gibt dem Chat im Browser die Suche von Exa, ohne Konto und ohne Einrichtung. Ab Werk
  aus, denn die Suchanfragen verlassen den PC. llama-server startet dafür `LlamaControl.exe --websuche` als MCP-Server.
- **Vorlagen für Bilder, Videos, Musik und 3D:** Der Unterreiter „Vorlagen“ zeigt die Workflows, die ComfyUI mitbringt, und sagt, was
  davon auf den PC passt. Fehlende Modelldateien lädt er von Hugging Face in die richtigen Unterordner, mit Prüfsumme und
  fortsetzbar. „In ComfyUI öffnen“ startet ComfyUI und zeigt die Vorlage im Browser.
- **Stimmen, Diktat und Musik:** audio.cpp liest vor, schreibt mit, singt und trennt Lieder in ihre Spuren. Im Reiter „audio.cpp“
  stehen die Modelle nach ihrem Zweck, jedes mit einem Knopf zum Herunterladen, Laden oder Entladen. Ist eine Stimme geladen, lässt
  sich dort wählen, wer vorliest, und gleich anhören; die Wahl gilt auch für Programme, die keine Stimme nennen. Bedient wird es im
  Browser oder über die Weiche. Diktat nimmt WAV-Dateien an. TinyASR (winzig, rechnet ohne Grafikkarte) erkennt die Sprache nicht
  selbst; nennt ein Programm keine, setzt die Weiche die Sprache von Windows ein, sonst die erste des Pakets. Selbst umgewandelte
  Modelle (`audiocpp_gguf`), etwa ein eigenes Training, brauchen nur im Modellordner zu liegen.
- **Entladen bei Ruhe:** Kommt so lange keine Anfrage wie unter „Textmodell entladen nach“ eingestellt (Standard 30 Minuten), wird das
  Modell entladen. Gezählt werden auch Anfragen direkt an den llama-server (aus `/metrics`). Es betrifft nur Modelle, die
  diese Steuerung gestartet hat. ComfyUI und audio.cpp haben dafür eine eigene Zeit („Bild und Ton entladen nach“), gezählt
  ab dem letzten Auftrag.
- **Verbrauch:** LiteLLM meldet nach jeder Anfrage die Tokenzahlen an die Weiche (`POST /nutzung`, nur mit Schlüssel);
  `nutzung.json` sammelt sie je Tag und Modell, ohne Texte. Anfragen an LiteLLM vorbei fehlen dort.
- **Live:** Token/s (Prompt, Ausgabe) aus `/metrics`, RAM und GPU je Modell.
- **Modelle hinzufügen:** findet neue GGUFs im Modellordner (`modell_ordner` in `einstellungen.json`) und trägt sie in `modelle.json` ein.
  Empfiehlt der Hersteller in der GGUF Werte fürs Sampling, beginnen neue Profile damit.
- **Sichere Dateien:** JSON-Dateien werden erst daneben geschrieben und dann umbenannt, ein Absturz hinterlässt also
  keine halbe Datei. Lässt sich eine nicht lesen, steht das unten im Fenster; vor dem Überschreiben bleibt sie als
  `.defekt` liegen.

## Claude Code, Codex und andere Programme

„Einstellungen“ → „Programme anschließen“ gibt fertige Zeilen zum Einfügen. Für Claude Code gelten sie nur in dem einen
PowerShell-Fenster, für Codex in einem eigenen Profil; ohne sie arbeiten beide weiter mit dem Konto ihres Anbieters. Für alles
andere genügt die Adresse `http://127.0.0.1:8098/v1`, ein Schlüssel ist nicht nötig.

- Das Profil sollte mindestens 32K Kontext haben, besser 64K. Allein die Anweisungen von Claude Code brauchen rund 13.500 Token.
- Verlangt ein Programm eine Denkstufe, die das Modell nicht kennt (`minimal`, `medium`, `max` …), nimmt die Weiche die nächste
  passende. Systemtexte mitten im Gespräch werden zu Hinweisen, wenn die Chat-Vorlage sie sonst ablehnt (`src/anpassung.rs`).

## Weiche und LiteLLM (für OpenCode & Co.)

```
OpenCode ─► LiteLLM 127.0.0.1:4000 ─┬─► Cloud-Anbieter (aus litellm\anbieter.json + deren /models)
                                    ├─► Weiche 127.0.0.1:8098 ─► llama-server (lädt das verlangte Modell selbst)
                                    ├─► Weiche ─► ComfyUI (FLUX 3 Klein; Sprachmodell wird dafür entladen)
                                    └─► Weiche ─► audio.cpp (Stimme und Diktat)
```

- **Weiche** (`src/weiche.rs`, Port `weiche_port` in `einstellungen.json`, Standard 8098): OpenAI-kompatibel.
  `GET /v1/models` listet alle vorhandenen Modelle aus `modelle.json` mit Kontext und Fähigkeiten.
  `POST /v1/chat/completions` lädt das verlangte Modell, wenn ein anderes läuft (`auto_wechsel`), und streamt die
  Antwort durch; dasselbe geht im Format von Claude (`/v1/messages`) und im neueren von OpenAI (`/v1/responses`).
  `POST /v1/images/generations` erzeugt Bilder über ComfyUI; läuft ComfyUI nicht, startet die Weiche
  es unsichtbar (Log `logs\comfyui.log`). Ein Wechsel wartet, bis laufende Antworten fertig sind (höchstens 20 Minuten).
  Der Schalter „Bei Anfragen laden“ (Reiter Modelle unten links, Infobereich, `POST 8099/auto_laden?an=0`)
  schaltet Laden, Wechseln und Bilder ab, etwa wenn andere Programme die Grafikkarte brauchen. Vor einem Sprachmodell gibt ComfyUI seinen Grafikspeicher ab (`/free`).
  Rechnet dort noch ein Bild oder Video und reicht der Platz nicht für beides, wartet das Sprachmodell bis zu 10 Minuten (`src/platz.rs`).
  Bildmodelle stehen in `bilder.json`; „Bildmodelle suchen“ findet SDXL, FLUX 1, FLUX 2 Klein, FLUX 3 und Qwen-Image 2.1 im ComfyUI-Modellordner (am Inhalt der
  Datei erkannt, nur mit allen Zusatzdateien; LoRA und Vorspann je Eintrag möglich).
- **audio.cpp:** `POST /v1/audio/speech` und `/v1/audio/transcriptions` der Weiche laden das verlangte Modell und starten audio.cpp bei
  Bedarf. Seine eigene Oberfläche und alle übrigen Schnittstellen liegen auf Port 8097 (`audio_port`). Auch dort holt Llama Control
  vor jedem Auftrag Platz auf der Grafikkarte (Log `logs\audio.log`).
  Mit `"stream": true, "stream_format": "audio", "response_format": "pcm"` kommt der Ton Stück für Stück, noch während er entsteht;
  das können zum Beispiel Pocket TTS und Supertonic. Ein Programm, das zur Not selbst sprechen kann, schickt die Kopfzeile
  `X-Only-On-Free-GPU: 1` mit: Dann wird für es nichts entladen, und es wartet auf niemanden. Ist das Modell noch nicht geladen, kommt
  sofort 503, und es lädt im Hintergrund, falls es neben alles andere passt und kein fremdes Programm die Grafikkarte auslastet.
- **Fremde Webseiten bleiben draußen:** Ein Browser lässt jede Webseite Anfragen an den eigenen PC schicken. Weiche und
  Steuer-API lehnen sie ab, erlaubt sind nur Seiten von diesem PC. Ein llama-server nimmt im Browser nur seinen eigenen Chat an.
  Soll eine andere Chat-Oberfläche direkt mit ihm reden, gehört ihre Adresse in „Weitere Argumente“ (`--cors-origins http://…`).
- **Hilfsmodelle** (`src/hilfsmodelle.rs`): Embedding und Reranker aus dem Modellordner, am GGUF-Kopf erkannt. Sie laufen
  immer auf der CPU (Ports 1241 und 1242) neben dem Sprachmodell und starten mit der ersten Anfrage an `/v1/embeddings` oder
  `/v1/rerank` der Weiche. Nach der Zeit aus „Textmodell entladen nach“ ohne Anfrage geben sie ihren Speicher frei und laden
  bei der nächsten wieder.
- **Fähigkeiten:** Werkzeuge und Denken liest die Steuerung aus dem Chat-Template der GGUF, Bilder aus `mmproj`.
  Abweichungen in `modelle.json` mit `"werkzeuge": false` bzw. `"denken": false`.
- **LiteLLM** (Unterordner `litellm\` mit eigener venv, nicht im Repo): Llama Control schreibt `litellm\config.yaml`
  beim Start, bei „Neu einlesen“ und alle 6 Stunden und startet LiteLLM nur neu, wenn sich etwas geändert hat
  (Log `logs\litellm.log`). Mit „Erst mit der ersten Anfrage starten“ lauscht bis dahin Llama Control auf dem Port
  (`src/litellm/bedarf.rs`); das spart rund 450 MB, die erste Anfrage dauert etwa 15 Sekunden länger.
  Bedienung im Reiter **LiteLLM**, alles als Formular:
  - **Übersicht:** Status, Starten/Neu starten/Anhalten, Update (Versionen von PyPI, empfohlen ab 7 Tagen Alter,
    danach Prüfung auf fremde `.pth`-Dateien; startet die neue nicht, kommt die vorige zurück), Zugang für andere Programme.
  - **Modelle:** Tabellen für lokale Modelle, je Anbieter und Bildmodelle: an/aus, Name für Programme, Art
    (Chat/Embedding/Bild, sonst gemeldet oder am Namen erraten), Kontext (meldet der Anbieter, überschreibbar), Werkzeuge, Denken, Bilder.
  - **Anbieter:** Name, Adresse, Schlüssel-Variable, „Modelle automatisch holen“, Vorgaben.
  - **Schlüssel:** je Schlüssel eine Karte mit Quelle (Windows-Variable oder `.env`).
  - **Protokoll** und die erzeugte **config.yaml** (nur lesen).
- **Namen in LiteLLM/OpenCode:** `lokal/<anzeigename>`, `<anbieter>/<modell>`, `bild/<kennung>` – je Modell änderbar
  (`litellm_name` in `modelle.json`, `anbieter.json`, `bilder.json`). OpenCode zeigt sie als `litellm/…`.
- **Schlüssel:** `litellm\.env` (`LITELLM_MASTER_KEY`); eine gleichnamige Windows-Benutzervariable (z. B.
  `OPENAI_API_KEY`) hat Vorrang und wird bei jedem Start frisch aus der Registry gelesen.
- Reiter **ComfyUI**: Status (eigenes oder außerhalb gestartetes ComfyUI), Starten/Beenden, Grafikspeicher
  freigeben, Vorlagen, Protokoll, Bildmodelle als Formular mit Dateiauswahl aus den ComfyUI-Ordnern.
- Endet die Steuerung, enden LiteLLM, audio.cpp und ein von ihr gestartetes ComfyUI mit – auch wenn sie hart beendet wird
  (Windows-Job-Objekt). Ein laufendes Sprachmodell bleibt an.

## MCP-Schnittstelle (für KIs)

`LlamaControl.exe --mcp` spricht MCP über stdio (JSON-RPC 2.0, Protokoll 2025-06-18). Eintragen in Claude Code:

```
claude mcp add --scope user llama-control -- "C:\Pfad\zu\LlamaControl.exe" --mcp
```

Werkzeuge: `status`, `modelle`, `modell_analyse`, `speicherplan` (auch mit `aenderungen`, ohne zu speichern),
`profile`, `profil_lesen`, `profil_speichern`, `starten`, `wechseln`, `stoppen`, `neustarten` (jeweils mit
`warten`), `protokoll`, `messwerte`, `testanfrage` (Prompt schicken, Antwort und Token/s zurück).

Analysen, Pläne und Profile rechnet der MCP-Prozess selbst. Start/Stopp/Wechsel gehen an die laufende Steuerung
(API 8099). Läuft keine, startet er sie **unsichtbar** (`--versteckt`): kein Fenster, kein Fokuswechsel, nur das
Symbol im Infobereich. eframe zeigt Fenster nach dem ersten Bild immer an; deshalb entsteht es außerhalb des
Bildschirms ohne Aktivierung und wird per `ShowWindow` ausgeblendet.

Die Steuer-API kann dafür auch `profil` bei `/start` und `/wechsel`, dazu `/neustart` und `GET /protokoll`.

## Bauen

```
bauen.cmd          (release, kopiert die exe hierher)
bauen.cmd debug
```

Baut mit **6 Jobs und niedriger Priorität**. Mit 16 Jobs und voller Priorität ist der PC am 07.12. zweimal
hart abgestürzt (WHEA 18, Cache Hierarchy Error am Ryzen, APIC-ID 2 und 15); dabei wurden Dateien im
Cargo-Cache mit Null-Bytes überschrieben. Eine laufende `LlamaControl.exe` wird beim Bauen in `.alt` umbenannt und
läuft weiter; die neue Fassung gilt ab dem nächsten Start.
`cargo fmt`, `cargo clippy` und `cargo test` laufen ohne Meldungen durch.

### Prüfen ohne Fenster und ohne Grafikkarte

- `cargo test` bedient auch die ganze Oberfläche (`src\ui\klicktest.rs`): klickt und tippt ohne Fenster in einem eigenen
  Datenordner, sieht nach, was danach in den Dateien steht, und dass nichts über den Fensterrand ragt.
- `LlamaControl.exe --plan [modell-id]` gibt Analyse, Speicherplan und Befehl aus.

Nur im Debug-Build (`target\debug\LlamaControl.exe`):

- `--bilder <Ordner> [1240x820]` rendert alle Ansichten unsichtbar als Rohbilder, mit `schnellchat` statt der Größe den Schnellchat.
- `--einrichten llama|modelle|startmodell|litellm|comfy` führt die Schritte der Einrichtung aus; `llama-version <Build>`,
  `litellm-version <Version>` und `selbstupdate <Modell> <Profil>` prüfen Update und Rückweg. `huggingface [Suchtext]`
  sucht Modelle, `vergleich <Modell> [aufgaben]` misst seine Profile, `aufgaben <Port> [Durchgänge]` gibt einem laufenden Server nur die
  Aufträge. `vorlagen [Suchtext]` listet die Vorlagen von ComfyUI.
- `LLAMA_CONTROL_DATEN=<Ordner>` nimmt einen anderen Datenordner, etwa einen leeren für den ersten Start.
- `LLAMA_TEST_FASSUNG=b13304` installiert genau diese llama.cpp-Fassung statt der neuesten.
- `LLAMA_TEST_GITHUB=http://127.0.0.1:8765` fragt Releases bei einem nachgebauten GitHub an, `LLAMA_TEST_VERSION=0.1.0` gibt
  eine eigene Version vor und `LLAMA_TEST_VERSTECKT=1` startet nach einem Update ohne Fenster. `LLAMA_TEST_HUGGINGFACE` macht
  dasselbe für die Modellsuche.
- `LLAMA_ATTRAPPE=1` startet statt llama-server und audio.cpp einen Ersatz (`src\attrappe.rs`); so laufen Laden, Wechseln und Entladen
  mit echten Prozessen. `LLAMA_TEST_TON=5` lässt den Ersatz für audio.cpp fünf Sekunden rechnen,
  `LLAMA_TEST_ABSTURZ=<Paket>` nach dem Laden dieses Pakets abstürzen.
- `LLAMA_TEST_SPEICHER=22500,24576,21000,32700` gibt GPU und RAM vor (je frei und gesamt, MiB), damit Pläne vergleichbar sind. Ein
  fünfter Wert sagt, wie viel Windows noch zusagen kann. `LLAMA_TEST_LAST=5` gibt die Auslastung der Grafikkarte vor (Prozent).

## Dateien

Alles unter `src\`. Fenster, Infobereich, Kern, Weiche und Steuer-API laufen je in eigenen Threads und sprechen über `kern`
miteinander: `Geteilt` ist der Zustand zum Lesen, `Steuerung` nimmt Befehle an. Kurze Arbeiten übernimmt
`threads::im_hintergrund` mit wartenden Threads statt mit immer neuen: Für jeden neuen behält der OpenGL-Treiber von NVIDIA
rund 70 KB bis zum Programmende.

**Programm**

| Modul | Aufgabe |
|---|---|
| `main`, `befehlszeile` | Start, nur eine Instanz; Aufrufe ohne Fenster (`--plan`, `--mcp` …) |
| `kern` | llama-server starten, stoppen, wechseln, beobachten; nach einer Ruhezeit entladen |
| `weiche`, `anpassung` | OpenAI-kompatibler Eingang 8098, wechselt zwischen Sprachmodell und Bild; macht Anfragen für das Modell passend |
| `platz` | wer die Grafikkarte bekommt: Sprachmodell, ComfyUI oder audio.cpp |
| `api`, `mcp` | Steuer-API 8099; MCP-Server (stdio) |
| `huggingface`, `modelldownload` | Modelle suchen und vor dem Laden abschätzen; große Dateien laden und nach Abbrüchen fortsetzen |
| `startmodelle` | zwei kleine Modelle zum Loslegen |
| `vergleich`, `aufgaben\` | Profile eines Modells nacheinander messen; Aufträge mit Werkzeugen und die erfundene `welt` dafür |
| `schnellchat`, `gespraech` | Tastenkombination und Chatfenster; Gespräch mit dem Modell |
| `protokoll`, `waechter` | Meldungen im Fenster und in der Datei; Standby und eigener Speicher |
| `arbeitsordner` | MCP-Server für den Chat: Werkzeuge des Agent-Modus mit fester Ordnergrenze |
| `bildwerkzeug` | MCP-Server für den Chat, lässt ComfyUI Bilder malen |
| `websuche` | MCP-Server für den Chat, reicht die Suche an Exa weiter |
| `tray`, `fenster` | Symbol im Infobereich; Griff, mit dem andere Threads das Fenster zeigen oder wecken |
| `llamacpp` | llama.cpp installieren und aktualisieren |
| `selbstupdate` | neues Release von Llama Control laden, die exe tauschen, neu starten |
| `litellm\` | `mod` Dienst und Schlüssel, `anbieter` Cloud-Modelle und Namen, `konfiguration` config.yaml, `bedarf` erst bei Bedarf starten, `installation` Python, Version, Update |
| `comfy\` | `mod` Bildmodelle und Startoptionen, `dienst` Start und Ende, `familie` Bildmodelle erkennen, `rechnen` Bilder, `vorlagen` fertige Workflows, `installation` Version, Update |
| `audio\` | `dienst` Start und Ende, `modelle` was auf dem PC liegt, `bedarf` Grafikspeicher je Modell, `bedienung` Laden, Entladen und Anhören, `tor` Eingang für Browser und Programme, `umweg` Downloads, `installation` Version, Update |
| `nutzung` | Verbrauch je Tag und Modell |

**Vom Modell zum Startbefehl:** `gguf` liest den Kopf der Datei, `analyse` macht daraus Gewichte, Kontextbedarf, Engram und
Fähigkeiten, `plan` rechnet mit Profil und Messwerten den Speicherplan, `startbefehl` baut den Aufruf von llama-server.

**Einstellungen (`konfig\`):** `modelle` modelle.json, `profile` `profile\<id>\<Name>.json`, `einstellungen` einstellungen.json,
`ordner` wo die Programme liegen, `dateien` sicheres Lesen und Schreiben. Alle Daten liegen neben der exe, dazu
`messwerte.json`, `messwerte_ton.json`, `vergleiche.json`, `nutzung.json` und `logs\`.

**Oberfläche (`ui\`, egui):** `mod` Stand des Fensters, `rahmen` Kopf und Fuß, `liste` Modelle links, `modell` ein Modell,
`vergleich` seine Profile, `bibliothek` und `suche` neue Modelle, `einrichtung` erster Start, `einstellungen`, `anschluss`, `selbst`
und `llamacpp` der Reiter „Einstellungen“, `dienste\` LiteLLM, ComfyUI und audio.cpp (je Unterreiter eine Datei, `entwuerfe` hält
Ungespeichertes), `dialoge` Rückfragen. `schnellchat` ist ein eigenes Fenster in einem eigenen Prozess (`LlamaControl.exe --schnellchat`),
`formatiert` zeichnet darin die Antworten. Darunter `stil` (Farben, Schriften; die Kontraste prüft ein
Test), `elemente` (Bausteine), `hilfe` (Erklärungen) und `ordner` (Ordner auswählen).

**Helfer:** `prozess` Dienste unsichtbar starten, an die Steuerung binden und protokollieren; `pakete` GitHub-Releases laden,
prüfen, entpacken; `vorgang` Arbeit im Hintergrund mit Fortschritt; `netz` HTTP; `system` Windows; `speicher` RAM und GPU;
`grafikkarte` Temperatur und Leistung; `argumente`, `felder`, `kodierung`, `threads`, `zeit`.

## Veröffentlichen

`.github/workflows/build.yml` baut auf GitHub Actions (Windows, Rust stable):

- **Jeder Push auf `main`** wird automatisch eine neue Version `vX.Y.N` mit GitHub-Release. `X.Y` kommt aus
  `Cargo.toml`, `N` zählt von selbst hoch. Die Nummer wird auch in die exe geschrieben; selbst gebaut kommt sie aus den
  Git-Tags (`build.rs`), deshalb holt `bauen.cmd` sie vorher.
  Für einen größeren Sprung `version` in `Cargo.toml` hochsetzen (z. B. `0.2.0`), dann geht es bei `v0.2.0` weiter.
- **Pull Requests** und **von Hand** (Actions → build → Run workflow): nur Paket als Artefakt am Lauf (90 Tage).
- Ein von Hand gepushter Tag `vX.Y.Z` gibt ein Release mit genau dieser Nummer; sie muss zu `Cargo.toml` passen.

Vor dem Packen laufen `cargo test` und `LlamaControl.exe --plan` als Selbsttest. Die Tags entstehen auf GitHub; lokal holt
`git fetch --tags` sie ab. `modelle.json` liegt nicht im Paket, „Modelle hinzufügen“ legt sie an.

## Messungen auf einer RTX 3090 (08.12.2026, Qwen4 UD-IQ4_XS, Q8-Engram, 64K)

| Einstellung | GPU | RAM (llama-server) | Ausgabe |
|---|---|---|---|
| Experten-Cache, CPU-Anteil 0,90, mmap | 20,3 GB | 15,6 GB, RAM 96 % voll | 7 tok/s |
| alles auf GPU, `--load-mode mmap` | 22,1 GB | 20 GB, 0,1 GB frei | 95–104 tok/s |
| alles auf GPU, `--load-mode none`, `--cache-ram 2048` | 22,1 GB | **2 GB** | **110 tok/s** |

- `--lazy-mode` braucht kein mmap (llama.cpp `llama-model-loader.cpp`, Kommentar bei Zeile 1592). Mit mmap
  bleibt die 19-GB-Datei nach dem Hochladen im RAM eingeblendet. Deshalb lädt der GPU-Modus ohne mmap.
- Seit 29.12.2026 `--load-mode dio` statt `none` (gemessen mit b13792): Mit `none` läuft die Modelldatei durch den
  Zwischenspeicher von Windows und verdrängt dort die Engram-Zeilen. Dieselben Fragen nach einem Neustart: 117 statt
  87 tok/s. Der Start dauerte im Schnitt 23 statt 53 s, auf einer SSD mit stark schwankendem Tempo.
- MTP mit Tiefe 2 bringt rund 20 bis 30 % mehr Tempo und braucht 0,9 GB mehr GPU. Tiefe 1 ist langsamer als ganz ohne,
  Tiefe 3 schwankt stark.
- DFlash2 mit Tiefe 4 statt MTP mit Tiefe 2 (29.12.2026, b13792): im Schnitt über acht kurze Aufgaben 168 statt 150 tok/s, ganz ohne
  Vorhersage 119. Schneller sind JSON (+41 %), Texte korrigieren (+28 %) und Code in langen Dateien (+15 %). Erklären, Erzählen und
  Tabellen dauern gleich lang, deutscher Text zu einer langen Datei 5 % länger. Es braucht 0,3 GB weniger Grafikspeicher als MTP.
- llama.cpp hält sonst bis zu **8 GB Prompt-Cache im RAM** (`--cache-ram`, Standard 8192). Profilwert jetzt 2048.
- `--moe-cache-cpu-share 0.90` aus dem Reddit-Post gilt für einen kleinen Cache. Fasst der Cache fast alle
  Experten, setzt die Steuerung 0.
- Qwen4-Gewichte sind 19,1 GiB (GGUF), nicht 16,5 wie zuerst angenommen; deshalb genügen 0,5 GB Reserve.
- „privat 26 GB“ im Task-Manager bei llama-server ist die Speicherzusage für die GPU-Belegung, kein RAM.

## Lizenz

MITNC-1.0 (MIT für alle außer Anthropic, PBC), siehe [LICENSE](LICENSE).
