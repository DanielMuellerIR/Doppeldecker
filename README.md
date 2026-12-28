<p align="center">
  <img src="screenshots/app-icon.png" width="128" alt="Doppeldecker app icon">
</p>

# Doppeldecker

**🌐 Sprache / Language:** [English](README.md) · [Deutsch](README.de.md)

Doppeldecker is a dual-pane file manager for macOS, Linux and Windows that lets you copy, move, search and synchronize local and remote files.

The app and CLI support English and German. The app starts in German on German-language systems and in English elsewhere. To change the language, open Settings and restart the app after making your selection.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="screenshots/overview-en-dark.png">
  <img src="screenshots/overview-en-light.png" alt="Two file panes with favorites, connections and a text preview in the inspector">
</picture>

## Download

**Current release: 1.1.1.**

| System | Package |
| --- | --- |
| macOS 14+, Apple Silicon | [Signed and notarized DMG](https://github.com/DanielMuellerIR/Doppeldecker/releases/download/v1.1.1/Doppeldecker_1.1.1_aarch64.dmg) |
| Linux Mint 22.2 / Ubuntu 24.04, x86_64 | [DEB](https://github.com/DanielMuellerIR/Doppeldecker/releases/download/v1.1.1/Doppeldecker_1.1.1_amd64.deb) · [AppImage](https://github.com/DanielMuellerIR/Doppeldecker/releases/download/v1.1.1/Doppeldecker_1.1.1_amd64.AppImage) |
| Windows 11 | [NSIS ARM64](https://github.com/DanielMuellerIR/Doppeldecker/releases/download/v1.1.1/Doppeldecker_1.1.1_arm64-setup.exe) · [NSIS x64](https://github.com/DanielMuellerIR/Doppeldecker/releases/download/v1.1.1/Doppeldecker_1.1.1_x64-setup.exe) |

On macOS, drag the app from the DMG to Applications. Other Linux distributions
and Intel Macs are not yet verified. **Doppeldecker → Check for Updates…**
checks on request. Linux and Windows also support automatic daily checks. You choose whether to download and install an update.

[Release downloads and checksums](https://github.com/DanielMuellerIR/Doppeldecker/releases/tag/v1.1.1).
The Windows installers for 1.1.1 have no Authenticode signature. On first installation, compare the SHA-256 checksum with the release list. [Code signing policy](docs/code-signing.md).
[Release notes (German)](docs/release-notes-1.1.1.md).

## Features

- **File work:** F5 copies, F6 moves; create folders, rename, duplicate local
  objects, drag and drop, and use the native file clipboard. Ordinary actions
  start directly; conflicts receive the appropriate choices.
- **Remote panes:** SFTP, FTP/FTPS, WebDAV and SMB, including opening files and
  external editing with explicit save-back. Passwords remain in the system
  keychain (macOS Keychain, Linux Secret Service, Windows Credential Manager).
- **Saved connections** can be reordered by dragging or pressing Alt and the arrow keys. Use the context menu to pin frequent destinations at the top.
- **Navigation:** multiple windows with separate queues, independent pane tabs,
  favorites, quick filters, recursive name search and manual folder sizes.
  Click a folder in the path to go there. Press ⌘F or Ctrl+F to filter the
  current list. Navigation remains available during transfers.
- **Appearance:** New profiles start in Petrol. Existing profiles keep their colors.
  Petrol, Graphite, Atlantic and Copper support light, dark and automatic
  modes. Right-click the toolbar to
  customize it. File type icons come from macOS, the current GTK icon theme on
  Linux, or Windows. Lists show local application icons and, on macOS, Finder
  folder names. Press ⌘J or Ctrl+J to toggle image thumbnails per folder.
- **Preview:** F3 displays local and remote UTF-8 text and PNG/JPEG images.
  The inspector (⌘⇧P or Ctrl+Shift+P) shows selection details beside or below
  the lists and loads file contents on request.
- **Batch work and archives:** preview batch renames, including name cycles;
  create ZIPs from local selections and upload them to the remote pane.
  Browse ZIP, TAR, TAR.GZ and TGZ, and extract whole archives or selected contents
  to local or remote destinations.
- **File properties:** edit ordinary Unix permissions locally on macOS and Linux
  or over SFTP/FTP (including recursively); edit local owner/group on macOS and
  Linux, optionally with administrator authorization. Edit Finder tags,
  comments, visibility and locks on macOS.
- **Synchronization:** Add only, Update and Mirror with a concrete preview.
  Save one-way jobs with exclusion patterns, or sync in both directions against
  a stored baseline.
- **Queue and recovery:** continue paused local copies and compatible WebDAV,
  FTPS and SFTP downloads after restarting. Open pending jobs, quarantine
  findings and trash journals from the recovery overview.

## Limits and data integrity

The [operation matrix](docs/function-audit.md) describes each provider's actual
scope. Missing protocol guarantees are shown as best effort. SFTP cannot atomically
exclude a concurrent server-side parent-path swap. Plain FTP and FTPS without a
publicly verified certificate identity are supported and visibly labelled;
`ftps://` never silently falls back to plaintext.

Strong local sync destinations quarantine replacements and mirror removals.
Ordinary remote sync can permanently replace and remove entries after concrete
confirmation. Sync has no version history and does not replace a backup.
Native metadata profiles apply to sync; supported classes and omissions depend
on the destination. Ordinary copies have their own metadata scope.
[Sync contract](docs/content-sync.md) · [Metadata scope](docs/forklift-parity.md).

## CLI and development

`doppeldecker-cli` uses the same core, stored profiles and bound execution plans.
`--json` emits JSON Lines; secrets are not accepted as arguments. The macOS app
offers optional CLI setup without replacing existing commands; Linux packages
and Windows NSIS installers include both programs. [CLI usage](docs/headless-cli.md).

[Linux features, per-user installation and GitHub updates](docs/linux.md) (German).
[Windows 11 ARM64/x64 port, security contract and local build/installer guide](docs/windows.md) (German).

Builds require [Rust](https://rustup.rs); Linux GUI builds also need
`libwebkit2gtk-4.1-dev` and `build-essential`, and Windows builds need the
Visual Studio C++ Build Tools (MSVC + Windows 11 SDK). The app uses Tauri with
the system WebView (WKWebView, WebKitGTK 4.1, or WebView2) and does not require
Node at runtime. AppImage packaging additionally needs `patchelf`,
`gstreamer1.0-tools` and `gstreamer1.0-plugins-base`.

```bash
cargo run -p doppeldecker
cargo build -p doppeldecker --release
cargo build -p doppeldecker-cli --release
```

Browser tests require Node 20+, `pnpm install --frozen-lockfile`,
`pnpm exec playwright install chromium`, then `pnpm test:ui`.
[Development guide](docs/development.md) · [Documentation index](docs/INDEX.md).

[Roadmap](docs/roadmap.md) · [Open tasks](backlog.md) · [Changes](CHANGELOG.md).

## License, support and privacy

[MIT](LICENSE), © 2026 Daniel Müller.

The app packages include [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md) for
components such as Tauri and the patched copy of `smb2`. Builds from the current
source tree include Geist and Geist Mono on Linux and Windows.

[Report an issue](https://github.com/DanielMuellerIR/Doppeldecker/issues) ·
[Legal notice](https://dm0.de/impressum.html) ·
[Privacy](https://dm0.de/datenschutz.html#doppeldecker).

No central account, telemetry or automatic crash reports. Remote file operations
contact the selected servers, update checks contact GitHub, and LAN discovery
looks for advertised services on the local network. Opening a remote file in
an external editor creates a local working copy. Keep passwords and private file
paths out of public issues.
