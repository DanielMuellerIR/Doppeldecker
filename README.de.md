<p align="center">
  <img src="screenshots/app-icon.png" width="128" alt="Doppeldecker-App-Icon">
</p>

# Doppeldecker

**🌐 Sprache / Language:** [English](README.md) · [Deutsch](README.de.md)

Doppeldecker ist ein Dateimanager mit zwei Dateilisten für macOS, Linux und Windows, mit dem sich lokale und entfernte Dateien kopieren, verschieben, durchsuchen und synchronisieren lassen.

Oberfläche und CLI unterstützen Deutsch und Englisch. Die App wählt auf deutschsprachigen Systemen Deutsch, sonst Englisch. Eine andere Sprache lässt sich in den Einstellungen wählen und wird nach dem Neustart wirksam.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="screenshots/overview-dark.png">
  <img src="screenshots/overview-light.png" alt="Zwei Dateilisten mit Favoriten, Verbindungen und einer Textvorschau im Inspektor">
</picture>

## Download

**Aktuelle Version: 1.1.1.**

| System | Paket |
| --- | --- |
| macOS 14+, Apple Silicon | [Signiertes und notarisiertes DMG](https://github.com/DanielMuellerIR/Doppeldecker/releases/download/v1.1.1/Doppeldecker_1.1.1_aarch64.dmg) |
| Linux Mint 22.2 / Ubuntu 24.04, x86_64 | [DEB](https://github.com/DanielMuellerIR/Doppeldecker/releases/download/v1.1.1/Doppeldecker_1.1.1_amd64.deb) · [AppImage](https://github.com/DanielMuellerIR/Doppeldecker/releases/download/v1.1.1/Doppeldecker_1.1.1_amd64.AppImage) |
| Windows 11 | [NSIS ARM64](https://github.com/DanielMuellerIR/Doppeldecker/releases/download/v1.1.1/Doppeldecker_1.1.1_arm64-setup.exe) · [NSIS x64](https://github.com/DanielMuellerIR/Doppeldecker/releases/download/v1.1.1/Doppeldecker_1.1.1_x64-setup.exe) |

Unter macOS die App aus dem DMG nach Programme ziehen. Andere Linux-Distributionen
und Intel-Macs sind noch nicht geprüft. **Doppeldecker → Nach Updates suchen …**
prüft auf Wunsch. Linux und Windows können zusätzlich täglich automatisch prüfen. Download und Installation erfordern eine Bestätigung.

[Pakete und Prüfsummen](https://github.com/DanielMuellerIR/Doppeldecker/releases/tag/v1.1.1).
Die Windows-Installer für 1.1.1 haben keine Authenticode-Signatur. Vergleiche bei der Erstinstallation die SHA-256-Prüfsumme mit der veröffentlichten Liste. [Signaturen](docs/code-signing.md).
[Änderungen in 1.1.1](docs/release-notes-1.1.1.md).

## Funktionen

- **Dateiarbeit:** F5 kopiert, F6 verschiebt. Du kannst Ordner anlegen, Dateien
  umbenennen, lokale Objekte duplizieren und Dateien ziehen oder über die
  Zwischenablage übertragen. Bei Kollisionen fragt die App nach.
- **Remote-Panes:** SFTP, FTP/FTPS, WebDAV und SMB, auch zum Öffnen und externen
  Bearbeiten mit ausdrücklichem Zurückspeichern. Passwörter bleiben im
  Systemschlüsselbund (macOS-Schlüsselbund, Linux Secret Service,
  Windows-Anmeldeinformationsverwaltung).
- **Gespeicherte Verbindungen** lassen sich ziehen oder mit Alt und den Pfeiltasten verschieben. Im Kontextmenü kannst du häufige Ziele oben anheften.
- **Navigation:** mehrere Fenster mit eigener Queue, unabhängige Pane-Tabs,
  Favoriten, Schnellfilter, rekursive Namenssuche und manuelle Ordnergrößen.
  Ein Klick auf einen Ordner im Pfad führt direkt dorthin. ⌘F oder Strg+F
  filtert die aktuelle Liste. Die Navigation bleibt bei Übertragungen bedienbar.
- **Darstellung:** Neue Profile starten mit Petrol. Bestehende Profile behalten
  ihre Farbwelt. Petrol, Graphit, Atlantik und Kupfer stehen in Hell und Dunkel
  zur Wahl. Auf Wunsch folgt die Helligkeit dem System. Ein Rechtsklick auf
  die Werkzeugleiste öffnet „Werkzeugleiste anpassen“. Dateitypsymbole
  kommen unter macOS und Windows vom System und unter Linux aus dem
  GTK-Symbolthema. Die Liste zeigt lokale Programmsymbole und unter macOS die
  Ordnernamen des Finders. Mit ⌘J oder Strg+J schaltest du Bildminiaturen pro
  Ordner um.
- **Vorschau:** F3 zeigt lokale und entfernte UTF-8-Texte sowie PNG-/JPEG-Bilder.
  Der Inspektor (⌘⇧P oder Strg+Umschalt+P) zeigt die Eigenschaften der Auswahl
  neben oder unter den Listen. Inhalte lädt er erst auf Klick.
- **Stapel und Archive:** Namen per Vorschau ändern, einschließlich Namenzyklen;
  lokale Auswahlen als ZIP packen und zur entfernten Pane hochladen.
  ZIP, TAR, TAR.GZ und TGZ durchsuchen und ganze Archive oder ausgewählte Inhalte
  in lokale oder entfernte Ziele entpacken.
- **Dateieigenschaften:** normale Unix-Rechte lokal unter macOS und Linux sowie
  über SFTP/FTP ändern (auch rekursiv); lokale Eigentümer/Gruppe unter macOS und
  Linux bearbeiten, optional mit Administratorfreigabe. Auf macOS zusätzlich
  Finder-Tags, Kommentare, Sichtbarkeit und Dateisperren.
- **Synchronisation:** Nur hinzufügen, Aktualisieren und Spiegeln mit konkreter
  Vorschau. Einweg-Aufträge mit Ausschlussmustern speichern oder in beide Richtungen
  gegen einen gespeicherten Vergleichsstand abgleichen.
- **Queue und Wiederherstellung:** Pausierte lokale Kopien und kompatible WebDAV-,
  FTPS- und SFTP-Downloads nach einem Neustart fortsetzen. Die Übersicht führt zu
  wartenden Aufträgen, Quarantänebefunden und Papierkorb-Journalen.

## Grenzen und Datenintegrität

Die [Funktionsmatrix](docs/function-audit.md) nennt den tatsächlichen Umfang je
Provider. Fehlende Protokollgarantien werden als Best Effort angezeigt. SFTP kann
einen gleichzeitigen serverseitigen Elternpfadtausch nicht atomar ausschließen.
Klartext-FTP und FTPS ohne öffentlich geprüfte Zertifikatsidentität sind möglich
und sichtbar gekennzeichnet; `ftps://` fällt nie still auf Klartext zurück.

Starke lokale Syncziele sichern Ersetzungen und Spiegel-Entfernungen in Quarantäne.
Gewöhnlicher Remote-Sync kann nach konkreter Bestätigung endgültig ersetzen und
entfernen. Ein Sync besitzt keine Versionsgeschichte und ersetzt kein Backup.
Native Metadatenprofile gelten für Sync; darstellbare Klassen und Auslassungen
hängen vom Ziel ab. Normale Kopien haben ihren eigenen Metadatenumfang.
[Sync-Vertrag](docs/content-sync.md) · [Metadaten](docs/forklift-parity.md).

## CLI und Entwicklung

`doppeldecker-cli` verwendet denselben Kern, gespeicherte Profile und gebundene
Ausführungspläne. `--json` liefert JSON Lines; Secrets werden nicht als Argumente
angenommen. Die macOS-App bietet eine optionale CLI-Einrichtung an, ohne vorhandene
Befehle zu ersetzen; Linux-Pakete und Windows-NSIS-Installer enthalten beide
Programme. [CLI-Bedienung](docs/headless-cli.md).

[Linux-Funktionen, benutzereigene Installation und GitHub-Updates](docs/linux.md).
[Windows-11-Portierung (ARM64/x64), Sicherheitsvertrag und lokaler Bau](docs/windows.md).

Voraussetzung ist [Rust](https://rustup.rs); Linux-GUI-Builds benötigen außerdem
`libwebkit2gtk-4.1-dev` und `build-essential`, Windows-Builds die Visual Studio
C++ Build Tools (MSVC + Windows 11 SDK). Die App verwendet Tauri mit dem
System-WebView (WKWebView, WebKitGTK 4.1 oder WebView2) und benötigt zur Laufzeit
kein Node. Das Packen eines AppImage benötigt zusätzlich `patchelf`,
`gstreamer1.0-tools` und `gstreamer1.0-plugins-base`.

```bash
cargo run -p doppeldecker
cargo build -p doppeldecker --release
cargo build -p doppeldecker-cli --release
```

Für Browserprüfungen: Node 20+, `pnpm install --frozen-lockfile`,
`pnpm exec playwright install chromium`, dann `pnpm test:ui`.
[Entwicklungsleitfaden](docs/development.md) · [Dokumentationsindex](docs/INDEX.md).

[Roadmap](docs/roadmap.md) · [Offene Aufgaben](backlog.md) · [Änderungen](CHANGELOG.md).

## Lizenz, Support und Datenschutz

[MIT](LICENSE), © 2026 Daniel Müller.

Die App-Pakete enthalten [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md),
unter anderem zu Tauri und der angepassten Kopie von `smb2`. Pakete aus dem
aktuellen Quellstand bringen unter Linux und Windows Geist und Geist Mono mit.

[Fehler melden](https://github.com/DanielMuellerIR/Doppeldecker/issues) ·
[Impressum](https://dm0.de/impressum.html) ·
[Datenschutz](https://dm0.de/datenschutz.html#doppeldecker).

Kein zentrales Konto, keine Telemetrie und keine automatischen Absturzberichte.
Dateiaktionen auf Servern kontaktieren die gewählten Gegenstellen, Updateprüfungen
GitHub. Die LAN-Suche findet angekündigte Dienste im lokalen Netz. Wer eine
entfernte Datei in einem externen Editor öffnet, arbeitet mit einer lokalen Kopie.
Passwörter und private Dateipfade gehören nicht in öffentliche Fehlermeldungen.
