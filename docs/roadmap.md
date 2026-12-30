# Produktziele und Roadmap

Stand: 2026-12-29. Ziel ist ein komfortabler, umfassender und effizienter
Dateimanager mit zwei Listen für macOS, Linux und Windows. Offene Einzelaufgaben stehen nur im
[Backlog](../backlog.md); die [Funktionsmatrix](function-audit.md) beschreibt das
aktuell implementierte Verhalten.

## Reihenfolge

1. **Dateiarbeit über Protokollgrenzen vervollständigen.** Häufige Abläufe vom
   Verbinden bis zur abgeschlossenen Dateiaktion an der echten Oberfläche prüfen,
   beginnend mit SFTP. Für FTP, FTPS, WebDAV und SMB die jeweils betroffene
   Fähigkeit nachweisen. Konkrete Lücken nach Häufigkeit und Nutzerwirkung
   einordnen. Die [Funktionsmatrix](function-audit.md) liefert den Ausgangsstand.
   Weitere Fähigkeiten moderner Dateimanager an konkreten Arbeitsabläufen
   vergleichen, etwa Suche und Vorschau, Archive, Stapelaktionen oder lange
   Transfers. Fehlende Möglichkeiten mit ihrem Nutzen in den Backlog übernehmen.
   Der ForkLift-Metadatenvergleich begrenzt nur den Metadatenumfang.
2. **Bedienung in jedem Ausbau mitprüfen.** Eine sichtbare Menüaktion mit klarer
   Wirkung hilft beim ersten Versuch. Tastatur, Mehrfachauswahl, erhaltener
   Fokus und eine reaktionsfähige Fortschrittsanzeige machen dieselbe Arbeit
   bei Wiederholung schnell. Am echten Fenster auch Beschriftung, Lesbarkeit,
   Ausrichtung und Darstellung bei knapper Breite beurteilen.
3. **Kandidaten abnehmen und ausliefern.** Den gewählten Stand als echte App
   und Paket auf macOS, Linux und Windows prüfen. Funktionsmatrix, READMEs, Release Notes
   und Website an den abgenommenen Stand angleichen. Die Veröffentlichung
   braucht einen eigenen Auftrag. [Release- und Plattformplan](release-plan.md).

## Nächste Abnahme

- Dateilisten, Inspektor, Suche und Sync auch im schmalen Fenster mit Maus
  und Tastatur bedienen. Im Sync müssen Richtung, betroffene Seite und dauerhafte
  Änderungen vom Vergleich bis zur Freigabe erkennbar bleiben.
- Größere lokale Updates auf geeigneten Volumes und den Rückfall zur
  Vollkopie getrennt prüfen. Schreibmenge, Lesemenge und Laufzeit getrennt
  bewerten. Die bestehende Wiederherstellung muss erhalten bleiben.
- Vor einer Freigabe die [Plattformgrenzen unter Windows](windows.md), die
  Paketprüfungen und die Installations- und Wiederherstellungswege abgleichen.

Für die veröffentlichte Fassung gelten die [Versionshinweise](release-notes-1.2.0.md).
Die [Anleitung](schnellstart.md) zeigt die Bedienung in Version 1.2.0.

## Dokumentation pflegen

Roadmap: Ziele und Fertigkriterien. Backlog: offene Aufgaben. Changelog: Änderungen.
Vertragsdokumente: notwendige technische Grenzen und gebündelte Prüfbelege.
Historische Abläufe und wiederholte Testzahlen gehören nicht in die aktiven Listen.
Der frühere Gesamtstand bleibt als [Historie bis 2026-10](history/roadmap-history-2026-10.md)
erhalten; seine Aufwandszahlen sind keine Schätzung für den heutigen Restumfang.
