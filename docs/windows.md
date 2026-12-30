# Windows: Funktionen, Sicherheit, Installation und Updates

Stand: 2026-12-30. Windows 11 (ARM64 und x64) nutzt denselben Rust-Kern,
dieselbe Tauri-v2-App, dieselbe CLI (`doppeldecker-cli.exe`) und dieselbe
Oberfläche wie macOS und Linux. Die [Funktionsmatrix](function-audit.md) gilt
gemeinsam; Abweichungen und Windows-spezifische Grenzen sind unten benannt.

## Plattformumfang

| Bereich | Windows 11 (ARM64 und x64) |
| --- | --- |
| Lokale Dateiaktionen (NTFS) | Handle-relative Zugriffe über `NtCreateFile` (`RootDirectory`, `FILE_OPEN_REPARSE_POINT`), 128-Bit-`FILE_ID_INFO` + Volume-GUID, atomares POSIX-No-Replace (`NtSetInformationFile(65)`), atomares Ersetzen, Junction-/Reparse-Point-Schutz, Sperren (`LockFileEx`), `FILE_ATTRIBUTE_HIDDEN`, Creation-/Write-Zeit |
| Verzeichnis-Flush (Persistenzvertrag) | Datei-Flushes (`FlushFileBuffers`), atomares NTFS-No-Replace sowie Quarantäne samt Restore-Probe sind aktiv; `directory_flush` wird ehrlich als `false` gemeldet, weil NTFS keinen äquivalenten POSIX-`fsync(dirfd)`-Vertrag bietet |
| Papierkorb | Nativer Windows-Papierkorb über COM `IFileOperation` (`FOFX_RECYCLEONDELETE`) mit Handle-Vor-/Nachprüfung als ehrlich benanntes Best-Effort; Test-Sandbox bleibt strikt im isolierten `<Sandbox>\.doppeldecker-test-trash`, kein stiller Rückfall auf Dauerlöschen |
| Stapelumbenennen (Tausch/Zyklen) | Journalgestützter, handle-relativer Drei-Schritt-Tausch (`.doppeldecker-swap-<id>.journal.json`) mit Readback und ehrlich ausgewiesener fehlender NTFS-Atomarität für Zyklen |
| Metadaten, Rechte & Streams | NTFS-DACLs (`GetSecurityInfo`), benannte Datenströme (ADS über `FileStreamInfo` am gehaltenen Handle), Sparse-Extents (`FSCTL_QUERY_ALLOCATED_RANGES`), Hardlinks, `Hidden`/`ReadOnly`, Creation-/Write-Zeit; owner-only `PROTECTED_DACL` für private Arbeitsordner |
| exFAT, FAT32 und UNC | Ehrlich geprüfte Best-Effort-Fähigkeiten (kein vorgetäuschtes NTFS-No-Replace oder NTFS-ACL) |
| Remote-Provider | SFTP (inkl. Windows-OpenSSH-Named-Pipe `\\.\pipe\openssh-ssh-agent` und Pageant), FTP/FTPS, WebDAV (`std::io::pipe()`), SMB 3.1.1, mDNS/LAN-Suche |
| Gespeicherte Passwörter | Windows-Anmeldeinformationsverwaltung (`keyring`) und nativer Win32-Passwortdialog (`CredUIPromptForWindowsCredentialsW`); kein Geheimnis in Profildateien, WebView oder Logs |
| Desktop-Integration | Explorer („Im Explorer anzeigen“), Standard-App (`ShellExecuteExW`), Dateityp- und `.exe`/`.lnk`/`.msi`-Icons (`SHGetFileInfoW`), Bildminiaturen (WIC mit 64-MP- und Platzhalterschutz), Laufwerke & Auswerfen/Trennen, native Datei-Zwischenablage (`CF_HDROP` + `Preferred DropEffect`), Drag & Drop mit HiDPI-Korrektur, gemeinsame Titel- und Werkzeugleiste mit Hauptmenü (**☰** oder **F10**, seit 1.2.0), Windows-Tastaturkürzel (`Entf`, `Alt+Pfeile`, `Alt+Enter`, `Strg+…`) |
| macOS-/Linux-spezifische Felder | Finder-Tags, Finder-Kommentare, macOS-Dateiflags und Polkit-Eigentümerhelfer sind unter Windows nicht vorhanden und werden nicht vorgetäuscht |

## Unterbrochene Papierkorb-Aktionen

Große Auswahlen erhalten vor der ersten Dateiaktion mehrere Journale mit je
höchstens 4 MiB einschließlich Platz für spätere Fehlertexte. Bei einem Abbruch
prüft Doppeldecker den Originalpfad und die Objektidentität im persönlichen
Papierkorb des Laufwerks. Ein fehlendes Original allein belegt keinen Erfolg.

Bleibt die Wirkung offen, zeigt die Wiederherstellung die betroffenen Pfade.
Nach eigener Prüfung lässt sich der angezeigte Journalstand als
`reviewed-trash-…json` archivieren. Das bewegt keine Nutzdaten und verbucht
keinen Erfolg. Andere Kopieraufträge können während der Klärung weiterlaufen.

## Pakete, Installation und CLI

Der primäre Windows-Installer ist der benutzerlokale NSIS-Installer ohne
Administratorrechte (`installMode: currentUser`, deutsch/englisch):

- **ARM64:** `Doppeldecker_<version>_arm64-setup.exe`
- **x64:** `Doppeldecker_<version>_x64-setup.exe`

Das Paket installiert `Doppeldecker.exe` samt dem gebündelten CLI-Sidecar
`doppeldecker-cli.exe` sowie `LICENSE` und `THIRD-PARTY-NOTICES.md` in das
Benutzerverzeichnis (`%LOCALAPPDATA%\Doppeldecker`). Seit 1.2.0 enthalten die Pakete zusätzlich `Geist-OFL.txt`.
Benutzerkonfiguration, Favoriten, Verbindungen und Journale liegen unter
`%APPDATA%\Doppeldecker` (bzw. `com.doppeldecker.desktop`) und bleiben bei
Upgrades und Deinstallationen erhalten. Die Oberfläche nutzt das System-WebView2
(auf Windows 11 vorinstalliert). Falls es fehlt, lädt das Setup den
offiziellen WebView2-Bootstrapper herunter.

## Updates

Die App verwendet auf Windows den eingebauten signierten Tauri-Updater
(`windows-aarch64-nsis` bzw. `windows-x86_64-nsis` im Release-Manifest
`latest.json`, geprüft gegen den fest eingebauten öffentlichen Minisign-Schlüssel).
Wie auf macOS und Linux werden Updates nur nach Bestätigung installiert.

## Native Bedienung und Anmeldedaten prüfen

In Haupt- und Nebenfenstern deaktiviert die App die Browserkürzel von
WebView2 mit `SetAreBrowserAcceleratorKeysEnabled(false)`. Bei
`Strg+Umschalt+P` muss der Inspektor erscheinen. Auch die Wirkung von
`Strg+F` und `Strg+J` direkt im jeweiligen Fenster kontrollieren.
Bei synthetischen Tasten den Scancode mit `MapVirtualKey` setzen, sonst
kann Chromium ein leeres `event.code` liefern.

Den CLI-Test der Windows-Anmeldeinformationsverwaltung im interaktiv
angemeldeten Benutzerkonto ausführen. Fehler 1312 in einer reinen
SSH-Sitzung kann auf die fehlende Anmeldesitzung zurückgehen.

## Aus dem Quellstand bauen und testen

Voraussetzungen unter Windows 11:

- Rust (Targets `aarch64-pc-windows-msvc` und/oder `x86_64-pc-windows-msvc`)
- Visual Studio C++ Build Tools (MSVC + Windows 11 SDK)
- Node.js 20+, pnpm und Python 3.12+

```powershell
cargo check --workspace
cargo test -p doppeldecker-core --test windows_ntfs_port
cargo test -p doppeldecker-cli --test cli_tests
python tools/check-gates.py
```

Für GUI-Schreibtests immer die markierte Wegwerf-Sandbox verwenden:

```powershell
.\tools\run-test-sandbox.ps1 -Installed
```

Paketbau je Architektur:

```powershell
pnpm run bundle:windows:arm64
pnpm run bundle:windows:x64
```

Jeder Paketlauf prüft Release-Preflight (`check-release.py`), lokale
Build-Pfad-Freiheit (`verify-release-privacy.py`), PE-Maschinenarchitektur
(`0xAA64` / `0x8664`) samt CLI-Aufruf (`verify-windows-release.py`) sowie
`SHA256SUMS`.
