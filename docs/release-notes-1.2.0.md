# Doppeldecker 1.2.0

## Fenster und Menüs

Unter Linux und Windows stehen die Fensterknöpfe und Werkzeuge in derselben Zeile. Mit **☰** oder **F10** öffnest du alle sieben Menüs des aktuellen Fensters. **Umschalt+F10** öffnet das Kontextmenü der Auswahl. Unter macOS bleiben die Menüs am oberen Bildschirmrand.

## Zwei Ordner im Blick behalten

Speichere zum Beispiel den Fotoordner auf dem Rechner und die Freigabe auf dem NAS als Ordnerpaar. Du kannst beide mit einem Klick öffnen und in passenden Unterordnern gemeinsam weiterblättern. Der Listenvergleich markiert Unterschiede. Vor dem Kopieren zeigen Pfeil und freier Platz, wohin die Auswahl geht und wie viel Platz dort verfügbar ist.

## Dateien finden und ansehen

- Kombiniere bei der Suche Dateityp, Namensmuster, Größe, Zeitraum und Textinhalt. Die letzte Trefferliste bleibt auf jeder Seite erreichbar. **F5** kopiert die ausgewählten Treffer.
- Der Inspektor folgt der Auswahl. **F4** wechselt zwischen Vorschau und Datei-Informationen. Lokale Videos starten in der Vorschau automatisch. **K** pausiert die Wiedergabe, die Pfeiltasten springen zehn Sekunden zurück oder vor. Für Serverdateien startest du die Vorschau selbst.
- Mit dem optionalen Werkzeug Tag Explosion kannst du unter macOS und Linux Metadaten lesen und etwa das Aufnahmedatum in mehrere lokale Dateinamen übernehmen.

## Synchronisieren und aufräumen

Quelle und Ziel bleiben bis zur Bestätigung sichtbar. Beim Richtungswechsel bleiben die Ordner auf ihrer Seite. Prüfe vor dem Spiegeln die angezeigten Löschungen. Ohne Sicherung lassen sie sich in Doppeldecker nicht rückgängig machen.

Beim lokalen Aktualisieren kann Doppeldecker bei gleich großen Dateien ab 16 MiB nur die geänderten Blöcke in einen Klon schreiben. Das setzt ein geeignetes APFS-, Btrfs- oder XFS-Volume und eine Sicherung voraus. Andernfalls kopiert die App die ganze Datei.

Die Duplikatsuche vergleicht lokale Dateien nach Inhalt. Die Größenanalyse zeigt große Ordner und Dateien. Im selben Fenster lassen sich bis zu 20 einzelne lokale Umbenennungen oder Verschiebungen auf demselben Laufwerk rückgängig machen.

## Installation und Updates

Unter Linux bleibt beim AppImage-Update die zuletzt laufende Version als Rückweg erhalten. Für Windows 11 gibt es getrennte Installer für x64 und ARM64. Sie haben keine Authenticode-Signatur. Vergleiche bei der Erstinstallation die SHA-256-Prüfsumme mit der veröffentlichten Liste. Der integrierte Updater prüft die Paketsignatur vor der Installation.

[Pakete und Prüfsummen](https://github.com/DanielMuellerIR/Doppeldecker/releases/tag/v1.2.0) · [Schnellstart](schnellstart.md) · [Delta-Übertragung](delta-sync.md) · [Änderungsprotokoll](../CHANGELOG.md)
