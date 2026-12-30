# Änderungsprotokoll

Alle wesentlichen Änderungen an Doppeldecker werden hier dokumentiert. Das Format
folgt Keep a Changelog; Versionen verwenden Semantic Versioning.

## [Unreleased]

## [1.2.0] - 2026-12-30

- Unter Windows entfernt Doppeldecker temporäre Kopien von Serverdateien beim Schließen der Vorschau wieder zuverlässig.
- Unter Linux und Windows teilen sich Fensterknöpfe und Werkzeuge eine Zeile. **☰** oder **F10** öffnet das Hauptmenü. macOS behält die Systemmenüleiste.
- Lokale Vorschauen folgen der Auswahl, Videos spielen sofort. F4 wechselt den Inspektorreiter. ⌘I oder Strg+I öffnet die Dateieigenschaften direkt im Inspektor. Geöffnete Abschnitte bleiben beim Blättern erhalten. Beide Reiter bieten Tag Explosion an.
- Dateilisten starten mit 27 Pixeln Zeilenhöhe. 31 und 35 Pixel stehen zur Wahl. Die Listen bündeln Scroll- und Größenänderungen und geben große inaktive Tab-Bestände frei.
- Richtungspfeile, freie Zielkapazität, Ordnerpaare, gekoppelte Navigation und der direkte Listenvergleich unterstützen die Arbeit zwischen zwei Orten. Hilfe und Befehlssuche zeigen passende Tasten. Vier Flugzeugsymbole ergänzen die Titelleiste.
- Synchronisieren zeigt feste Seiten, Pfade, Quelle, Ziel und die Wirkung bis zur Bestätigung. Bei geeigneten lokalen Updates auf APFS, Btrfs und XFS schreibt Doppeldecker nur geänderte Blöcke in einen geprüften Klon.
- Der größenverstellbare Inspektor zeigt Bilder, PDF-Seiten, Text, Audio und Video sowie Datei-Informationen. Optional liefert Tag Explosion weitere Metadaten und Werte für lokale Stapelnamen.
- F3 und Inspektor spielen große Audio- und Videodateien mit Sprungfunktion lokal sowie über geeignete Server ab. Für notwendige vollständige Kopien über 8 MiB zeigt die Vorschau vorab die Größe. Auch Tag Explosion und Metadatenregeln für Stapelnamen nutzen große Dateien. Bilder und PDF-Seiten werden in einem separaten Prozess verkleinert.
- Suchfilter für Typ, Größe, Zeitraum, Muster und Textinhalt lassen sich kombinieren. Die letzte Trefferliste bleibt je Seite erreichbar und kann Auswahlen in die Kopierwarteschlange geben.
- Lokal gibt es Prüfsummenvergleich, Duplikatsuche, Größenanalyse und einen Fensterverlauf für einzelne Umbenennungen und Verschiebungen. Die Speicherverwaltung zeigt Arbeitskopien, Sicherungen und Caches.
- [Schnellstart](docs/schnellstart.md) und [Quick start](docs/quick-start.md) erklären die häufigsten Abläufe.
- Die Oberfläche verwendet unter Linux und Windows Geist. Pfade, Rechte und technische Details verwenden Geist Mono.
- AppImage-Updates behalten die zuletzt laufende Fassung als Rückweg. Beim nächsten erfolgreichen Wechsel werden nachweislich eigene ältere Sicherungen abgebaut.
- Verschieben unter Windows prüft benannte Datenströme vor der Quellentfernung. Typwechsel im beidseitigen Sync lassen sich nach den einzelnen Umbenennungen wieder aufnehmen.
- Mirror schützt ausgeschlossene und nicht unterstützte Einträge auch in verschachtelten Zielordnern. ZIP-Archive und virtuelle Remote-Pfade verwenden einheitliche Trenner. SFTP erhält Backslashes in Datei- und Ordnernamen.
- Der Windows-Papierkorb teilt große Aufträge auf. Ungeklärte Vorgänge lassen sich nach Prüfung archivieren und blockieren unabhängige Kopien nicht mehr.
- Windows verarbeitet UNC-Pfade in der Zwischenablage direkt und weist nicht eindeutig darstellbare Namen ab. Unterbrochene Kopien und gespeicherte Zugriffslisten lassen sich wieder öffnen. Scheitert das Löschen, stellt Doppeldecker den Schreibschutz wieder her oder meldet den Fehler.
- Beim Öffnen von Remote-Dateien bleibt der Manifestname auch in anderer Schreibweise reserviert. Unvollständige eigene Manifeste werden bei Fehlern aufgeräumt.
- Die Musterhilfe ist auch auf Englisch verfügbar. Datumsanzeigen verwenden durchgängig den gregorianischen Kalender. Linux berücksichtigt getrennte Regionen für Zeit und Zahlen.
- SFTP verwendet auch auf Windows dieselben POSIX-Pfade für Ordneranlage,
  Größenmessung, Download und Sync. Benannte Backslashes bleiben von
  Verzeichnistrennern unterscheidbar.
- Windows bindet die Teilschritte eines Typwechsels an denselben Elternordner
  und nennt bei unklarer Wirkung die drei betroffenen Namen. Beim Zusammenführen
  vorhandener Ordner meldet Doppeldecker ausgelassene NTFS-Datenströme.
- Windows archiviert Papierkorb-Journale über das geprüfte Handle. Die
  Wiederherstellung verlangt zusätzlich zur Objektidentität den belegten
  Originalpfad im Papierkorb.
- AppImage-Bereinigung erhält vorhandene Benutzer-Sicherungen. Ein unlesbarer
  Unterordner bricht den Linux-Paketnachweis ab. Ältere Remote-Snapshots mit
  einem eigenständigen Dateinamen in abweichender Großschreibung bleiben nutzbar.
- Dateisuche und Duplikatübergabe prüfen Treffer vor Folgeaktionen. Laufende Eigenschaftenänderungen bleiben beim Wechsel oder Schließen des Inspektors abbrechbar.
- Bidirektionale Vorschauen zeigen tatsächliche Löschwirkungen je Zielseite. Unbestätigte Vorschauen registrieren kein neues Paar. Delta-Updates prüfen die Quelle nach dem Rücklesen und beachten den Abbruch bis zum Commit.
- Die Dateivorschau erkennt weitere HEIF-Kennungen. WebDAV hält die beobachtete Dateiversion fest und bietet bei fehlender Bereichslesung einen bestätigten Download an. Die Speicherverwaltung erfasst vollständige Serverkopien aus der Vorschau.

## [1.1.1] - 2026-12-26

- Neue Profile starten mit der Farbwelt Petrol und folgen der Systemhelligkeit. Bestehende Profile behalten ihre Farbwelt und Darstellung.
- Zusätzlich eingeblendete Werkzeuge verwenden auch beim englischen Start die gewählte Sprache für Beschriftung, Tooltip und Bedienungshilfen.

## [1.1.0] - 2026-12-26

- Oberfläche, Menüs, Dialoge, Fehlermeldungen und CLI stehen auf Deutsch und Englisch zur Verfügung. Beim ersten Start folgt die Sprache dem System. Ein Wechsel in den Einstellungen gilt nach dem Neustart. Zahlen und Datumsangaben verwenden das regionale Systemformat.
- Windows 11 erhält benutzerlokale Installer für ARM64 und x64. Die App prüft auf Wunsch automatisch auf neue Versionen bei GitHub und installiert das signierte Update nach Bestätigung.
- Lizenz- und Drittkomponenten-Verzeichnis (`THIRD-PARTY-NOTICES.md`) für die gelinkten Rust- und vendorten Laufzeitabhängigkeiten samt Plattform-Laufzeithinweisen ergänzt, in beiden READMEs verlinkt und zusammen mit `LICENSE` in den macOS-, Linux- und Windows-Paketen mitgeliefert.
- Unter Windows deaktiviert jedes WebView2-Fenster die eingebauten Browser-Tastaturkürzel (`SetAreBrowserAcceleratorKeysEnabled(false)`), sodass `Strg+Umschalt+P` (Inspektor), `F5`, `F3`, `Strg+F`, `Strg+J` und `Alt+Pfeile` zuverlässig an Doppeldecker statt an Edge-Dialoge gehen.
- Vollständige Windows-11-Portierung (ARM64 und x64) auf demselben Rust-Kern, derselben Tauri-v2-App, derselben CLI (`doppeldecker-cli.exe`) und derselben Oberfläche: handle-relative NTFS-Operationen (`NtCreateFile`, 128-Bit-`FILE_ID_INFO`, atomares POSIX-No-Replace, Junction-/Reparse-Schutz, DACLs, ADS, Sparse, Hardlinks), nativer Papierkorb (`IFileOperation`) mit strikter Sandbox-Isolierung, journalgestütztes Stapelumbenennen, Windows-Anmeldeinformationsverwaltung und Win32-Passwortdialog, OpenSSH-Named-Pipe/Pageant, Explorer-/Zwischenablage- (`CF_HDROP`) / Laufwerks- / Icon- / WIC-Miniatur- / HiDPI-Drag-&-Drop- / Dunkelmodus-Integration, Sandbox-Launcher (`tools/run-test-sandbox.ps1`), NSIS-Installer sowie Windows-CI- und Releasewerkzeuge.
- „Übertragungen“ trennt laufende und wartende Aufträge von Fehlern und Rückfragen. Gewöhnliche Fehlermeldungen lassen sich einzeln oder gemeinsam schließen. Die nächste Sitzung beginnt ohne alte Erfolgsmeldungen und einfache Fehler ohne Fortschritt. Offene Wiederherstellungen bleiben erhalten.

- Die Liste zeigt lokale Programmsymbole und auf Wunsch Bildminiaturen. „Symbolvorschau einblenden“ lässt sich pro Ordner über ⌘J oder Strg+J ändern. Unter macOS stehen die Fensterknöpfe mittig im Fensterkopf und übersetzte Ordnernamen entsprechen dem Finder.
- Der bidirektionale Abgleich spart Sicherungsordner aus und schützt ihre übergeordneten Ordner vor Löschung und Typwechsel. Bei umfangreichen endgültigen Ersetzungen auf schwachen lokalen Zielen weist schon die Vorschau auf die fehlende Sicherung hin.
- Linux erkennt mehrdeutige Dateiendungen ohne falsches Leersymbol. Beim Umsortieren der Werkzeugleiste kann ein zweiter Zeiger das Ziehen nicht mehr unterbrechen.

- Mirror erhält frühere Sicherungen auch auf Servern und warnt bei leerer Quelle oder umfangreichen Ersetzungen und Entfernungen. Eine überlappende Quelle verhindert die Sicherungsprobe.
- Wechsel von Ziel oder Richtung halten die Sync-Optionen konsistent. Die Sicherungsanzeige aktualisiert sich auch nach Schließen des Dialogs. Globale Tastenkürzel funktionieren im Inspektor, Escape bricht das Umsortieren von Verbindungen ab.

- macOS und Linux nutzen eine gemeinsame Werkzeugleiste und zwei durchgehende Dateilisten. Der Pfad führt direkt zu übergeordneten Ordnern. Tableisten erscheinen ab dem zweiten Tab, der Schnellfilter mit ⌘F oder Strg+F.
- Unter „Einstellungen“ stehen die Farbwelten Graphit, Atlantik, Kupfer und Petrol mit automatischer, heller oder dunkler Darstellung zur Wahl.
- Der Fensterkopf zeigt die Version. Die Werkzeugleiste lässt sich per Rechtsklick oder in den Einstellungen anpassen. macOS und Linux verwenden die Dateitypsymbole des Systems auch für entfernte Einträge.
- Der Inspektor zeigt die Eigenschaften der Auswahl und lädt Text- oder Bildvorschauen auf Wunsch. In schmalen Fenstern erscheint er unter den Listen. ⌘⇧P oder Strg+Umschalt+P blendet ihn ein und aus.

## [1.0.5] - 2026-12-17

- Beim Aktualisieren oder Spiegeln auf ein lokales Ziel lässt sich die Sicherung früherer Versionen für einen Durchlauf ausschalten. Die Vorschau zeigt, was dauerhaft ersetzt oder entfernt wird. Bereits vorhandene Sicherungen bleiben erhalten.
- Unter „Gehe zu → Frühere Versionen wiederherstellen“ lassen sich Sicherungen einsehen, wiederherstellen und löschen. Nach dem Sichern führt das Ergebnis direkt zum passenden Lauf. Die Seitenleiste meldet nur noch größere Sicherungen oder offenen Prüfbedarf.
- Der SFTP-Hinweis lässt sich für technische Einzelheiten aufklappen.

## [1.0.4] - 2026-12-17

- SFTP unterstützt ältere Server mit HMAC-SHA1 und begrenzter Gruppenauswahl. Der CLI-Import akzeptiert einen unabhängig geprüften SSH-Fingerabdruck.
- Gespeicherte Verbindungen lassen sich anheften und mit Maus oder Tastatur sortieren. Lange Listen zeigen offene Sitzungen und häufig genutzte Ziele direkt.
- Linux prüft täglich einen eigenen signierten Updatekanal. AppImage und DEB werden vor der bestätigten Installation anhand ihrer Signatur, Größe und SHA-256-Prüfsumme verifiziert.
- Eine fehlgeschlagene automatische Updateprüfung wird beim nächsten Termin wiederholt. Die DEB-Installation blockiert den Hintergrunddienst der App nicht.
- Die Namenssuche kann nach einem vorübergehenden Fehler beim Anmelden ihrer Ereignisse erneut gestartet werden.
- Rückuploads verwenden eine geprüfte Kopie aus der Fensterqueue. Nach einem Abbruch oder Fehler startet ein neuer Rückupload aus der Remote-Bearbeitung; unterbrochene oder fehlgeschlagene Rückuploads blockieren die Queue nicht mehr dauerhaft und lassen sich unter Erhalt der gesicherten Kopie bzw. nach manueller Prüfung offener Reste schließen.

## [1.0.3] - 2026-12-01

- Längere Kopien zeigen das aktuelle Tempo. Die aufklappbaren Transferdetails
  zeigen Dateizahl, Datenmenge, Durchschnittstempo, Laufzeit, Dauer pro Datei
  und geschätzte Restzeit ab Beginn der Übertragung. Der Balken erreicht 100 %
  beim bestätigten Abschluss.
- FTP-/FTPS-Uploads prüfen im Standard Serverantwort, Dateigröße und Zielnamen.
  Die vollständige Inhaltsprüfung ist in den Einstellungen zuschaltbar.
- Einweg-Sync mit dem Profil Portable verwendet standardmäßig Größe und
  Änderungszeit, auch beim Aktualisieren und Spiegeln. BLAKE3 ist auswählbar.
- Eine ruhende Verbindung, wartende Queue oder ungestartete Vorschau hält das
  Schließen und Beenden nicht mehr auf. Ungestartete bidirektionale Vorschauen
  geben dabei ihr Laufjournal frei. Bei einem Bereinigungsfehler bleibt das
  Fenster mit einer Meldung offen.
- Abgebrochene Downloadvorbereitungen räumen leere Zwischenordner auf.
  Erhaltene Dateien bleiben über ihren Wiederherstellungspfad auffindbar.
- Beim Entpacken eines entfernten Archivs bleibt die zuerst ausgewählte
  Zieldateiansicht gebunden. Ein unabhängiger Download lässt sich auch dann
  abbrechen, wenn eine andere Queue-Abfrage fehlschlägt.
- Das Spiegeln löscht bei nicht lesbaren Dateinamen keine betroffenen
  Zielordner. Die CLI-Einrichtung hält das zugehörige Fenster bis zur
  Statusmeldung offen.

## [1.0.2] - 2026-11-21

- Andere Fenster bleiben bedienbar, während Doppeldecker einen langsamen lokalen Ordner einliest.
- Lokale Sync-Vorschauen und Simulationen sowie Abfragen der Sync-Quarantäne laufen im Hintergrund.
- Doppeldecker lädt Favoriten und startet Ordnergrößen im Hintergrund. Auch während der macOS-CLI-Einrichtung bleiben die Fenster bedienbar.
- Fortsetzbare FTPS-Downloads warten auch bei leeren Dateien und wiederaufgenommenen Vollständen auf den bestätigten Transferabschluss. Nach einem Verbindungsfehler zeigt die Queue den gesicherten Abschnitt. Bereits installierte Downloads werden nach einem Neustart auch ohne Serverzugriff abgeschlossen.
- Fortsetzbare SFTP-Downloads lassen sich während des Lesens pausieren. Die Downloadvorbereitung lässt sich abbrechen. Die Mehrfachauswahl prüft kollidierende Namen nach den Regeln des Zielvolumes. FTPS und SFTP sind auch im Datei-Kontextmenü erreichbar.
- Beim Spiegeln werden Zielordner mit nicht eindeutig lesbaren Dateinamen bereits in der Vorschau erkannt. Die Auslassung sperrt die vorgesehenen Entfernungen.
- Entfernte Archive lassen sich aus dem Kontextmenü über eine gebundene Momentaufnahme entpacken. Die Queue nennt TAR und TAR.GZ bei der erneuten Bestätigung und kennzeichnet entpackte Zwischenstände.

## [1.0.1] - 2026-11-18

- Fortsetzbare Kopien speichern bestätigte Byteabschnitte in einem kleinen Wiederanlaufbeleg je Fenster. Die Journalhistorie wird für Zwischenstände nicht neu geschrieben.

- **Dateiinhalt fortsetzbar kopieren** pausiert lokale Dateiauswahlen und kompatible WebDAV-, FTPS- und SFTP-Downloads. Die Queue sichert den Abschnitt der aktuellen Datei und setzt nach einem Neustart dort fort. WebDAV fordert bedingte Bytebereiche an. FTPS und SFTP holen die fehlenden Bytes und prüfen die fertige Datei anhand der Server-SHA-256.

- **Archiv entpacken** übernimmt ZIP, TAR, TAR.GZ und TGZ aus der Archivansicht. TAR unterstützt lange Namen über PAX und GNU sowie die PAX-Größenangabe. Vorschau und Queue weisen ausgelassene Spezialtypen und Teilkataloge aus.

- **Archivinhalt anzeigen** öffnet auch TAR, TAR.GZ und TGZ. Ordner lassen sich durchgehen und reguläre Dateien passiv ansehen. Die Ansicht weist unsichere Namen, Links und Teilkataloge aus.

- **Wiederherstellung** bündelt prüfbare Befunde der Fensterqueue, der Quarantäne am gewählten Ziel und verbliebener Papierkorb-Journale. Von der Übersicht gelangt man zum passenden Auftrag.

- Der Sync-Assistent nimmt Ausschlussmuster für Einweg-Syncs an. Vorschau und Bestätigung zeigen Treffer nach Quelle und Ziel. Ausgeschlossene Zieleinträge bleiben auch beim Spiegeln erhalten.
- Benannte Einweg-Sync-Aufträge speichern beide Ordner, Richtung, Modus und Filter. Beim erneuten Öffnen prüft die App die aktuellen Ordner und erstellt eine frische Vorschau.
- Gespeicherte Serverprofile lassen sich über **Gehe zu → Gespeicherte Verbindungen** oder `⌘K` beziehungsweise `Strg+K` fokussieren. `Enter` öffnet das Profil und setzt den Fokus nach erfolgreichem Laden in die Dateiliste.
- Upload-Recovery gleicht Content-, Workspace- und Cleanup-Pfade ab. Manuell geschlossene Aufträge bleiben nach einem Neustart geschlossen; erhaltene Zwischenstände abgeschlossener Uploads sind direkt erreichbar.
- Das Entfernen wartender Archivaufträge reserviert zuerst einen dauerhaften Entfernungsintent und bereinigt außerhalb des Journal-Mutex. Queue-Abfragen und Fenster-Schließhinweise bleiben währenddessen bedienbar.
- Die Queue öffnet Archiv-Zwischenstände in einem eigenen Tab. Nach erfolgreicher Bereinigung kehrt die Dateiliste zum vorherigen Tab zurück.
- Die Queue hält ungeklärte Zielwirkungen fortsetzbarer Kopien zur Prüfung offen. Einweg-Syncs lassen Teilkopien aus und erhalten sie beim Spiegeln.
- Das macOS-Updaterarchiv enthält das notarielle Ticket im App-Bundle und lässt die beim Tauri-Entpacken störenden AppleDouble-Einträge weg.
- FTP und FTPS verbinden sich auch mit Servern, die UTF-8 über `FEAT` melden und den zusätzlichen Befehl `OPTS UTF8 ON` ablehnen, etwa pyftpdlib 1.5.9.

## [0.1.127] - 2026-11-10

- Unterbrochene Bereinigungen erzeugter Uploadquellen behalten einen dauerhaft an
  Fensterqueue und Quelle gebundenen Claim. Queue-Neustart zeigt den tatsächlichen
  Prüfrest auch bei bereits teilweise gelöschtem Inhalt; kein falscher Cleanup-Erfolg
  und kein erneuter Upload. Wartende Aufträge verschwinden erst nach erfolgreicher
  Bereinigung aus dem Journal. Recoveryreste abgeschlossener Nebenfenster öffnen
  ebenfalls wieder ein Recoveryfenster.

- Das Entfernen wartender Queueaufträge hält Schließen und Beenden bis zum Ende
  des Cleanupworkers samt Ergebnis-/Recoverymeldung auf. Die fenstereigene
  Registrierung wird auch bei Fehlern freigegeben und sperrt keine anderen
  gewöhnlichen Dateiaktionen.

## [0.1.126] - 2026-11-08

- Linux-LAN-Suche empfängt mDNS-Antworten auf Port 5353 neben Avahi; zufällige Antwortports konnten trotz sichtbarer Server leer bleiben.

- Fenstergröße und Maximierung auch ohne Sitzungswiederherstellung merken; fehlende Fensterpositionen unter Wayland verhindern das Speichern nicht mehr.

- Das Entfernen wartender Archivuploads läuft im Hintergrund. Die automatische Bereinigung erhält Dateien, die währenddessen neu hinzugefügt oder ausgetauscht werden.

## Frühere Vorschauversionen

[Änderungsprotokoll bis 0.1.125](docs/history/changelog-preview.md).
