# Doppeldecker 1.0.4

- Häufig verwendete Verbindungen lassen sich per Rechtsklick oben anheften.
  Ziehen oder Alt und die Pfeiltasten ändern die Reihenfolge. Die Seitenleiste
  zeigt neben angehefteten Zielen fünf weitere Verbindungen und alle offenen
  Sitzungen. Ein Klick zeigt die vollständige Liste.
- SFTP verbindet sich auch mit älteren Servern, die nur HMAC-SHA1 zur
  Integritätsprüfung anbieten und den bisherigen Gruppenwunsch ablehnen.
  Beim Import über die Kommandozeile kann ein unabhängig geprüfter
  SHA-256-Fingerabdruck den fehlenden Eintrag in OpenSSH ersetzen.
- Nach einem fehlgeschlagenen Rückupload bleibt eine Kopie der Bearbeitung
  erhalten. Der Auftrag lässt sich nach Prüfung offener Änderungen schließen.
- Die Namenssuche kann nach einem vorübergehenden Verbindungsfehler erneut starten.
- Linux prüft täglich auf signierte Updates. Die automatische Prüfung lässt sich
  in den Einstellungen abschalten. Die Installation erfolgt nach Bestätigung.

Doppeldecker unterstützt macOS 14 und neuer auf Apple Silicon sowie Linux Mint
22.2 und Ubuntu 24.04 auf x86_64.

[Pakete und Prüfsummen](https://github.com/DanielMuellerIR/Doppeldecker/releases/tag/v1.0.4) ·
[Funktionsmatrix](function-audit.md)
