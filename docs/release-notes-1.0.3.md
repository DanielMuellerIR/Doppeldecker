# Doppeldecker 1.0.3

- Längere Kopien zeigen das aktuelle Tempo. Die aufklappbaren Transferdetails
  zeigen Datenmenge, Dateizahl, Laufzeit, Durchschnittstempo und geschätzte
  Restzeit. Der Fortschrittsbalken erreicht 100 Prozent beim bestätigten Abschluss.
- Beim Einweg-Sync vergleicht das Profil Portable standardmäßig Größe und
  Änderungszeit, auch beim Aktualisieren und Spiegeln. Der Inhaltsvergleich mit
  BLAKE3 bleibt auswählbar.
- FTP- und FTPS-Uploads prüfen standardmäßig den Transferabschluss, die Dateigröße
  und den Zielnamen. Die zusätzliche Inhaltsprüfung lässt sich in den
  Einstellungen aktivieren. Vor dem Löschen der Quelle bei einem
  Verschiebevorgang wird der Zielinhalt geprüft.
- Wartende Aufträge bleiben beim Schließen in der Queue. Doppeldecker verwirft
  unbestätigte bidirektionale Vorschauen und gibt deren Laufjournale frei.
  Laufende Dateioperationen und die Papierkorb-Wiederherstellung halten das
  Fenster offen.
- Beim Entpacken entfernter Archive bleibt das ursprünglich gewählte Ziel
  gebunden. Abgebrochene Downloadvorbereitungen räumen leere Zwischenordner auf.

Doppeldecker läuft auf macOS 14 und neuer (Apple Silicon) sowie Linux Mint 22.2
und Ubuntu 24.04 (x86_64). Der Release enthält das notarisierte DMG, DEB,
AppImage und Prüfsummen.

[Pakete und Prüfsummen](https://github.com/DanielMuellerIR/Doppeldecker/releases/tag/v1.0.3) ·
[Funktionsmatrix](function-audit.md)
