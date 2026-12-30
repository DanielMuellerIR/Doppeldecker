# Doppeldecker im Alltag

[English](quick-start.md) · [Download](../README.de.md#download) · [Alle Themen](INDEX.md)

Die Anleitung zeigt Doppeldecker 1.2.0 mit Beispieldaten.

Unter Linux und Windows öffnest du das Hauptmenü mit **☰** oder **F10**. Die Pfeiltasten führen durch die Menüs, **Esc** schließt sie. **Umschalt+F10** öffnet weiterhin das Kontextmenü der Auswahl. Unter macOS verwendest du die Menüleiste am oberen Bildschirmrand.

## Zwei Ordner öffnen und kopieren

Links den Ausgangsordner öffnen, rechts das Ziel. Der farbige Balken unter dem Pfad kennzeichnet die aktive Seite. Bei geschlossenem Inspektor wechselt **Tab** die Seite, bei offenem Inspektor **Umschalt+Tab**. **F5** kopiert die Auswahl, **F6** verschiebt sie. Der Pfeil am Knopf zeigt vor dem Klick, wo die Dateien ankommen. Unten stehen die Größe der Auswahl und, soweit bekannt, der freie Platz gegenüber.

![Aktive linke Liste, Ziel rechts und Inspektor mit Textvorschau](../screenshots/overview-light.png)

- **Mehr Platz** für die Listen entsteht, wenn du die Seitenleiste ausblendest. Über die Pfeile neben „Geräte“, „Freigaben“ und „Favoriten“ klappst du einzelne Gruppen ein. Die Listenoptionen unter dem Schiebereglersymbol bieten Zeilenhöhen von 27, 31 und 35 Pixeln. Neue Ansichten starten mit 27 Pixeln. Spalten, Schriftgröße, relative Zeitangaben und Miniaturen sind getrennt wählbar.
- **Ordnerpaare** speichern die beiden geöffneten Orte über das Plus in der Seitenleiste. Bei Servern bleibt das gespeicherte Verbindungsprofil erforderlich. Ein Klick öffnet beide Orte. Es startet keine Übertragung.
- **Navigation koppeln** öffnet gleichnamige Unterordner gemeinsam. Fehlt auf einer Seite der passende Ordner, endet die Kopplung. **Ordner vergleichen** markiert die Unterschiede der geladenen Listen. Gleiche Größe und Änderungszeit beweisen keine gleichen Inhalte. Bei zwei lokalen Dateien prüft **Prüfsummen vergleichen** den Inhalt. Mit „Übereinstimmungen ausblenden“ bleiben ungeprüfte Ordner sichtbar.

## Suchen und ansehen

**⌘F** auf dem Mac oder **Strg+F** filtert die geöffnete Liste. Für Unterordner zusätzlich die Umschalttaste drücken oder die Lupe wählen. Zum Beispiel nach `*.txt` mit aktivierten Platzhaltern suchen und unter „Weitere Filter“ einen Zeitraum und einen Text angeben. Die Inhaltssuche prüft UTF-8-Textdateien bis 2 MiB. Zurück in den Listen bleibt die letzte Suche der jeweiligen Seite über **Suchergebnisse** erreichbar. Markierte Treffer lassen sich mit F5 gemeinsam kopieren. [Suchregeln und Grenzen](name-search.md)

**F3** zeigt eine einzelne Datei. Der **Inspektor** kann offen bleiben. Sein Zahnrad bietet links, rechts, unten oder automatische Platzierung. Den Rand zum Vergrößern ziehen oder mit den Pfeiltasten verschieben. Lokale Vorschauen laden automatisch. Das lässt sich am Zahnrad abschalten. Serverinhalte lädt die App nur auf Anforderung.

**F4** wechselt zwischen **Vorschau** und **Datei-Informationen**. Mit **↑/↓** durch die Dateien blättern und mit **Bild ↑/↓** die Informationen lesen. Geöffnete Abschnitte bleiben offen. **Tab** erreicht die Bedienelemente und **Return** betätigt sie. Solange der Inspektor offen ist, wechselt **Umschalt+Tab** aus der Liste auf die andere Seite.

Lokale Videos spielen im Vorschau-Reiter sofort. **K** pausiert oder setzt fort. **←/→** springen zehn Sekunden, **⌘↓/⌘↑** eine Minute zurück oder vor. Audio, Servervideos und Medien im F3-Dialog starten auf Klick.

Auf beiden Reitern liest „Mit Tag Explosion analysieren“ weitere Metadaten und Tabellen aus. Dafür muss `tagx` auf macOS oder Linux installiert sein. Ist für die Vorschau oder Analyse eine vollständige temporäre Kopie über 8 MiB nötig, zeigt Doppeldecker vorher die Größe und fragt nach. Bei der **Stapelumbenennung** lässt sich etwa das Aufnahmedatum vor lokale Dateinamen setzen. Fehlende Werte bleiben in der Vorschau sichtbar. [Formate und Grenzen](file-preview.md) · [Namensregeln](batch-rename.md)

## Vom Mac oder PC auf ein NAS sichern

1. Über **+** bei „Gespeicherte Verbindungen“ etwa ein SMB-Profil anlegen. Den lokalen Ordner links und die Freigabe rechts öffnen. Bei Bedarf als Ordnerpaar speichern.
2. **Synchronisieren** öffnen. Oben müssen der lokale Ordner als **Quelle** und die Freigabe als **Ziel** stehen. Den Host, die vollständigen Pfade und den Pfeil prüfen. Beim Richtungswechsel bleiben beide Seiten an ihrem Platz.
3. Für eine erste Übertragung „Fehlendes hinzufügen“ verwenden. „Vorhandenes aktualisieren“ darf Zieldateien ersetzen. „Zusätzliche Zieldateien entfernen“ spiegelt den Bestand und kann Dateien löschen, die nur auf dem NAS liegen.
4. Die Vorschau nach Änderungen filtern. Die Filter ändern nur die Anzeige. Dateien über „Weitere Optionen“ ausschließen und die neue Vorschau prüfen. Bei unzuverlässigen Dateizeiten den Inhaltsvergleich wählen.
5. Die Ausführung vorbereiten. In der Bestätigung nochmals **Ziel, Ersetzungen, Entfernungen und Sicherung** lesen. Steht dort „endgültig“, kann Doppeldecker die betroffenen Fassungen später nicht zurückholen. Im Zweifel abbrechen.

![Von links nach rechts werden vier neue Dateien kopiert und eine vorhandene aktualisiert](../screenshots/sync-light.png)

Ein Sync gleicht den aktuellen Bestand ab. Für eine unabhängige Versionsgeschichte ist ein separates Backup nötig. Beim lokalen Aktualisieren kann Doppeldecker große Dateien [blockweise aktualisieren](delta-sync.md). Beim Abgleich in **beide Richtungen** gibt es keine feste Quellseite. Hier bei jeder Konfliktentscheidung die vorgesehene Seite prüfen.

## Zurückholen und aufräumen

| Situation | Nächster Schritt |
| --- | --- |
| Ein Eintrag wurde gerade umbenannt oder verschoben. | Im selben Fenster **Dateiaktionen rückgängig machen** öffnen. Der Verlauf enthält bis zu 20 einzelne lokale Aktionen auf demselben Laufwerk. Ist der alte Name belegt oder die Identität nicht mehr bestätigt, bricht der Rückweg ab. |
| Eine Datei fehlt nach dem Sync. | **Frühere Versionen wiederherstellen** öffnen. Das ursprüngliche Ziel und den passenden Sicherungslauf wählen. Bei normalen Löschungen den Systempapierkorb prüfen. |
| Eine Übertragung wurde unterbrochen. | **Übertragungen** und **Wiederherstellung prüfen** öffnen. Teilwirkungen und vorhandene Zwischenstände ansehen, bevor der Auftrag erneut gestartet wird. |
| Die SSD wird knapp. | **Speicherplatz analysieren** zeigt die größten lokalen Einträge nach logischer Größe. **Duplikate suchen** gruppiert identische Inhalte. Die Auswahl vor dem Löschen prüfen. Freigegebener Plattenplatz kann wegen geteilter Datenblöcke abweichen. [Grenzen der Analyse](function-audit.md#lokale-dateianalyse) |
| Lokale Arbeitskopien belegen Platz. | Unter **Einstellungen → Speicherverwaltung** die Kategorien prüfen. Geänderte oder noch genutzte Kopien bleiben erhalten. [Details zur Bereinigung](settings-session-diff.md) |

## Tastatur und Anpassung

Unter Windows und Linux entspricht **Strg** der hier angegebenen Befehlstaste **⌘**. **⇧** bedeutet Umschalt.

| Taste | Aktion |
| --- | --- |
| F1 / ⌘⇧K | Hilfe / Befehl suchen |
| Tab / ⌘T | Zum offenen Inspektor oder zur anderen Liste wechseln / neuen Tab öffnen |
| ⌘J | Darstellung der aktuellen Liste |
| ⌘F / ⌘⇧F | Liste filtern / Unterordner durchsuchen |
| F2 / F3 | Umbenennen / Vorschau |
| ⌘⇧P / ⌘I | Inspektor / Eigenschaften |
| F5 / F6 | In die andere Liste kopieren / verschieben |
| ⌘⇧S | Synchronisieren |

Die Werkzeugleiste lässt sich per Rechtsklick anpassen. Unter **Einstellungen** stehen zusätzlich vier kleine Flugzeuge für die Titelleiste zur Wahl. Das App-Symbol wird unabhängig davon gewählt.

![Flugzeugvarianten in der Titelleiste](../screenshots/flugzeuge.png)
