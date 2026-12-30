# Integrierte Dateivorschau

Stand: 2026-12-29.

F3, „Datei → Vorschau“ und das Dateikontextmenü öffnen für genau eine reguläre
Datei einen lesenden Dialog. Der Inspektor bietet eine laufende Vorschau
für die Auswahl. Escape oder „Schließen“ kehrt zum vorherigen Fokus zurück. Symlinks,
Spezialdateien und nicht eindeutig dekodierte Namen erhalten keine Inhaltsvorschau.

## Inspektor

Die Schaltfläche „Inspektor“ oder Cmd+Shift+P beziehungsweise Ctrl+Shift+P
öffnet die Reiter **Vorschau** und **Datei-Informationen** für die aktive Auswahl.
Bei Platzmangel wird der Inspektor standardmäßig unter den Listen angedockt. In
seinen Einstellungen lässt er sich links, rechts oder unten andocken. Der
Trenner ändert die Breite beziehungsweise Höhe per Ziehen oder Pfeiltasten.
Umschalt vergrößert den Tastaturschritt. Doppelklick oder Pos1 am Trenner stellt
die Standardgröße wieder her. Position und Größen werden gespeichert.

Im Reiter **Vorschau** folgt der Inhalt der Auswahl. Beim schnellen Blättern
mit ↑ und ↓ wartet Doppeldecker kurz, bis die Auswahl stehen bleibt. Lokale
Dateien laden dann automatisch. Über das Zahnrad lässt sich das abschalten.
Für Serverdateien bleibt „Vorschau vom Server laden“ erforderlich.
Unter der Vorschau stehen die Tag-Explosion-Aktion und die wichtigsten
Dateidaten. Bei einem nicht unterstützten Format erscheint der Grund unter
**Datei-Informationen**. Die nächste Datei öffnet wieder den gewählten Reiter.
Der F3-Dialog bietet in diesem Fall auch „Mit System-App öffnen“ an.

**Cmd+I** oder **Ctrl+I** öffnet die [Dateieigenschaften](file-properties.md)
direkt im Inspektor. Die Liste behält den Fokus. Aufgeklappte Bereiche bleiben
beim Dateiwechsel offen. Ungespeicherte Eingaben werden verworfen. Bei mehreren
Objekten summiert die Kurzinfo bekannte Dateigrößen und zählt unbekannte separat.
Ordnerinhalte lassen sich in der Detailansicht ausdrücklich berechnen.

| Taste | Bei geöffnetem Inspektor |
| --- | --- |
| ↑ / ↓ | In der Liste die vorherige oder nächste Datei auswählen |
| F4 | Zwischen Vorschau und Datei-Informationen wechseln |
| Bild ↑ / Bild ↓ | Die Datei-Informationen seitenweise durchblättern, auch aus der Liste |
| Tab | Aus der Liste zum aktiven Reiter, weiter durch die Bedienelemente und zurück zur Liste |
| Umschalt+Tab | Im Inspektor rückwärts, aus der Liste zur anderen Dateiliste |
| Return | Schaltfläche bedienen, Abschnitt öffnen oder schließen, Kontrollkästchen umschalten |
| ← / → auf einem Reiter | Den anderen Reiter wählen |
| Escape im Inspektor | Zuerst offene Einstellungen, sonst den Inspektor schließen |

Textfelder und Auswahllisten behalten ihre eigenen Bearbeitungstasten.

### Optionale Inhaltsinformationen von Tag Explosion

„Mit Tag Explosion analysieren“ nutzt die installierte CLI
`tagx inspect <datei> --json` auf macOS und Linux. Die Schaltfläche steht für jede
einzeln ausgewählte reguläre Datei auf beiden Reitern bereit. Beim Reiterwechsel
bleibt der Bericht erhalten. Eine neue Datei erfordert eine neue Analyse. Tag Explosion erkennt die unterstützten
Dateitypen anhand ihrer eigenen Regeln. Doppeldecker zeigt die gelieferten Felder,
Tabellen, Textauszüge und Namen eingebetteter Inhalte als Text an. Die Verweise
sind nicht anklickbar.

Auch große Dateien lassen sich analysieren. Die CLI erhält eine private,
kurzlebige Datei. Auf APFS und geeigneten Linux-Dateisystemen nutzt
Doppeldecker einen Klon, der die vorhandenen Datenblöcke mit dem Original
teilt. Ist das unmöglich oder liegt die Datei auf einem Server, gelten die
[Regeln für temporäre Kopien](#temporäre-kopien). Der Helfer erhält weder
den Originalpfad noch Serverzugangsdaten.

Je Analyse stehen acht Sekunden und bis zu 2 MiB JSON zur Verfügung. Weitere
Tabellenseiten werden innerhalb desselben Budgets aus derselben Datei gelesen.
Die Oberfläche zeigt zunächst 32 Zeilen je Abschnitt und blendet weitere auf
Wunsch ein. Unvollständige Tabellen sind gekennzeichnet. Die Analyse kann
abgebrochen werden. Ohne CLI oder bei nicht auswertbaren Dateien bleiben die
Datei-Informationen aus der Liste verfügbar.

Die optionalen Tests für `tagx` prüfen eine mehrseitige M3U-Liste und die
Titelübernahme aus einer WAV-Datei mit 64 MiB Audiodaten. Dazu
`DOPPELDECKER_TEST_TAGX` auf den absoluten Pfad der installierten CLI setzen
und `cargo test -p doppeldecker --bin doppeldecker preview_tagx -- --ignored`
ausführen.

## Wiedergabe und Springen

Lokale Videos starten im Vorschau-Reiter sofort. Blockiert das System den
automatischen Ton, startet das Video nach Möglichkeit stumm. Die Lautstärke
lässt sich im Player ändern. Audio, Servervideos und Medien im F3-Dialog
starten auf Anforderung.

Die Bedienelemente stehen unter dem Video. Ein Klick ins Bild pausiert
oder startet die Wiedergabe. Über die Zeitleiste lässt sich eine Stelle direkt
ansteuern. Wenn das System mehrere Tonspuren oder Untertitel meldet,
erscheint die passende Auswahl. Der Inspektor zeigt Position, Dauer, Format
und bei Videos die Auflösung.
Die Zeile mit dem Informationssymbol öffnet die Datei-Informationen. Solange
der Player sichtbar und die Liste aktiv ist, gelten die folgenden Tasten.
Auf Linux und Windows ersetzt Strg die Befehlstaste.

| Taste | Wiedergabe |
| --- | --- |
| K | Pause oder weiter |
| ← / → | 10 Sekunden zurück oder vor |
| ⌘↓ / ⌘↑ | Eine Minute zurück oder vor |

Gedrückt halten wiederholt die Sprünge. Auch beim Springen bleibt eine
Pause erhalten. Die Dateigröße
entscheidet bei der Wiedergabe nicht über die Verfügbarkeit. Doppeldecker
liest zunächst kurze Ausschnitte für die Formaterkennung und liefert danach
die vom Systemplayer angeforderten Bereiche. Der Player kann dabei vorauslesen.
Beim Schließen, beim Wechsel der Auswahl und beim Verlassen der Vorschau im
Inspektor wird die Quelle freigegeben.

- Audio umfasst MP3, WAV einschließlich RF64, FLAC, M4A/M4B und Ogg mit
  Vorbis, Opus oder FLAC. Video umfasst MP4, M4V, MOV, WebM und Ogg mit Theora.
  Die tatsächlich verfügbaren Codecs hängen vom System ab. Nicht prüfbare
  Container und externe Datenverweise in MP4 oder MOV werden abgewiesen.
- Lokal liest Doppeldecker über eine geöffnete Datei. Auch große Medien
  benötigen keine zusätzliche vollständige Arbeitskopie.
- SFTP nutzt Positionszugriffe, SMB ein gehaltenes Datei-Handle. Dieses kann
  Änderungen oder Löschen durch andere SMB-Clients bis zum Schließen der
  Vorschau verhindern. WebDAV benötigt eine starke ETag und passende
  HTTP-Teilantworten. Bei FTP und FTPS prüft Doppeldecker den Wiedereinstieg
  mit `REST` und einer kurzen Probe am Dateiende.
- Für Serverdateien bis 8 MiB wird direkt nach Anforderung eine temporäre
  Momentaufnahme erstellt. Größere Medien kommen nach Möglichkeit direkt
  vom Server. Fehlt der erforderliche Bereichszugriff, lässt sich eine
  temporäre Kopie anfordern. Bei einer geänderten Datei oder einer
  unterbrochenen Verbindung die Vorschau neu laden.

## Temporäre Kopien

Eine vollständige Kopie kann für Tag Explosion, für Serverbilder oder PDFs
sowie für die Wiedergabe ohne geeigneten Bereichszugriff erforderlich sein.
Über 8 MiB zeigt die Vorschau vorher die genaue Größe an. Erst **Temporäre
Kopie erstellen** startet den vollständigen Abruf. Die Entscheidung gilt
einmalig für die angezeigte Größe. Doppeldecker prüft den Platzbedarf und
schreibt in Blöcken auf den lokalen Datenträger. Ein Abbruch, ein Fehler
oder das Ende der Nutzung gibt die Arbeitsdatei wieder frei. Die
[Stapelumbenennung](batch-rename.md#namen-aus-metadaten) bearbeitet lokale
Dateien einzeln im Rahmen der ausdrücklich gewählten Metadatenregel.

## Unterstützte Inhalte und Grenzen

- UTF-8-Text mit optionaler UTF-8-BOM bis 1 MiB. HTML und SVG erscheinen als
  Quelltext. Für gültige JSON-Objekte und -Arrays lässt sich die Anzeige
  formatieren. Zeichenfolgen und Zahlen behalten ihren originalen Wortlaut.
- PNG, JPEG, statisches WebP und GIF bis 8 MiB und 24 Millionen Pixel pro
  Leinwand können direkt erscheinen. Animierte GIFs sind dabei auf 256
  Bilder und 96 Millionen Pixel insgesamt begrenzt.
- Für größere Bilder, TIFF, HEIC, HEIF und AVIF erzeugt ein separater
  Prozess ein Standbild mit höchstens 1400 Pixeln Kantenlänge. Die
  Obergrenze für das Quellbild liegt bei 64 Millionen Pixeln. Je nach
  Plattform kommen ImageIO, GdkPixbuf oder Windows Imaging Component zum
  Einsatz. Unter Windows benötigt der Decoder eine private Eingabedatei.
- PDF-Seiten erscheinen auf macOS und Linux als Rasterbilder mit höchstens
  1280 Pixeln Kantenlänge. Doppeldecker zeigt bis zu sechs Seiten, soweit
  sie in das Ausgabebudget passen, und nach Möglichkeit die Gesamtseitenzahl.
  macOS verwendet Core Graphics, Linux die Programme `pdftoppm` und `pdfinfo`.
  Der isolierte Linux-Decoder benötigt Landlock. Unter Windows bleibt für
  PDFs die System-App verfügbar.
- Für den Bild- und PDF-Prozess gelten zwölf Sekunden Laufzeit, höchstens
  3 MiB je PNG und 6 MiB insgesamt. Ressourcenlimits, fehlende Codecs oder
  passwortgeschützte Dokumente können die Darstellung verhindern. „Mit
  System-App öffnen“ bleibt verfügbar.

## Bindung und Darstellung

Das Backend validiert Pane-Endpunkt und Auswahl. Lokal bleiben Root,
Elternordner und Datei gebunden. Vor und nach einem Lesezugriff prüft
Doppeldecker die Dateiversion. Für SFTP bleibt ein gleichzeitiger
serverseitiger Elternpfadtausch ein Restrisiko. Profiländerungen entziehen
den betroffenen Medien den Zugriff. Bei vollständigen Serverkopien werden
die Länge und die BLAKE3-Prüfsumme der geschriebenen Datei kontrolliert.
Das Öffnen mit der System-App ist eine eigene Aktion.

Die Medienerkennung liest bis zu 32 Ausschnitte mit je maximal 4 KiB.
Für die Wiedergabe erhält das Fenster eine zufällige, widerrufbare URL
ohne Dateipfad oder Zugangsdaten. Der Dienst lauscht ausschließlich auf
`127.0.0.1` und bedient nur `GET` und `HEAD`. Die App ergänzt in
`media-src` genau den reservierten lokalen Port. Der Dienst sendet
zusammenhängende Bereiche mit einem 64-KiB-Puffer pro Verbindung.
Der Player, die einzelnen Serverprotokolle und die Decoder besitzen
zusätzliche Puffer. Kleine eingebettete Medien etwa aus Archiven können
weiterhin eine flüchtige Blob-URL verwenden.

Text und CLI-Berichte erscheinen als Text. Bilder und PDF-Seiten enthalten
keine aktiven Dokumente. Die Vorbereitung belegt nur das betreffende
Fenster. Während der Wiedergabe bleibt die Warteschlange verfügbar.

## Symbolvorschau in der Liste

Sichtbare lokale Bilddateien erhalten eine Miniatur mit höchstens 40 Pixeln
Kantenlänge. Die Originaldaten bleiben im Hintergrundprozess. Im Fenster liegen
bis zu 256 Ergebnisse im Arbeitsspeicher. Es entsteht keine Kopie auf der Platte.
Die Darstellungsoptionen (Cmd+J oder Ctrl+J) schalten die Funktion ordnerweise ein
oder aus.

Doppeldecker verwendet ImageIO auf dem Mac und die verfügbaren GdkPixbuf-Module
unter Linux für PNG, JPEG, GIF, TIFF, WebP, HEIC/HEIF und AVIF. Die Grenzen
liegen bei 32 MiB und 64 Millionen Pixeln. Fehlt der Decoder oder scheitert
das Lesen, bleibt das Dateitypsymbol. Servereinträge, Symlinks und unter macOS
als nicht lokal verfügbar markierte Cloud-Dateien erhalten keine Miniatur.
