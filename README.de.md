<p align="center">
  <img src="screenshots/app-icon.png" width="128" alt="Doppeldecker-App-Icon">
</p>

# Doppeldecker

**🌐 Sprache / Language:** [English](README.md) · [Deutsch](README.de.md)

Doppeldecker ist ein Dateimanager mit zwei Dateilisten für macOS, Linux und Windows, mit dem sich lokale und entfernte Dateien kopieren, verschieben, durchsuchen und synchronisieren lassen.

Oberfläche und CLI unterstützen Deutsch und Englisch. Die App wählt auf deutschsprachigen Systemen Deutsch, sonst Englisch. Eine andere Sprache lässt sich in den Einstellungen wählen und wird nach dem Neustart wirksam.

[Schnellstart, Tastenkürzel und NAS-Beispiel](docs/schnellstart.md) · [Neu in 1.2.0](docs/release-notes-1.2.0.md)

Speichere zwei Ordner als Paar, um sie später gemeinsam zu öffnen. Mit gekoppelter Navigation wechselst du auf beiden Seiten in den gleichen Unterordner. Vor dem Kopieren kannst du die Listen vergleichen. Der Inspektor zeigt lokale Dateien beim Blättern automatisch an. Serverdateien lädt er auf Wunsch.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="screenshots/overview-dark.png">
  <img src="screenshots/overview-light.png" alt="Zwei Dateilisten mit Favoriten, Verbindungen und einer Textvorschau im Inspektor">
</picture>

## Download

**[Doppeldecker 1.2.0](https://github.com/DanielMuellerIR/Doppeldecker/releases/tag/v1.2.0)**

| System | Paket |
| --- | --- |
| macOS 14+, Apple Silicon | [Signiertes und notarisiertes DMG](https://github.com/DanielMuellerIR/Doppeldecker/releases/download/v1.2.0/Doppeldecker_1.2.0_aarch64.dmg) |
| Linux Mint 22.2 / Ubuntu 24.04, x86_64 | [DEB](https://github.com/DanielMuellerIR/Doppeldecker/releases/download/v1.2.0/Doppeldecker_1.2.0_amd64.deb) · [AppImage](https://github.com/DanielMuellerIR/Doppeldecker/releases/download/v1.2.0/Doppeldecker_1.2.0_amd64.AppImage) |
| Windows 11 | [NSIS ARM64](https://github.com/DanielMuellerIR/Doppeldecker/releases/download/v1.2.0/Doppeldecker_1.2.0_arm64-setup.exe) · [NSIS x64](https://github.com/DanielMuellerIR/Doppeldecker/releases/download/v1.2.0/Doppeldecker_1.2.0_x64-setup.exe) |

Unter macOS die App aus dem DMG nach Programme ziehen. Andere Linux-Distributionen
und Intel-Macs sind noch nicht geprüft. **Doppeldecker → Nach Updates suchen …**
prüft auf Wunsch. Linux und Windows können zusätzlich täglich automatisch prüfen. Download und Installation erfordern eine Bestätigung.

[SHA-256-Prüfsummen](https://github.com/DanielMuellerIR/Doppeldecker/releases/download/v1.2.0/SHA256SUMS) · [Signaturen](docs/code-signing.md)

Die Windows-Installer für 1.2.0 haben keine Authenticode-Signatur. Vergleiche bei der Erstinstallation die SHA-256-Prüfsumme mit der veröffentlichten Liste.

## Mit zwei Ordnern arbeiten

Unter Linux und Windows teilen sich Fensterknöpfe und Werkzeuge eine Zeile. **☰** rechts in der Leiste oder **F10** öffnet das Hauptmenü. Unter macOS stehen die Menüs am oberen Bildschirmrand.

Öffne links einen Ordner mit Dateien und rechts einen leeren Ordner.
Wähle links eine Datei aus und drücke **F5**. Die Kopie erscheint rechts,
das Original bleibt links. Mit **F6** verschiebst du die Auswahl.

**F3** zeigt eine einzelne Datei an. Mit **Strg+Umschalt+P** (macOS **⌘⇧P**)
bleibt der Inspektor offen. **F4** wechselt zwischen Vorschau und Datei-Informationen.
Mit **Strg+Umschalt+F** (macOS **⌘⇧F**) durchsuchst du Unterordner und kombinierst
Namensmuster, Zeitraum, Größe und Textinhalt. **F5** kopiert die markierten Treffer.

Prüfe vor dem Synchronisieren den Pfeil und beide Pfade. Mit **Fehlendes hinzufügen**
bleiben vorhandene Dateien erhalten. Beim Spiegeln können Dateien am Ziel gelöscht werden.

Doppeldecker unterstützt lokale Ordner, SFTP, FTP/FTPS, WebDAV und SMB. Jedes Fenster hat eigene Tabs
und eine eigene Übertragungswarteschlange. Zugangsdaten verwaltet der
Systemschlüsselbund. Bearbeitete Serverdateien werden ausdrücklich zurückgespeichert.

- [Suchen](docs/name-search.md), [Dateien ansehen](docs/file-preview.md) und [mehrere Namen ändern](docs/batch-rename.md)
- [ZIP und TAR durchsuchen](docs/archive-read.md), [entpacken](docs/archive-extract.md) und [ZIP hochladen](docs/remote-pack.md)
- [Eigenschaften und Finder-Tags](docs/file-properties.md), [Einstellungen und Sitzungen](docs/settings-session-diff.md)
- [Ordner synchronisieren](docs/content-sync.md) und [frühere Versionen lokal sichern](docs/local-sync.md)

## Grenzen und Datenintegrität

Die [Funktionsmatrix](docs/function-audit.md) nennt den tatsächlichen Umfang je
Provider. Fehlende Protokollgarantien werden als Best Effort angezeigt. SFTP kann
einen gleichzeitigen serverseitigen Elternpfadtausch nicht atomar ausschließen.
Klartext-FTP und FTPS ohne öffentlich geprüfte Zertifikatsidentität sind möglich
und sichtbar gekennzeichnet. `ftps://` fällt nie still auf Klartext zurück.

Auf geeigneten lokalen Zielen sichert die Synchronisierung frühere Fassungen
standardmäßig. Die Sicherung lässt sich für einen einzelnen Lauf abschalten.
Gewöhnlicher Remote-Sync kann nach konkreter Bestätigung endgültig ersetzen und
entfernen. Ein Sync besitzt keine Versionsgeschichte und ersetzt kein Backup.
Native Metadatenprofile gelten für Sync. Darstellbare Klassen und Auslassungen
hängen vom Ziel ab. Normale Kopien haben ihren eigenen Metadatenumfang.
[Sync-Vertrag](docs/content-sync.md) · [Metadaten](docs/forklift-parity.md).

## CLI und Entwicklung

`doppeldecker-cli` verwendet denselben Kern, gespeicherte Profile und gebundene
Ausführungspläne. `--json` liefert JSON Lines. Die CLI akzeptiert keine Geheimnisse als
Argumente. Die macOS-App bietet eine optionale CLI-Einrichtung an, ohne vorhandene
Befehle zu ersetzen. Linux-Pakete und Windows-NSIS-Installer enthalten beide
Programme. [CLI-Bedienung](docs/headless-cli.md).

[Linux-Funktionen, benutzereigene Installation und GitHub-Updates](docs/linux.md).
[Windows-11-Portierung (ARM64/x64), Sicherheitsvertrag und lokaler Bau](docs/windows.md).

[Entwicklungsleitfaden](docs/development.md) · [Dokumentationsindex](docs/INDEX.md).

[Roadmap](docs/roadmap.md) · [Offene Aufgaben](backlog.md) · [Änderungen](CHANGELOG.md).

## Lizenz, Support und Datenschutz

[MIT](LICENSE), © 2026 Daniel Müller.

Die App-Pakete enthalten [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md),
unter anderem zu Tauri und der angepassten Kopie von `smb2`. Die Pakete für Linux und Windows enthalten Geist und Geist Mono.

[Fehler melden](https://github.com/DanielMuellerIR/Doppeldecker/issues) ·
[Impressum](https://dm0.de/impressum.html) ·
[Datenschutz](https://dm0.de/datenschutz.html#doppeldecker).

Kein zentrales Konto, keine Telemetrie und keine automatischen Absturzberichte.
Dateiaktionen auf Servern kontaktieren die gewählten Gegenstellen, Updateprüfungen
GitHub. Die LAN-Suche findet angekündigte Dienste im lokalen Netz. Wer eine
entfernte Datei in einem externen Editor öffnet, arbeitet mit einer lokalen Kopie.
Passwörter und private Dateipfade gehören nicht in öffentliche Fehlermeldungen.
