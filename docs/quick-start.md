# Using Doppeldecker

[Deutsch](schnellstart.md) · [Downloads](../README.md#download) · [Technical guides in German](INDEX.md)

This guide uses Doppeldecker 1.2.0 and sample folders.

On Linux and Windows, click **☰** or press **F10** to open the main menu. Use the arrow keys to navigate and **Esc** to close it. **Shift+F10** still opens the context menu for the selection. On macOS, use the menu bar at the top of the screen.

## Copy between two folders

Open the starting folder on the left and the destination on the right. A colored line under the path marks the active side. **Tab** switches sides when the inspector is closed. With the inspector open, use **Shift+Tab**. **F5** copies the selection across and **F6** moves it. The arrow shows which way the files will go. The status bar shows the selection size and available space on the opposite side when known.

![The active list, the destination and a text preview](../screenshots/overview-en-light.png)

- Hide the sidebar or collapse individual sections to make room. Open the list settings with the sliders button. Choose a row height of 27, 31 or 35 pixels, adjust the font and columns, or switch between relative and absolute dates.
- Use **+** beside **Folder Pairs** to save both locations. A server location still needs its connection profile. Clicking a pair opens both folders without starting a transfer.
- Link navigation to enter matching subfolders together. Missing counterparts stop linked navigation. Compare folders to see differences in the loaded lists. Matching sizes and modification times do not guarantee identical contents. For two local files, use **Compare Checksums**.

## Find and inspect files

Use **Ctrl+F** to filter a list or **Ctrl+Shift+F** to search subfolders. On macOS use **⌘** in place of **Ctrl**. Try `*.txt` with wildcard matching and add a date range and a phrase under the additional filters. Content search checks UTF-8 text files up to 2 MiB. Return to the panes and reopen the last results on either side. Select hits across pages and press F5 to copy them.

Use **F3** for a single preview or keep the **Inspector** open. Its settings let you dock it on either side or below the lists. Drag its edge to resize it. Local previews load automatically unless you turn this off. Reading server contents requires an explicit action.

**F4** switches between **Preview** and **File Information**. Browse files with **↑/↓** and scroll the information with **Page Up/Down**. Expanded sections stay open. Press **Tab** to move through controls and **Return** to activate them. With the inspector open, use **Shift+Tab** from a file list to switch panes.

Local videos start automatically in Preview. Press **K** to pause or resume, **←/→** to jump ten seconds, or **Ctrl+↓/↑** to jump one minute back or forward. Audio, server videos and media in the F3 dialog start on demand.

On either tab, choose **Inspect with Tag Explosion** to read metadata and tables using the optional `tagx` command on macOS and Linux. If preview or inspection requires a full temporary copy over 8 MiB, Doppeldecker shows the size and asks before copying. For local batch renames, try adding the date taken or the artist. Review missing tags before executing.

## Update a NAS from your computer

1. Add an SMB profile under saved connections. Open the computer folder on the left and the NAS folder on the right.
2. Open **Synchronize**. Check the source, destination, server, complete paths and arrow. Changing direction keeps the locations on their respective sides.
3. Start with **Add missing items**. Updating existing files can replace a destination version. Mirroring can also remove files that exist only on the NAS.
4. Filter the preview by effect. These filters only change what you see. To omit files from the run, add exclusion rules and check the new preview. Use content comparison when modification times are unreliable.
5. Prepare the run. Check the destination, replacements, removals and recovery options once more. Permanent operations cannot be undone through Doppeldecker. Cancel if the effects are unexpected.

![Four additions and one update from left to right](../screenshots/sync-en-light.png)

Sync keeps the current state. Maintain a separate backup for version history. Local updates can reuse blocks of large files on compatible file systems. Two-way sync has no fixed source, so check the direction of each conflict resolution.

## Recover and manage space

- **Undo File Actions** shows up to 20 single local renames and moves on the same volume in this window. A changed identity or an occupied original name stops the undo.
- After sync, open **Restore Previous Versions** for the relevant target and backup run. For ordinary deletions check the system trash.
- Check **Transfers** and recovery before retrying an interrupted operation. Some changes may already have taken effect.
- Analyze disk usage to find large local files and folders by logical size. Shared blocks may reduce the space actually recovered. Duplicate search groups files by content. Review the selection before deleting.
- **Settings → Storage Management** shows working copies, transfer remnants, backups and local caches. Changed or locked copies are retained.

## Keyboard reference

| Shortcut | Action |
| --- | --- |
| F1 / Ctrl+Shift+K | Help / Find a command |
| Tab / Ctrl+T | Focus the open inspector or switch panes / New tab |
| Ctrl+J | List settings |
| Ctrl+F / Ctrl+Shift+F | Filter / Search subfolders |
| F2 / F3 | Rename / Preview |
| Ctrl+Shift+P / Ctrl+I | Inspector / Properties |
| F5 / F6 | Copy across / Move across |
| Ctrl+Shift+S | Synchronize |

Right-click the toolbar to customize it. Settings offer four small aircraft for the title bar and an option to hide the mark. The app icon is independent.
