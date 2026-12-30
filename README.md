<p align="center">
  <img src="screenshots/app-icon.png" width="128" alt="Doppeldecker app icon">
</p>

# Doppeldecker

**🌐 Sprache / Language:** [English](README.md) · [Deutsch](README.de.md)

Doppeldecker is a dual-pane file manager for macOS, Linux and Windows that lets you copy, move, search and synchronize local and remote files.

The app and CLI support English and German. The app starts in German on German-language systems and in English elsewhere. To change the language, open Settings and restart the app after making your selection.

[Quick start, shortcuts and NAS example](docs/quick-start.md) · [What’s new in 1.2.0](https://github.com/DanielMuellerIR/Doppeldecker/releases/tag/v1.2.0)

Save two folders as a pair to reopen them together. Link navigation to browse matching subfolders on both sides, or compare the lists before copying. The inspector previews local files as you move through the list. Server previews load on request.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="screenshots/overview-en-dark.png">
  <img src="screenshots/overview-en-light.png" alt="Two file panes with favorites, connections and a text preview in the inspector">
</picture>

## Download

**[Doppeldecker 1.2.0](https://github.com/DanielMuellerIR/Doppeldecker/releases/tag/v1.2.0)**

| System | Package |
| --- | --- |
| macOS 14+, Apple Silicon | [Signed and notarized DMG](https://github.com/DanielMuellerIR/Doppeldecker/releases/download/v1.2.0/Doppeldecker_1.2.0_aarch64.dmg) |
| Linux Mint 22.2 / Ubuntu 24.04, x86_64 | [DEB](https://github.com/DanielMuellerIR/Doppeldecker/releases/download/v1.2.0/Doppeldecker_1.2.0_amd64.deb) · [AppImage](https://github.com/DanielMuellerIR/Doppeldecker/releases/download/v1.2.0/Doppeldecker_1.2.0_amd64.AppImage) |
| Windows 11 | [NSIS ARM64](https://github.com/DanielMuellerIR/Doppeldecker/releases/download/v1.2.0/Doppeldecker_1.2.0_arm64-setup.exe) · [NSIS x64](https://github.com/DanielMuellerIR/Doppeldecker/releases/download/v1.2.0/Doppeldecker_1.2.0_x64-setup.exe) |

On macOS, drag the app from the DMG to Applications. Other Linux distributions
and Intel Macs are not yet verified. **Doppeldecker → Check for Updates…**
checks on request. Linux and Windows also support automatic daily checks. You choose whether to download and install an update.

[SHA-256 checksums](https://github.com/DanielMuellerIR/Doppeldecker/releases/download/v1.2.0/SHA256SUMS) · [Code signing policy](docs/code-signing.md) · [Release notes (German)](docs/release-notes-1.2.0.md)

The Windows installers for 1.2.0 have no Authenticode signature. On first installation, compare the SHA-256 checksum with the release list.

## Work with two folders

On Linux and Windows, the window controls share a row with the toolbar. Click **☰** on the right or press **F10** to open the main menu. On macOS, use the menu bar at the top of the screen.

To try a copy, open a folder on the left and an empty folder on the right.
Select a file on the left and press **F5**. The copy appears on the right
and the original stays on the left. **F6** moves the selection instead.

Use **F3** to preview a file or **Ctrl+Shift+P** (**⌘⇧P** on macOS) to keep
the inspector open. **F4** switches between the preview and file information.
Search subfolders with **Ctrl+Shift+F** (**⌘⇧F** on macOS) and combine a
name pattern with a date range, size or text. Press **F5** to copy selected hits.

Before synchronizing, check the arrow and both paths. Start with **Add missing items**
to leave existing files intact. Mirroring can delete files on the destination.

Doppeldecker works with local folders, SFTP, FTP/FTPS, WebDAV and SMB. Each window has its own
tabs and transfer queue. Credentials stay in the system keychain. Saving an
edited server file back to its server requires an explicit action.

- [Search](docs/name-search.md), [preview files](docs/file-preview.md) and [rename in batches](docs/batch-rename.md)
- [Browse ZIP and TAR](docs/archive-read.md), [extract entries](docs/archive-extract.md) and [upload ZIP files](docs/remote-pack.md)
- [File properties and Finder tags](docs/file-properties.md), [settings and sessions](docs/settings-session-diff.md)
- [Synchronize folders](docs/content-sync.md) and [keep previous versions locally](docs/local-sync.md)

The detailed technical guides above are in German.

## Limits and data integrity

The [operation matrix](docs/function-audit.md) describes each provider's actual
scope. Missing protocol guarantees are shown as best effort. SFTP cannot atomically
exclude a concurrent server-side parent-path swap. Plain FTP and FTPS without a
publicly verified certificate identity are supported and visibly labelled.
`ftps://` never silently falls back to plaintext.

On supported local destinations, sync saves previous versions by default.
You can turn this off for a single run.
Ordinary remote sync can permanently replace and remove entries after concrete
confirmation. Sync has no version history and does not replace a backup.
Native metadata profiles apply to sync. Supported classes and omissions depend
on the destination. Ordinary copies have their own metadata scope.
[Sync contract](docs/content-sync.md) · [Metadata scope](docs/forklift-parity.md).

## CLI and development

`doppeldecker-cli` uses the same core, stored profiles and bound execution plans.
`--json` emits JSON Lines. Secrets are not accepted as arguments. The macOS app
offers optional CLI setup without replacing existing commands. Linux packages
and Windows NSIS installers include both programs. [CLI usage](docs/headless-cli.md).

[Linux features, per-user installation and GitHub updates](docs/linux.md) (German).
[Windows 11 ARM64/x64 port, security contract and local build/installer guide](docs/windows.md) (German).

[Development guide](docs/development.md) · [Documentation index](docs/INDEX.md).

[Roadmap](docs/roadmap.md) · [Open tasks](backlog.md) · [Changes](CHANGELOG.md).

## License, support and privacy

[MIT](LICENSE), © 2026 Daniel Müller.

The app packages include [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md) for
components such as Tauri and the patched copy of `smb2`. Linux and Windows packages include Geist and Geist Mono.

[Report an issue](https://github.com/DanielMuellerIR/Doppeldecker/issues) ·
[Legal notice](https://dm0.de/impressum.html) ·
[Privacy](https://dm0.de/datenschutz.html#doppeldecker).

No central account, telemetry or automatic crash reports. Remote file operations
contact the selected servers, update checks contact GitHub, and LAN discovery
looks for advertised services on the local network. Opening a remote file in
an external editor creates a local working copy. Keep passwords and private file
paths out of public issues.
