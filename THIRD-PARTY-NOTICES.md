# Third-Party Notices

Diese Datei nennt Drittkomponenten von `doppeldecker`, `doppeldecker-cli` und dem
Metadatenhelfer für macOS und Linux. Sie enthält Lizenz- und Urheberrechtshinweise
für Rust-Abhängigkeiten, die angepasste Kopie von `smb2`, Schriften sowie
Hinweise zu Plattform-Laufzeiten. Der genaue Umfang eines Pakets hängt von
Plattform und Paketformat ab.

Doppeldecker selbst steht unter der MIT-Lizenz, © 2026 Daniel Müller (siehe `LICENSE`).

Das Frontend (`frontend/`) verwendet HTML, CSS, JavaScript und eigene SVG-Glyphen.
Windows und Linux verwenden die mitgelieferten variablen Schriften Geist und
Geist Mono 1.10.0. © 2026 The Geist Project Authors. Bezugsquelle ist das
[Geist-Release 1.10.0](https://github.com/vercel/geist-font/releases/tag/v1.10.0).
Der vollständige Text der SIL Open Font License 1.1 liegt in
[`frontend/fonts/Geist-OFL.txt`](frontend/fonts/Geist-OFL.txt).

Stand 2026-12-27. Die Versionen der Rust-Komponenten beziehen sich auf
[`Cargo.lock`](Cargo.lock) im Quellstand nach Doppeldecker 1.1.1.

## Übersicht der Kernkomponenten

| Komponente | Version | Plattformen | Verwendung | Lizenz |
| --- | --- | --- | --- | --- |
| `smb2` | 0.13.0 | macOS, Linux, Windows | SMB-2/3-Client (vendort und gepatcht in `vendor/smb2/`, siehe `DOPPELDECKER-PATCH.md`) | MIT OR Apache-2.0 |
| `tauri` | 2.11.5 | macOS, Linux, Windows | Desktop-Anwendungsrahmen, IPC, WebView-Einbettung und Paketierung | Apache-2.0 OR MIT |
| `tauri-plugin-updater` | 2.10.1 | macOS, Linux, Windows | Signierte, bestätigte Anwendungs-Updates | Apache-2.0 OR MIT |
| `wry` | 0.55.1 | macOS, Linux, Windows | Plattform-WebView-Anbindung (WKWebView, WebKitGTK, WebView2) | Apache-2.0 OR MIT |
| `tao` | 0.35.3 | macOS, Linux, Windows | Plattform-Fenster- und Ereignisschleife | Apache-2.0 |
| `russh` | 0.62.2 | macOS, Linux, Windows | SSH-Client mit expliziter Hostkey-Prüfung | Apache-2.0 |
| `russh-sftp` | 2.3.0 | macOS, Linux, Windows | SFTP-v3-Streams und Verzeichnisauflistung | Apache-2.0 |
| `suppaftp` | 10.0.0 | macOS, Linux, Windows | FTP- und expliziter FTPS-Client | MIT OR Apache-2.0 |
| `rustls` | 0.23.41 | macOS, Linux, Windows | TLS-1.2/1.3-Implementierung für FTPS, WebDAV und Updates | Apache-2.0 OR ISC OR MIT |
| `rustls-webpki` | 0.103.13 | macOS, Linux, Windows | X.509-Zertifikatsprüfung für TLS | ISC |
| `ring` | 0.17.14 | macOS, Linux, Windows | Kryptografische Primitive für TLS und SSH | Apache-2.0 AND ISC |
| `webpki-roots` | 1.0.8 | macOS, Linux, Windows | Eingebettete öffentliche Vertrauensanker (Mozilla/WebPKI) für FTPS | CDLA-Permissive-2.0 |
| `reqwest` | 0.13.4 | macOS, Linux, Windows | HTTP(S)-Client für WebDAV und Linux-Updateprüfung | MIT OR Apache-2.0 |
| `blake3` | 1.8.5 | macOS, Linux, Windows | Inhaltsprüfung für Kopien, Transfers und Sync | CC0-1.0 OR Apache-2.0 OR Apache-2.0 WITH LLVM-exception |
| `sha2` | 0.10.9 | macOS, Linux, Windows | SHA-256-Prüfsummen und Zertifikatsfingerabdrücke | MIT OR Apache-2.0 |
| `minisign-verify` | 0.2.5 | macOS, Linux, Windows | Prüfung von Minisign-Updatesignaturen | MIT |
| `zeroize` | 1.9.0 | macOS, Linux, Windows | Überschreiben kurzlebiger Geheimnis-Puffer | Apache-2.0 OR MIT |
| `tokio` | 1.52.3 | macOS, Linux, Windows | Asynchrone Laufzeit für Remote-Provider und Desktop-Aufgaben | MIT |
| `serde` | 1.0.228 | macOS, Linux, Windows | Serialisierung von Konfigurationen, Journalen und IPC-Strukturen | MIT OR Apache-2.0 |
| `serde_json` | 1.0.150 | macOS, Linux, Windows | JSON-Serialisierung für IPC, Journale und CLI-JSONL | MIT OR Apache-2.0 |
| `flate2` | 1.1.9 | macOS, Linux, Windows | Deflate-/Gzip-Kompression für Archive (Rust-Backend) | MIT OR Apache-2.0 |
| `tar` | 0.4.46 | macOS, Linux, Windows | Lesen von TAR-, TAR.GZ- und TGZ-Archiven | MIT OR Apache-2.0 |
| `zip` | 4.6.1 | macOS, Linux, Windows | Erzeugen von ZIP-Archiven | MIT |
| `rawzip` | 0.5.2 | macOS, Linux, Windows | Begrenztes Lesen von ZIP-Archiven mit rohen Namen | MIT |
| `quick-xml` | 0.41.0 | macOS, Linux, Windows | Strikte Auswertung von WebDAV-Multi-Status-Antworten | MIT |
| `url` | 2.5.8 | macOS, Linux, Windows | Kanonische URL-Verarbeitung | MIT OR Apache-2.0 |
| `percent-encoding` | 2.3.2 | macOS, Linux, Windows | Bytegenaue Pfadsegment-Kodierung für WebDAV | MIT OR Apache-2.0 |
| `httpdate` | 1.0.3 | macOS, Linux, Windows | RFC-konforme HTTP-Datumsanalyse | MIT OR Apache-2.0 |
| `time` | 0.3.53 | macOS, Linux, Windows | RFC-3339-Zeitstempelverarbeitung | MIT OR Apache-2.0 |
| `unicode-normalization` | 0.1.25 | macOS, Linux, Windows | Konservative Unicode-NFC-Namensnormalisierung | MIT OR Apache-2.0 |
| `plist` | 1.10.0 | macOS, Linux, Windows | Lesen von Finder-Seitenleisten-Favoriten (Apple Property List) | MIT |
| `filetime` | 0.2.29 | macOS, Linux, Windows | Plattformübergreifendes Setzen von Dateizeitstempeln | MIT/Apache-2.0 |
| `socket2` | 0.6.4 | macOS, Linux, Windows | Low-Level-Sockets für mDNS/LAN-Suche | MIT OR Apache-2.0 |
| `getrandom` | 0.3.4 | macOS, Linux, Windows | Kryptografische Zufallszahlen des Betriebssystems | MIT OR Apache-2.0 |
| `base64` | 0.22.1 | macOS, Linux, Windows | Base64-Kodierung für Desktop-IPC und Schlüssel | MIT OR Apache-2.0 |
| `keyring` | 4.1.4 | macOS, Linux, Windows | Speicherung von Serverpasswörtern im Systemschlüsselbund | MIT OR Apache-2.0 |
| `clap` | 4.6.1 | macOS, Linux, Windows | Kommandozeilenparser für `doppeldecker-cli` | MIT OR Apache-2.0 |
| `ctrlc` | 3.5.2 | macOS, Linux, Windows | Abbruchsignal-Behandlung in `doppeldecker-cli` | MIT/Apache-2.0 |
| `rustix` | 1.1.4 | macOS, Linux | Descriptor-relative Unix-Dateisystemaufrufe (`openat`/`renameat`/`unlinkat`) | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT |
| `libc` | 0.2.186 | macOS, Linux, Windows | C-Systemaufruf-Bindings für macOS und Linux | MIT OR Apache-2.0 |
| `objc2` | 0.6.4 | macOS | Objective-C-Laufzeit- und AppKit-/Foundation-/CoreServices-Bindings | MIT |
| `gtk` | 0.18.2 | Linux | GTK-3-Bindings für Linux-Desktopdialoge und Zwischenablage | MIT |
| `tempfile` | 3.27.0 | macOS, Linux, Windows | Sichere temporäre Dateien (u. a. Linux-Adminhelfer und Updater) | MIT OR Apache-2.0 |
| `windows` | 0.61.3 | Windows | Windows-COM- und WIC-/Shell-Bindings | MIT OR Apache-2.0 |
| `windows-sys` | 0.59.0 | Windows | Windows-Win32-/NTFS-/CredUI-Bindings | MIT OR Apache-2.0 |
| `webview2-com` | 0.38.2 | Windows | WebView2-COM-Schnittstelle unter Windows | MIT |
| `png` | 0.17.16 | Windows | PNG-Kodierung für native Dateisymbole und Fenstericons | MIT OR Apache-2.0 |

## Plattform-Laufzeiten und Paketbestandteile

- **macOS (`Doppeldecker.app` / DMG):** Linkt dynamisch gegen Apple-Systemframeworks (WebKit/WKWebView, AppKit, Foundation, CoreFoundation, CoreServices, Security, ServiceManagement). Diese sind Bestandteil von macOS und werden nicht im Bundle ausgeliefert.
- **Linux DEB:** Deklariert `libwebkit2gtk-4.1-0` und `libgtk-3-0` als Systempaketabhängigkeiten; die Bibliotheken stammen vom Zielsystem.
- **Linux AppImage:** Neben Doppeldeckers Rust-Binaries bündelt `linuxdeploy-plugin-gtk` unveränderte dynamische Laufzeitbibliotheken des Ubuntu-24.04-LTS-Buildhosts (insbesondere WebKitGTK 4.1, GTK 3, GStreamer 1.0 und GIO-TLS-Module unter ihren jeweiligen Upstream-Lizenzen, darunter LGPL-2.1+, MIT, BSD und Apache-2.0). Diese gemeinsam genutzten Bibliotheken lassen sich im entpackten AppImage (`--appimage-extract`) austauschen; die Pakete und Quellen der Build-Distribution lassen sich über das Ubuntu-Paketarchiv (<https://packages.ubuntu.com/noble/> und <https://archive.ubuntu.com/ubuntu/pool/>) zuordnen. Der Wayland-Client (`libwayland-client`) kommt vom Zielsystem. Der signierte Paketnachweis `<AppImage-Dateiname>.attestation.json` enthält unter `shared_libraries` die exakten relativen Pfade der im jeweiligen AppImage enthaltenen `.so`-Bibliotheken und ihrer internen Links. Der Prüfer liest die Liste aus dem entpackten AppImage und bindet sie mit der Prüfsumme an die veröffentlichte Datei.
- **Windows NSIS (`arm64` / `x64`):** Verwendet den Tauri-NSIS-Installer (NSIS steht unter der zlib/libpng-Lizenz) sowie die Microsoft-WebView2-Systemkomponente (auf Windows 11 vorinstalliert; falls sie fehlt, lädt der Installer den offiziellen Microsoft Evergreen WebView2 Bootstrapper herunter).

---

## smb2 (vendort und gepatcht)

- **Version:** 0.13.0 (lokal vendort unter `vendor/smb2/`)
- **Lizenz:** MIT OR Apache-2.0
- **Quelle:** https://github.com/vdavid/smb2
- **Änderungen durch Doppeldecker:** Gezielter SMB-3.1.1-Verschlüsselungs- und Lebenszyklus-Patch, vollständig dokumentiert in `vendor/smb2/DOPPELDECKER-PATCH.md`. Die Upstream-Lizenzen bleiben unverändert in `vendor/smb2/LICENSE-MIT` und `vendor/smb2/LICENSE-APACHE`.

```text
MIT License

Copyright (c) 2025-2026 David Veszelovszki

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

---

## ring (0.17.14)

- **Lizenz:** Apache-2.0 AND ISC (einschließlich BoringSSL- und ISC-Hinweisen gemäß den folgenden Originaldateien aus dem Crate-Archiv)
- **Quelle:** https://github.com/briansmith/ring

### `LICENSE`

```text
*ring* uses an "ISC" license, like BoringSSL used to use, for new code
files. See LICENSE-other-bits for the text of that license.

See LICENSE-BoringSSL for code that was sourced from BoringSSL under the
Apache 2.0 license. Some code that was sourced from BoringSSL under the ISC
license. In each case, the license info is at the top of the file.

See src/polyfill/once_cell/LICENSE-APACHE and src/polyfill/once_cell/LICENSE-MIT
for the license to code that was sourced from the once_cell project.
```

### `LICENSE-other-bits`

```text
Copyright 2015-2025 Brian Smith.

Permission to use, copy, modify, and/or distribute this software for any
purpose with or without fee is hereby granted, provided that the above
copyright notice and this permission notice appear in all copies.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR ANY
SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN ACTION
OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF OR IN
CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.
```

### `LICENSE-BoringSSL`

```text
Apache License
                           Version 2.0, January 2004
                        http://www.apache.org/licenses/

   TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION

   1. Definitions.

      "License" shall mean the terms and conditions for use, reproduction,
      and distribution as defined by Sections 1 through 9 of this document.

      "Licensor" shall mean the copyright owner or entity authorized by
      the copyright owner that is granting the License.

      "Legal Entity" shall mean the union of the acting entity and all
      other entities that control, are controlled by, or are under common
      control with that entity. For the purposes of this definition,
      "control" means (i) the power, direct or indirect, to cause the
      direction or management of such entity, whether by contract or
      otherwise, or (ii) ownership of fifty percent (50%) or more of the
      outstanding shares, or (iii) beneficial ownership of such entity.

      "You" (or "Your") shall mean an individual or Legal Entity
      exercising permissions granted by this License.

      "Source" form shall mean the preferred form for making modifications,
      including but not limited to software source code, documentation
      source, and configuration files.

      "Object" form shall mean any form resulting from mechanical
      transformation or translation of a Source form, including but
      not limited to compiled object code, generated documentation,
      and conversions to other media types.

      "Work" shall mean the work of authorship, whether in Source or
      Object form, made available under the License, as indicated by a
      copyright notice that is included in or attached to the work
      (an example is provided in the Appendix below).

      "Derivative Works" shall mean any work, whether in Source or Object
      form, that is based on (or derived from) the Work and for which the
      editorial revisions, annotations, elaborations, or other modifications
      represent, as a whole, an original work of authorship. For the purposes
      of this License, Derivative Works shall not include works that remain
      separable from, or merely link (or bind by name) to the interfaces of,
      the Work and Derivative Works thereof.

      "Contribution" shall mean any work of authorship, including
      the original version of the Work and any modifications or additions
      to that Work or Derivative Works thereof, that is intentionally
      submitted to Licensor for inclusion in the Work by the copyright owner
      or by an individual or Legal Entity authorized to submit on behalf of
      the copyright owner. For the purposes of this definition, "submitted"
      means any form of electronic, verbal, or written communication sent
      to the Licensor or its representatives, including but not limited to
      communication on electronic mailing lists, source code control systems,
      and issue tracking systems that are managed by, or on behalf of, the
      Licensor for the purpose of discussing and improving the Work, but
      excluding communication that is conspicuously marked or otherwise
      designated in writing by the copyright owner as "Not a Contribution."

      "Contributor" shall mean Licensor and any individual or Legal Entity
      on behalf of whom a Contribution has been received by Licensor and
      subsequently incorporated within the Work.

   2. Grant of Copyright License. Subject to the terms and conditions of
      this License, each Contributor hereby grants to You a perpetual,
      worldwide, non-exclusive, no-charge, royalty-free, irrevocable
      copyright license to reproduce, prepare Derivative Works of,
      publicly display, publicly perform, sublicense, and distribute the
      Work and such Derivative Works in Source or Object form.

   3. Grant of Patent License. Subject to the terms and conditions of
      this License, each Contributor hereby grants to You a perpetual,
      worldwide, non-exclusive, no-charge, royalty-free, irrevocable
      (except as stated in this section) patent license to make, have made,
      use, offer to sell, sell, import, and otherwise transfer the Work,
      where such license applies only to those patent claims licensable
      by such Contributor that are necessarily infringed by their
      Contribution(s) alone or by combination of their Contribution(s)
      with the Work to which such Contribution(s) was submitted. If You
      institute patent litigation against any entity (including a
      cross-claim or counterclaim in a lawsuit) alleging that the Work
      or a Contribution incorporated within the Work constitutes direct
      or contributory patent infringement, then any patent licenses
      granted to You under this License for that Work shall terminate
      as of the date such litigation is filed.

   4. Redistribution. You may reproduce and distribute copies of the
      Work or Derivative Works thereof in any medium, with or without
      modifications, and in Source or Object form, provided that You
      meet the following conditions:

      (a) You must give any other recipients of the Work or
          Derivative Works a copy of this License; and

      (b) You must cause any modified files to carry prominent notices
          stating that You changed the files; and

      (c) You must retain, in the Source form of any Derivative Works
          that You distribute, all copyright, patent, trademark, and
          attribution notices from the Source form of the Work,
          excluding those notices that do not pertain to any part of
          the Derivative Works; and

      (d) If the Work includes a "NOTICE" text file as part of its
          distribution, then any Derivative Works that You distribute must
          include a readable copy of the attribution notices contained
          within such NOTICE file, excluding those notices that do not
          pertain to any part of the Derivative Works, in at least one
          of the following places: within a NOTICE text file distributed
          as part of the Derivative Works; within the Source form or
          documentation, if provided along with the Derivative Works; or,
          within a display generated by the Derivative Works, if and
          wherever such third-party notices normally appear. The contents
          of the NOTICE file are for informational purposes only and
          do not modify the License. You may add Your own attribution
          notices within Derivative Works that You distribute, alongside
          or as an addendum to the NOTICE text from the Work, provided
          that such additional attribution notices cannot be construed
          as modifying the License.

      You may add Your own copyright statement to Your modifications and
      may provide additional or different license terms and conditions
      for use, reproduction, or distribution of Your modifications, or
      for any such Derivative Works as a whole, provided Your use,
      reproduction, and distribution of the Work otherwise complies with
      the conditions stated in this License.

   5. Submission of Contributions. Unless You explicitly state otherwise,
      any Contribution intentionally submitted for inclusion in the Work
      by You to the Licensor shall be under the terms and conditions of
      this License, without any additional terms or conditions.
      Notwithstanding the above, nothing herein shall supersede or modify
      the terms of any separate license agreement you may have executed
      with Licensor regarding such Contributions.

   6. Trademarks. This License does not grant permission to use the trade
      names, trademarks, service marks, or product names of the Licensor,
      except as required for reasonable and customary use in describing the
      origin of the Work and reproducing the content of the NOTICE file.

   7. Disclaimer of Warranty. Unless required by applicable law or
      agreed to in writing, Licensor provides the Work (and each
      Contributor provides its Contributions) on an "AS IS" BASIS,
      WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or
      implied, including, without limitation, any warranties or conditions
      of TITLE, NON-INFRINGEMENT, MERCHANTABILITY, or FITNESS FOR A
      PARTICULAR PURPOSE. You are solely responsible for determining the
      appropriateness of using or redistributing the Work and assume any
      risks associated with Your exercise of permissions under this License.

   8. Limitation of Liability. In no event and under no legal theory,
      whether in tort (including negligence), contract, or otherwise,
      unless required by applicable law (such as deliberate and grossly
      negligent acts) or agreed to in writing, shall any Contributor be
      liable to You for damages, including any direct, indirect, special,
      incidental, or consequential damages of any character arising as a
      result of this License or out of the use or inability to use the
      Work (including but not limited to damages for loss of goodwill,
      work stoppage, computer failure or malfunction, or any and all
      other commercial damages or losses), even if such Contributor
      has been advised of the possibility of such damages.

   9. Accepting Warranty or Additional Liability. While redistributing
      the Work or Derivative Works thereof, You may choose to offer,
      and charge a fee for, acceptance of support, warranty, indemnity,
      or other liability obligations and/or rights consistent with this
      License. However, in accepting such obligations, You may act only
      on Your own behalf and on Your sole responsibility, not on behalf
      of any other Contributor, and only if You agree to indemnify,
      defend, and hold each Contributor harmless for any liability
      incurred by, or claims asserted against, such Contributor by reason
      of your accepting any such warranty or additional liability.

   END OF TERMS AND CONDITIONS

   APPENDIX: How to apply the Apache License to your work.

      To apply the Apache License to your work, attach the following
      boilerplate notice, with the fields enclosed by brackets "[]"
      replaced with your own identifying information. (Don't include
      the brackets!)  The text should be enclosed in the appropriate
      comment syntax for the file format. We also recommend that a
      file or class name and description of purpose be included on the
      same "printed page" as the copyright notice for easier
      identification within third-party archives.

   Copyright [yyyy] [name of copyright owner]

   Licensed under the Apache License, Version 2.0 (the "License");
   you may not use this file except in compliance with the License.
   You may obtain a copy of the License at

       http://www.apache.org/licenses/LICENSE-2.0

   Unless required by applicable law or agreed to in writing, software
   distributed under the License is distributed on an "AS IS" BASIS,
   WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
   See the License for the specific language governing permissions and
   limitations under the License.


Licenses for support code
-------------------------

Parts of the TLS test suite are under the Go license. This code is not included
in BoringSSL (i.e. libcrypto and libssl) when compiled, however, so
distributing code linked against BoringSSL does not trigger this license:

Copyright (c) 2009 The Go Authors. All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are
met:

   * Redistributions of source code must retain the above copyright
notice, this list of conditions and the following disclaimer.
   * Redistributions in binary form must reproduce the above
copyright notice, this list of conditions and the following disclaimer
in the documentation and/or other materials provided with the
distribution.
   * Neither the name of Google Inc. nor the names of its
contributors may be used to endorse or promote products derived from
this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
"AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.


BoringSSL uses the Chromium test infrastructure to run a continuous build,
trybots etc. The scripts which manage this, and the script for generating build
metadata, are under the Chromium license. Distributing code linked against
BoringSSL does not trigger this license.

Copyright 2015 The Chromium Authors. All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are
met:

   * Redistributions of source code must retain the above copyright
notice, this list of conditions and the following disclaimer.
   * Redistributions in binary form must reproduce the above
copyright notice, this list of conditions and the following disclaimer
in the documentation and/or other materials provided with the
distribution.
   * Neither the name of Google Inc. nor the names of its
contributors may be used to endorse or promote products derived from
this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
"AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

---

## webpki-roots (1.0.8)

- **Lizenz:** CDLA-Permissive-2.0
- **Quelle:** https://github.com/rustls/webpki-roots

```text
# Community Data License Agreement - Permissive - Version 2.0

This is the Community Data License Agreement - Permissive, Version
2.0 (the "agreement"). Data Provider(s) and Data Recipient(s) agree
as follows:

## 1. Provision of the Data

1.1. A Data Recipient may use, modify, and share the Data made
available by Data Provider(s) under this agreement if that Data
Recipient follows the terms of this agreement.

1.2. This agreement does not impose any restriction on a Data
Recipient's use, modification, or sharing of any portions of the
Data that are in the public domain or that may be used, modified,
or shared under any other legal exception or limitation.

## 2. Conditions for Sharing Data

2.1. A Data Recipient may share Data, with or without modifications, so
long as the Data Recipient makes available the text of this agreement
with the shared Data.

## 3. No Restrictions on Results

3.1. This agreement does not impose any restriction or obligations
with respect to the use, modification, or sharing of Results.

## 4. No Warranty; Limitation of Liability

4.1. All Data Recipients receive the Data subject to the following
terms:

THE DATA IS PROVIDED ON AN "AS IS" BASIS, WITHOUT REPRESENTATIONS,
WARRANTIES OR CONDITIONS OF ANY KIND, EITHER EXPRESS OR IMPLIED
INCLUDING, WITHOUT LIMITATION, ANY WARRANTIES OR CONDITIONS OF TITLE,
NON-INFRINGEMENT, MERCHANTABILITY OR FITNESS FOR A PARTICULAR PURPOSE.

NO DATA PROVIDER SHALL HAVE ANY LIABILITY FOR ANY DIRECT, INDIRECT,
INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING
WITHOUT LIMITATION LOST PROFITS), HOWEVER CAUSED AND ON ANY THEORY OF
LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING
NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE DATA OR RESULTS,
EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGES.

## 5. Definitions

5.1. "Data" means the material received by a Data Recipient under
this agreement.

5.2. "Data Provider" means any person who is the source of Data
provided under this agreement and in reliance on a Data Recipient's
agreement to its terms.

5.3. "Data Recipient" means any person who receives Data directly
or indirectly from a Data Provider and agrees to the terms of this
agreement.

5.4. "Results" means any outcome obtained by computational analysis
of Data, including for example machine learning models and models'
insights.
```

---

## MPL-2.0-Komponenten

Die folgenden transitiven Laufzeit-Crates stehen unter der Mozilla Public License 2.0 (MPL-2.0).
Sie werden unverändert aus den jeweiligen Upstream-Quellen gelinkt; der vollständige Quellcode
der exakten gesperrten Versionen ist über crates.io und die genannten Repositories frei zugänglich:

- `cssparser` 0.36.0 (macOS, Linux, Windows) — https://github.com/servo/rust-cssparser
- `dtoa-short` 0.3.5 (macOS, Linux, Windows) — https://github.com/upsuper/dtoa-short
- `option-ext` 0.2.0 (macOS, Linux, Windows) — https://github.com/soc/option-ext
- `selectors` 0.36.1 (macOS, Linux, Windows) — https://github.com/servo/stylo

```text
Mozilla Public License Version 2.0
==================================

1. Definitions
--------------

1.1. "Contributor"
    means each individual or legal entity that creates, contributes to
    the creation of, or owns Covered Software.

1.2. "Contributor Version"
    means the combination of the Contributions of others (if any) used
    by a Contributor and that particular Contributor's Contribution.

1.3. "Contribution"
    means Covered Software of a particular Contributor.

1.4. "Covered Software"
    means Source Code Form to which the initial Contributor has attached
    the notice in Exhibit A, the Executable Form of such Source Code
    Form, and Modifications of such Source Code Form, in each case
    including portions thereof.

1.5. "Incompatible With Secondary Licenses"
    means

    (a) that the initial Contributor has attached the notice described
        in Exhibit B to the Covered Software; or

    (b) that the Covered Software was made available under the terms of
        version 1.1 or earlier of the License, but not also under the
        terms of a Secondary License.

1.6. "Executable Form"
    means any form of the work other than Source Code Form.

1.7. "Larger Work"
    means a work that combines Covered Software with other material, in 
    a separate file or files, that is not Covered Software.

1.8. "License"
    means this document.

1.9. "Licensable"
    means having the right to grant, to the maximum extent possible,
    whether at the time of the initial grant or subsequently, any and
    all of the rights conveyed by this License.

1.10. "Modifications"
    means any of the following:

    (a) any file in Source Code Form that results from an addition to,
        deletion from, or modification of the contents of Covered
        Software; or

    (b) any new file in Source Code Form that contains any Covered
        Software.

1.11. "Patent Claims" of a Contributor
    means any patent claim(s), including without limitation, method,
    process, and apparatus claims, in any patent Licensable by such
    Contributor that would be infringed, but for the grant of the
    License, by the making, using, selling, offering for sale, having
    made, import, or transfer of either its Contributions or its
    Contributor Version.

1.12. "Secondary License"
    means either the GNU General Public License, Version 2.0, the GNU
    Lesser General Public License, Version 2.1, the GNU Affero General
    Public License, Version 3.0, or any later versions of those
    licenses.

1.13. "Source Code Form"
    means the form of the work preferred for making modifications.

1.14. "You" (or "Your")
    means an individual or a legal entity exercising rights under this
    License. For legal entities, "You" includes any entity that
    controls, is controlled by, or is under common control with You. For
    purposes of this definition, "control" means (a) the power, direct
    or indirect, to cause the direction or management of such entity,
    whether by contract or otherwise, or (b) ownership of more than
    fifty percent (50%) of the outstanding shares or beneficial
    ownership of such entity.

2. License Grants and Conditions
--------------------------------

2.1. Grants

Each Contributor hereby grants You a world-wide, royalty-free,
non-exclusive license:

(a) under intellectual property rights (other than patent or trademark)
    Licensable by such Contributor to use, reproduce, make available,
    modify, display, perform, distribute, and otherwise exploit its
    Contributions, either on an unmodified basis, with Modifications, or
    as part of a Larger Work; and

(b) under Patent Claims of such Contributor to make, use, sell, offer
    for sale, have made, import, and otherwise transfer either its
    Contributions or its Contributor Version.

2.2. Effective Date

The licenses granted in Section 2.1 with respect to any Contribution
become effective for each Contribution on the date the Contributor first
distributes such Contribution.

2.3. Limitations on Grant Scope

The licenses granted in this Section 2 are the only rights granted under
this License. No additional rights or licenses will be implied from the
distribution or licensing of Covered Software under this License.
Notwithstanding Section 2.1(b) above, no patent license is granted by a
Contributor:

(a) for any code that a Contributor has removed from Covered Software;
    or

(b) for infringements caused by: (i) Your and any other third party's
    modifications of Covered Software, or (ii) the combination of its
    Contributions with other software (except as part of its Contributor
    Version); or

(c) under Patent Claims infringed by Covered Software in the absence of
    its Contributions.

This License does not grant any rights in the trademarks, service marks,
or logos of any Contributor (except as may be necessary to comply with
the notice requirements in Section 3.4).

2.4. Subsequent Licenses

No Contributor makes additional grants as a result of Your choice to
distribute the Covered Software under a subsequent version of this
License (see Section 10.2) or under the terms of a Secondary License (if
permitted under the terms of Section 3.3).

2.5. Representation

Each Contributor represents that the Contributor believes its
Contributions are its original creation(s) or it has sufficient rights
to grant the rights to its Contributions conveyed by this License.

2.6. Fair Use

This License is not intended to limit any rights You have under
applicable copyright doctrines of fair use, fair dealing, or other
equivalents.

2.7. Conditions

Sections 3.1, 3.2, 3.3, and 3.4 are conditions of the licenses granted
in Section 2.1.

3. Responsibilities
-------------------

3.1. Distribution of Source Form

All distribution of Covered Software in Source Code Form, including any
Modifications that You create or to which You contribute, must be under
the terms of this License. You must inform recipients that the Source
Code Form of the Covered Software is governed by the terms of this
License, and how they can obtain a copy of this License. You may not
attempt to alter or restrict the recipients' rights in the Source Code
Form.

3.2. Distribution of Executable Form

If You distribute Covered Software in Executable Form then:

(a) such Covered Software must also be made available in Source Code
    Form, as described in Section 3.1, and You must inform recipients of
    the Executable Form how they can obtain a copy of such Source Code
    Form by reasonable means in a timely manner, at a charge no more
    than the cost of distribution to the recipient; and

(b) You may distribute such Executable Form under the terms of this
    License, or sublicense it under different terms, provided that the
    license for the Executable Form does not attempt to limit or alter
    the recipients' rights in the Source Code Form under this License.

3.3. Distribution of a Larger Work

You may create and distribute a Larger Work under terms of Your choice,
provided that You also comply with the requirements of this License for
the Covered Software. If the Larger Work is a combination of Covered
Software with a work governed by one or more Secondary Licenses, and the
Covered Software is not Incompatible With Secondary Licenses, this
License permits You to additionally distribute such Covered Software
under the terms of such Secondary License(s), so that the recipient of
the Larger Work may, at their option, further distribute the Covered
Software under the terms of either this License or such Secondary
License(s).

3.4. Notices

You may not remove or alter the substance of any license notices
(including copyright notices, patent notices, disclaimers of warranty,
or limitations of liability) contained within the Source Code Form of
the Covered Software, except that You may alter any license notices to
the extent required to remedy known factual inaccuracies.

3.5. Application of Additional Terms

You may choose to offer, and to charge a fee for, warranty, support,
indemnity or liability obligations to one or more recipients of Covered
Software. However, You may do so only on Your own behalf, and not on
behalf of any Contributor. You must make it absolutely clear that any
such warranty, support, indemnity, or liability obligation is offered by
You alone, and You hereby agree to indemnify every Contributor for any
liability incurred by such Contributor as a result of warranty, support,
indemnity or liability terms You offer. You may include additional
disclaimers of warranty and limitations of liability specific to any
jurisdiction.

4. Inability to Comply Due to Statute or Regulation
---------------------------------------------------

If it is impossible for You to comply with any of the terms of this
License with respect to some or all of the Covered Software due to
statute, judicial order, or regulation then You must: (a) comply with
the terms of this License to the maximum extent possible; and (b)
describe the limitations and the code they affect. Such description must
be placed in a text file included with all distributions of the Covered
Software under this License. Except to the extent prohibited by statute
or regulation, such description must be sufficiently detailed for a
recipient of ordinary skill to be able to understand it.

5. Termination
--------------

5.1. The rights granted under this License will terminate automatically
if You fail to comply with any of its terms. However, if You become
compliant, then the rights granted under this License from a particular
Contributor are reinstated (a) provisionally, unless and until such
Contributor explicitly and finally terminates Your grants, and (b) on an
ongoing basis, if such Contributor fails to notify You of the
non-compliance by some reasonable means prior to 60 days after You have
come back into compliance. Moreover, Your grants from a particular
Contributor are reinstated on an ongoing basis if such Contributor
notifies You of the non-compliance by some reasonable means, this is the
first time You have received notice of non-compliance with this License
from such Contributor, and You become compliant prior to 30 days after
Your receipt of the notice.

5.2. If You initiate litigation against any entity by asserting a patent
infringement claim (excluding declaratory judgment actions,
counter-claims, and cross-claims) alleging that a Contributor Version
directly or indirectly infringes any patent, then the rights granted to
You by any and all Contributors for the Covered Software under Section
2.1 of this License shall terminate.

5.3. In the event of termination under Sections 5.1 or 5.2 above, all
end user license agreements (excluding distributors and resellers) which
have been validly granted by You or Your distributors under this License
prior to termination shall survive termination.

************************************************************************
*                                                                      *
*  6. Disclaimer of Warranty                                           *
*  -------------------------                                           *
*                                                                      *
*  Covered Software is provided under this License on an "as is"       *
*  basis, without warranty of any kind, either expressed, implied, or  *
*  statutory, including, without limitation, warranties that the       *
*  Covered Software is free of defects, merchantable, fit for a        *
*  particular purpose or non-infringing. The entire risk as to the     *
*  quality and performance of the Covered Software is with You.        *
*  Should any Covered Software prove defective in any respect, You     *
*  (not any Contributor) assume the cost of any necessary servicing,   *
*  repair, or correction. This disclaimer of warranty constitutes an   *
*  essential part of this License. No use of any Covered Software is   *
*  authorized under this License except under this disclaimer.         *
*                                                                      *
************************************************************************

************************************************************************
*                                                                      *
*  7. Limitation of Liability                                          *
*  --------------------------                                          *
*                                                                      *
*  Under no circumstances and under no legal theory, whether tort      *
*  (including negligence), contract, or otherwise, shall any           *
*  Contributor, or anyone who distributes Covered Software as          *
*  permitted above, be liable to You for any direct, indirect,         *
*  special, incidental, or consequential damages of any character      *
*  including, without limitation, damages for lost profits, loss of    *
*  goodwill, work stoppage, computer failure or malfunction, or any    *
*  and all other commercial damages or losses, even if such party      *
*  shall have been informed of the possibility of such damages. This   *
*  limitation of liability shall not apply to liability for death or   *
*  personal injury resulting from such party's negligence to the       *
*  extent applicable law prohibits such limitation. Some               *
*  jurisdictions do not allow the exclusion or limitation of           *
*  incidental or consequential damages, so this exclusion and          *
*  limitation may not apply to You.                                    *
*                                                                      *
************************************************************************

8. Litigation
-------------

Any litigation relating to this License may be brought only in the
courts of a jurisdiction where the defendant maintains its principal
place of business and such litigation shall be governed by laws of that
jurisdiction, without reference to its conflict-of-law provisions.
Nothing in this Section shall prevent a party's ability to bring
cross-claims or counter-claims.

9. Miscellaneous
----------------

This License represents the complete agreement concerning the subject
matter hereof. If any provision of this License is held to be
unenforceable, such provision shall be reformed only to the extent
necessary to make it enforceable. Any law or regulation which provides
that the language of a contract shall be construed against the drafter
shall not be used to construe this License against a Contributor.

10. Versions of the License
---------------------------

10.1. New Versions

Mozilla Foundation is the license steward. Except as provided in Section
10.3, no one other than the license steward has the right to modify or
publish new versions of this License. Each version will be given a
distinguishing version number.

10.2. Effect of New Versions

You may distribute the Covered Software under the terms of the version
of the License under which You originally received the Covered Software,
or under the terms of any subsequent version published by the license
steward.

10.3. Modified Versions

If you create software not governed by this License, and you want to
create a new license for such software, you may create and use a
modified version of this License if you rename the license and remove
any references to the name of the license steward (except to note that
such modified license differs from this License).

10.4. Distributing Source Code Form that is Incompatible With Secondary
Licenses

If You choose to distribute Source Code Form that is Incompatible With
Secondary Licenses under the terms of this version of the License, the
notice described in Exhibit B of this License must be attached.

Exhibit A - Source Code Form License Notice
-------------------------------------------

  This Source Code Form is subject to the terms of the Mozilla Public
  License, v. 2.0. If a copy of the MPL was not distributed with this
  file, You can obtain one at https://mozilla.org/MPL/2.0/.

If it is not possible or desirable to put the notice in a particular
file, then You may include the notice in a location (such as a LICENSE
file in a relevant directory) where a recipient would be likely to look
for such a notice.

You may add additional accurate notices of copyright ownership.

Exhibit B - "Incompatible With Secondary Licenses" Notice
---------------------------------------------------------

  This Source Code Form is "Incompatible With Secondary Licenses", as
  defined by the Mozilla Public License, v. 2.0.
```

---

## Unicode-3.0-Komponenten (ICU4X und unicode-ident)

- `icu_collections` 2.2.0 (macOS, Linux, Windows, Unicode-3.0) — https://github.com/unicode-org/icu4x
- `icu_locale_core` 2.2.0 (macOS, Linux, Windows, Unicode-3.0) — https://github.com/unicode-org/icu4x
- `icu_normalizer` 2.2.0 (macOS, Linux, Windows, Unicode-3.0) — https://github.com/unicode-org/icu4x
- `icu_normalizer_data` 2.2.0 (macOS, Linux, Windows, Unicode-3.0) — https://github.com/unicode-org/icu4x
- `icu_properties` 2.2.0 (macOS, Linux, Windows, Unicode-3.0) — https://github.com/unicode-org/icu4x
- `icu_properties_data` 2.2.0 (macOS, Linux, Windows, Unicode-3.0) — https://github.com/unicode-org/icu4x
- `icu_provider` 2.2.0 (macOS, Linux, Windows, Unicode-3.0) — https://github.com/unicode-org/icu4x
- `litemap` 0.8.2 (macOS, Linux, Windows, Unicode-3.0) — https://github.com/unicode-org/icu4x
- `potential_utf` 0.1.5 (macOS, Linux, Windows, Unicode-3.0) — https://github.com/unicode-org/icu4x
- `tinystr` 0.8.3 (macOS, Linux, Windows, Unicode-3.0) — https://github.com/unicode-org/icu4x
- `unicode-ident` 1.0.24 (macOS, Linux, Windows, (MIT OR Apache-2.0) AND Unicode-3.0) — https://github.com/dtolnay/unicode-ident
- `writeable` 0.6.3 (macOS, Linux, Windows, Unicode-3.0) — https://github.com/unicode-org/icu4x
- `yoke` 0.8.3 (macOS, Linux, Windows, Unicode-3.0) — https://github.com/unicode-org/icu4x
- `zerofrom` 0.1.8 (macOS, Linux, Windows, Unicode-3.0) — https://github.com/unicode-org/icu4x
- `zerotrie` 0.2.4 (macOS, Linux, Windows, Unicode-3.0) — https://github.com/unicode-org/icu4x
- `zerovec` 0.11.6 (macOS, Linux, Windows, Unicode-3.0) — https://github.com/unicode-org/icu4x

```text
UNICODE LICENSE V3

COPYRIGHT AND PERMISSION NOTICE

Copyright © 2020-2024 Unicode, Inc.

NOTICE TO USER: Carefully read the following legal agreement. BY
DOWNLOADING, INSTALLING, COPYING OR OTHERWISE USING DATA FILES, AND/OR
SOFTWARE, YOU UNEQUIVOCALLY ACCEPT, AND AGREE TO BE BOUND BY, ALL OF THE
TERMS AND CONDITIONS OF THIS AGREEMENT. IF YOU DO NOT AGREE, DO NOT
DOWNLOAD, INSTALL, COPY, DISTRIBUTE OR USE THE DATA FILES OR SOFTWARE.

Permission is hereby granted, free of charge, to any person obtaining a
copy of data files and any associated documentation (the "Data Files") or
software and any associated documentation (the "Software") to deal in the
Data Files or Software without restriction, including without limitation
the rights to use, copy, modify, merge, publish, distribute, and/or sell
copies of the Data Files or Software, and to permit persons to whom the
Data Files or Software are furnished to do so, provided that either (a)
this copyright and permission notice appear with all copies of the Data
Files or Software, or (b) this copyright and permission notice appear in
associated Documentation.

THE DATA FILES AND SOFTWARE ARE PROVIDED "AS IS", WITHOUT WARRANTY OF ANY
KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT OF
THIRD PARTY RIGHTS.

IN NO EVENT SHALL THE COPYRIGHT HOLDER OR HOLDERS INCLUDED IN THIS NOTICE
BE LIABLE FOR ANY CLAIM, OR ANY SPECIAL INDIRECT OR CONSEQUENTIAL DAMAGES,
OR ANY DAMAGES WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS,
WHETHER IN AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION,
ARISING OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THE DATA
FILES OR SOFTWARE.

Except as contained in this notice, the name of a copyright holder shall
not be used in advertising or otherwise to promote the sale, use or other
dealings in these Data Files or Software without prior written
authorization of the copyright holder.

SPDX-License-Identifier: Unicode-3.0

—

Portions of ICU4X may have been adapted from ICU4C and/or ICU4J.
ICU 1.8.1 to ICU 57.1 © 1995-2016 International Business Machines Corporation and others.
```

---

## BSD-, ISC- und Zlib-Komponenten

### `curve25519-dalek` (5.0.0-rc.1)

- **Lizenz:** BSD-3-Clause · **Plattformen:** macOS, Linux, Windows
- **Quelle:** https://github.com/dalek-cryptography/curve25519-dalek/tree/main/curve25519-dalek

```text
Copyright (c) 2016-2021 isis agora lovecruft. All rights reserved.
Copyright (c) 2016-2021 Henry de Valence. All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are
met:

1. Redistributions of source code must retain the above copyright
notice, this list of conditions and the following disclaimer.

2. Redistributions in binary form must reproduce the above copyright
notice, this list of conditions and the following disclaimer in the
documentation and/or other materials provided with the distribution.

3. Neither the name of the copyright holder nor the names of its
contributors may be used to endorse or promote products derived from
this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS
IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED
TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A
PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED
TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR
PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF
LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING
NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

### `ed25519-dalek` (3.0.0-rc.1)

- **Lizenz:** BSD-3-Clause · **Plattformen:** macOS, Linux, Windows
- **Quelle:** https://github.com/dalek-cryptography/curve25519-dalek/tree/main/ed25519-dalek

```text
Copyright (c) 2017-2019 isis agora lovecruft. All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are
met:

1. Redistributions of source code must retain the above copyright
notice, this list of conditions and the following disclaimer.

2. Redistributions in binary form must reproduce the above copyright
notice, this list of conditions and the following disclaimer in the
documentation and/or other materials provided with the distribution.

3. Neither the name of the copyright holder nor the names of its
contributors may be used to endorse or promote products derived from
this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS
IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED
TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A
PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED
TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR
PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF
LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING
NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

### `subtle` (2.6.1)

- **Lizenz:** BSD-3-Clause · **Plattformen:** macOS, Linux, Windows
- **Quelle:** https://github.com/dalek-cryptography/subtle

```text
Copyright (c) 2016-2017 Isis Agora Lovecruft, Henry de Valence. All rights reserved.
Copyright (c) 2016-2024 Isis Agora Lovecruft. All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are
met:

1. Redistributions of source code must retain the above copyright
notice, this list of conditions and the following disclaimer.

2. Redistributions in binary form must reproduce the above copyright
notice, this list of conditions and the following disclaimer in the
documentation and/or other materials provided with the distribution.

3. Neither the name of the copyright holder nor the names of its
contributors may be used to endorse or promote products derived from
this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS
IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED
TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A
PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED
TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR
PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF
LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING
NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

### `brotli` (8.0.4)

- **Lizenz:** BSD-3-Clause AND MIT · **Plattformen:** macOS, Linux, Windows
- **Quelle:** https://github.com/dropbox/rust-brotli

```text
Copyright (c) 2016 Dropbox, Inc.
All rights reserved.

Redistribution and use in source and binary forms, with or without modification, are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this list of conditions and the following disclaimer.

2. Redistributions in binary form must reproduce the above copyright notice, this list of conditions and the following disclaimer in the documentation and/or other materials provided with the distribution.

3. Neither the name of the copyright holder nor the names of its contributors may be used to endorse or promote products derived from this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

### `brotli-decompressor` (5.0.3)

- **Lizenz:** BSD-3-Clause/MIT · **Plattformen:** macOS, Linux, Windows
- **Quelle:** https://github.com/dropbox/rust-brotli-decompressor

```text
Copyright (c) 2016 Dropbox, Inc.
All rights reserved.

Redistribution and use in source and binary forms, with or without modification, are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this list of conditions and the following disclaimer.

2. Redistributions in binary form must reproduce the above copyright notice, this list of conditions and the following disclaimer in the documentation and/or other materials provided with the distribution.

3. Neither the name of the copyright holder nor the names of its contributors may be used to endorse or promote products derived from this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

### `alloc-no-stdlib` (2.0.4)

- **Lizenz:** BSD-3-Clause · **Plattformen:** macOS, Linux, Windows
- **Quelle:** https://github.com/dropbox/rust-alloc-no-stdlib

```text
Copyright (c) 2016 Dropbox, Inc.
All rights reserved.

Redistribution and use in source and binary forms, with or without modification, are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this list of conditions and the following disclaimer.

2. Redistributions in binary form must reproduce the above copyright notice, this list of conditions and the following disclaimer in the documentation and/or other materials provided with the distribution.

3. Neither the name of the copyright holder nor the names of its contributors may be used to endorse or promote products derived from this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

### `arrayref` (0.3.9)

- **Lizenz:** BSD-2-Clause · **Plattformen:** macOS, Linux, Windows
- **Quelle:** https://github.com/droundy/arrayref

```text
Copyright (c) 2015 David Roundy <roundyd@physics.oregonstate.edu>
All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are
met:

1. Redistributions of source code must retain the above copyright
   notice, this list of conditions and the following disclaimer.

2. Redistributions in binary form must reproduce the above copyright
   notice, this list of conditions and the following disclaimer in the
   documentation and/or other materials provided with the
   distribution.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
"AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

### `rustls-webpki` (0.103.13)

- **Lizenz:** ISC · **Plattformen:** macOS, Linux, Windows
- **Quelle:** https://github.com/rustls/webpki

```text
Except as otherwise noted, this project is licensed under the following
(ISC-style) terms:

Copyright 2015 Brian Smith.

Permission to use, copy, modify, and/or distribute this software for any
purpose with or without fee is hereby granted, provided that the above
copyright notice and this permission notice appear in all copies.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHORS DISCLAIM ALL WARRANTIES
WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHORS BE LIABLE FOR
ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF
OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.

The files under third-party/chromium are licensed as described in
third-party/chromium/LICENSE.
```

### `untrusted` (0.9.0)

- **Lizenz:** ISC · **Plattformen:** macOS, Linux, Windows
- **Quelle:** https://github.com/briansmith/untrusted

```text
// Copyright 2015-2016 Brian Smith.
//
// Permission to use, copy, modify, and/or distribute this software for any
// purpose with or without fee is hereby granted, provided that the above
// copyright notice and this permission notice appear in all copies.
//
// THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHORS DISCLAIM ALL WARRANTIES
// WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
// MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHORS BE LIABLE FOR
// ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
// WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
// ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF
// OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.
```

### `libloading` (0.7.4)

- **Lizenz:** ISC · **Plattformen:** Linux
- **Quelle:** https://github.com/nagisa/rust_libloading/

```text
Copyright © 2015, Simonas Kazlauskas

Permission to use, copy, modify, and/or distribute this software for any purpose with or without
fee is hereby granted, provided that the above copyright notice and this permission notice appear
in all copies.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES WITH REGARD TO THIS
SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE
AUTHOR BE LIABLE FOR ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN ACTION OF CONTRACT,
NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF
THIS SOFTWARE.
```

### `foldhash` (0.2.0)

- **Lizenz:** Zlib · **Plattformen:** macOS, Linux, Windows
- **Quelle:** https://github.com/orlp/foldhash

```text
Copyright (c) 2024 Orson Peters

This software is provided 'as-is', without any express or implied warranty. In
no event will the authors be held liable for any damages arising from the use of
this software.

Permission is granted to anyone to use this software for any purpose, including
commercial applications, and to alter it and redistribute it freely, subject to
the following restrictions:

1. The origin of this software must not be misrepresented; you must not claim
    that you wrote the original software. If you use this software in a product,
    an acknowledgment in the product documentation would be appreciated but is
    not required.

2. Altered source versions must be plainly marked as such, and must not be
    misrepresented as being the original software.

3. This notice may not be removed or altered from any source distribution.
```

### `alloc-stdlib` (0.2.4)

- **Lizenz:** BSD-3-Clause (gleiches Upstream-Repository und identische BSD-3-Clause-Lizenz wie `alloc-no-stdlib`)
- **Quelle:** https://github.com/dropbox/rust-alloc-no-stdlib

### `moxcms` (0.8.1)

- **Lizenz:** BSD-3-Clause OR Apache-2.0 · **Plattformen:** macOS, Linux, Windows
- **Quelle:** https://github.com/awxkee/moxcms

```text
Copyright (c) Radzivon Bartoshyk. All rights reserved.

Redistribution and use in source and binary forms, with or without modification,
are permitted provided that the following conditions are met:

1.  Redistributions of source code must retain the above copyright notice, this
    list of conditions and the following disclaimer.

2.  Redistributions in binary form must reproduce the above copyright notice,
    this list of conditions and the following disclaimer in the documentation
    and/or other materials provided with the distribution.

3.  Neither the name of the copyright holder nor the names of its
    contributors may be used to endorse or promote products derived from
    this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE
FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

### `pxfm` (0.1.29)

- **Lizenz:** BSD-3-Clause OR Apache-2.0 · **Plattformen:** macOS, Linux, Windows
- **Quelle:** https://github.com/awxkee/pxfm

```text
Copyright (c) Radzivon Bartoshyk. All rights reserved.

Redistribution and use in source and binary forms, with or without modification,
are permitted provided that the following conditions are met:

1.  Redistributions of source code must retain the above copyright notice, this
    list of conditions and the following disclaimer.

2.  Redistributions in binary form must reproduce the above copyright notice,
    this list of conditions and the following disclaimer in the documentation
    and/or other materials provided with the distribution.

3.  Neither the name of the copyright holder nor the names of its
    contributors may be used to endorse or promote products derived from
    this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE
FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

---

## Apache-2.0-Komponenten und vollständiger Apache-2.0-Lizenztext

Die folgenden Laufzeit-Komponenten stehen unter Apache-2.0 (oder kombinieren Apache-2.0 verbindlich); weitere dual lizenzierte Crates (`MIT OR Apache-2.0`) sind im Gesamtverzeichnis aufgeführt. Eine rekursive Prüfung der gesperrten Laufzeit-Quellpakete ergab keine separaten Apache-`NOTICE`-Dateien.

- `blake3` 1.8.5 (macOS, Linux, Windows, CC0-1.0 OR Apache-2.0 OR Apache-2.0 WITH LLVM-exception) — https://github.com/BLAKE3-team/BLAKE3
- `dpi` 0.1.2 (macOS, Linux, Windows, Apache-2.0 AND MIT) — https://github.com/rust-windowing/winit
- `pageant` 0.2.1 (Windows, Apache-2.0) — https://github.com/warp-tech/russh
- `russh` 0.62.2 (macOS, Linux, Windows, Apache-2.0) — https://github.com/warp-tech/russh
- `russh-cryptovec` 0.62.0 (macOS, Linux, Windows, Apache-2.0) — https://github.com/warp-tech/russh
- `russh-sftp` 2.3.0 (macOS, Linux, Windows, Apache-2.0) — https://github.com/AspectUnk/russh-sftp
- `russh-util` 0.52.0 (macOS, Linux, Windows, Apache-2.0) — https://github.com/warp-tech/russh
- `sync_wrapper` 1.0.2 (macOS, Linux, Windows, Apache-2.0) — https://github.com/Actyx/sync_wrapper
- `tao` 0.35.3 (macOS, Linux, Windows, Apache-2.0) — https://github.com/tauri-apps/tao

```text
Apache License
                           Version 2.0, January 2004
                        http://www.apache.org/licenses/

   TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION

   1. Definitions.

      "License" shall mean the terms and conditions for use, reproduction,
      and distribution as defined by Sections 1 through 9 of this document.

      "Licensor" shall mean the copyright owner or entity authorized by
      the copyright owner that is granting the License.

      "Legal Entity" shall mean the union of the acting entity and all
      other entities that control, are controlled by, or are under common
      control with that entity. For the purposes of this definition,
      "control" means (i) the power, direct or indirect, to cause the
      direction or management of such entity, whether by contract or
      otherwise, or (ii) ownership of fifty percent (50%) or more of the
      outstanding shares, or (iii) beneficial ownership of such entity.

      "You" (or "Your") shall mean an individual or Legal Entity
      exercising permissions granted by this License.

      "Source" form shall mean the preferred form for making modifications,
      including but not limited to software source code, documentation
      source, and configuration files.

      "Object" form shall mean any form resulting from mechanical
      transformation or translation of a Source form, including but
      not limited to compiled object code, generated documentation,
      and conversions to other media types.

      "Work" shall mean the work of authorship, whether in Source or
      Object form, made available under the License, as indicated by a
      copyright notice that is included in or attached to the work
      (an example is provided in the Appendix below).

      "Derivative Works" shall mean any work, whether in Source or Object
      form, that is based on (or derived from) the Work and for which the
      editorial revisions, annotations, elaborations, or other modifications
      represent, as a whole, an original work of authorship. For the purposes
      of this License, Derivative Works shall not include works that remain
      separable from, or merely link (or bind by name) to the interfaces of,
      the Work and Derivative Works thereof.

      "Contribution" shall mean any work of authorship, including
      the original version of the Work and any modifications or additions
      to that Work or Derivative Works thereof, that is intentionally
      submitted to Licensor for inclusion in the Work by the copyright owner
      or by an individual or Legal Entity authorized to submit on behalf of
      the copyright owner. For the purposes of this definition, "submitted"
      means any form of electronic, verbal, or written communication sent
      to the Licensor or its representatives, including but not limited to
      communication on electronic mailing lists, source code control systems,
      and issue tracking systems that are managed by, or on behalf of, the
      Licensor for the purpose of discussing and improving the Work, but
      excluding communication that is conspicuously marked or otherwise
      designated in writing by the copyright owner as "Not a Contribution."

      "Contributor" shall mean Licensor and any individual or Legal Entity
      on behalf of whom a Contribution has been received by Licensor and
      subsequently incorporated within the Work.

   2. Grant of Copyright License. Subject to the terms and conditions of
      this License, each Contributor hereby grants to You a perpetual,
      worldwide, non-exclusive, no-charge, royalty-free, irrevocable
      copyright license to reproduce, prepare Derivative Works of,
      publicly display, publicly perform, sublicense, and distribute the
      Work and such Derivative Works in Source or Object form.

   3. Grant of Patent License. Subject to the terms and conditions of
      this License, each Contributor hereby grants to You a perpetual,
      worldwide, non-exclusive, no-charge, royalty-free, irrevocable
      (except as stated in this section) patent license to make, have made,
      use, offer to sell, sell, import, and otherwise transfer the Work,
      where such license applies only to those patent claims licensable
      by such Contributor that are necessarily infringed by their
      Contribution(s) alone or by combination of their Contribution(s)
      with the Work to which such Contribution(s) was submitted. If You
      institute patent litigation against any entity (including a
      cross-claim or counterclaim in a lawsuit) alleging that the Work
      or a Contribution incorporated within the Work constitutes direct
      or contributory patent infringement, then any patent licenses
      granted to You under this License for that Work shall terminate
      as of the date such litigation is filed.

   4. Redistribution. You may reproduce and distribute copies of the
      Work or Derivative Works thereof in any medium, with or without
      modifications, and in Source or Object form, provided that You
      meet the following conditions:

      (a) You must give any other recipients of the Work or
          Derivative Works a copy of this License; and

      (b) You must cause any modified files to carry prominent notices
          stating that You changed the files; and

      (c) You must retain, in the Source form of any Derivative Works
          that You distribute, all copyright, patent, trademark, and
          attribution notices from the Source form of the Work,
          excluding those notices that do not pertain to any part of
          the Derivative Works; and

      (d) If the Work includes a "NOTICE" text file as part of its
          distribution, then any Derivative Works that You distribute must
          include a readable copy of the attribution notices contained
          within such NOTICE file, excluding those notices that do not
          pertain to any part of the Derivative Works, in at least one
          of the following places: within a NOTICE text file distributed
          as part of the Derivative Works; within the Source form or
          documentation, if provided along with the Derivative Works; or,
          within a display generated by the Derivative Works, if and
          wherever such third-party notices normally appear. The contents
          of the NOTICE file are for informational purposes only and
          do not modify the License. You may add Your own attribution
          notices within Derivative Works that You distribute, alongside
          or as an addendum to the NOTICE text from the Work, provided
          that such additional attribution notices cannot be construed
          as modifying the License.

      You may add Your own copyright statement to Your modifications and
      may provide additional or different license terms and conditions
      for use, reproduction, or distribution of Your modifications, or
      for any such Derivative Works as a whole, provided Your use,
      reproduction, and distribution of the Work otherwise complies with
      the conditions stated in this License.

   5. Submission of Contributions. Unless You explicitly state otherwise,
      any Contribution intentionally submitted for inclusion in the Work
      by You to the Licensor shall be under the terms and conditions of
      this License, without any additional terms or conditions.
      Notwithstanding the above, nothing herein shall supersede or modify
      the terms of any separate license agreement you may have executed
      with Licensor regarding such Contributions.

   6. Trademarks. This License does not grant permission to use the trade
      names, trademarks, service marks, or product names of the Licensor,
      except as required for reasonable and customary use in describing the
      origin of the Work and reproducing the content of the NOTICE file.

   7. Disclaimer of Warranty. Unless required by applicable law or
      agreed to in writing, Licensor provides the Work (and each
      Contributor provides its Contributions) on an "AS IS" BASIS,
      WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or
      implied, including, without limitation, any warranties or conditions
      of TITLE, NON-INFRINGEMENT, MERCHANTABILITY, or FITNESS FOR A
      PARTICULAR PURPOSE. You are solely responsible for determining the
      appropriateness of using or redistributing the Work and assume any
      risks associated with Your exercise of permissions under this License.

   8. Limitation of Liability. In no event and under no legal theory,
      whether in tort (including negligence), contract, or otherwise,
      unless required by applicable law (such as deliberate and grossly
      negligent acts) or agreed to in writing, shall any Contributor be
      liable to You for damages, including any direct, indirect, special,
      incidental, or consequential damages of any character arising as a
      result of this License or out of the use or inability to use the
      Work (including but not limited to damages for loss of goodwill,
      work stoppage, computer failure or malfunction, or any and all
      other commercial damages or losses), even if such Contributor
      has been advised of the possibility of such damages.

   9. Accepting Warranty or Additional Liability. While redistributing
      the Work or Derivative Works thereof, You may choose to offer,
      and charge a fee for, acceptance of support, warranty, indemnity,
      or other liability obligations and/or rights consistent with this
      License. However, in accepting such obligations, You may act only
      on Your own behalf and on Your sole responsibility, not on behalf
      of any other Contributor, and only if You agree to indemnify,
      defend, and hold each Contributor harmless for any liability
      incurred by, or claims asserted against, such Contributor by reason
      of your accepting any such warranty or additional liability.

   END OF TERMS AND CONDITIONS

   APPENDIX: How to apply the Apache License to your work.

      To apply the Apache License to your work, attach the following
      boilerplate notice, with the fields enclosed by brackets "{}"
      replaced with your own identifying information. (Don't include
      the brackets!)  The text should be enclosed in the appropriate
      comment syntax for the file format. We also recommend that a
      file or class name and description of purpose be included on the
      same "printed page" as the copyright notice for easier
      identification within third-party archives.

   Copyright {yyyy} {name of copyright owner}

   Licensed under the Apache License, Version 2.0 (the "License");
   you may not use this file except in compliance with the License.
   You may obtain a copy of the License at

       http://www.apache.org/licenses/LICENSE-2.0

   Unless required by applicable law or agreed to in writing, software
   distributed under the License is distributed on an "AS IS" BASIS,
   WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
   See the License for the specific language governing permissions and
   limitations under the License.
```

---

## MIT-lizenzierte Komponenten (88 ausschließlich MIT-lizenzierte Crates)

Für sämtliche ausschließlich unter der MIT-Lizenz stehenden Laufzeit-Crates sind nachfolgend
die jeweiligen Copyright- bzw. Autorenvermerke aus den gesperrten Crate-Archiven aufgeführt.
Für dual lizenzierte Crates (`MIT OR Apache-2.0`) gelten wahlweise die oben
vollständig wiedergegebene Apache-2.0-Lizenz oder die folgende MIT-Lizenz; alle
Versionen und Upstream-Quellen stehen im Gesamtverzeichnis.

| Crate | Version | Plattformen | Copyright- / Autorenvermerk |
| --- | --- | --- | --- |
| `atk` | 0.18.2 | Linux | Autoren laut Cargo-Manifest: The gtk-rs Project Developers |
| `atk-sys` | 0.18.2 | Linux | Autoren laut Cargo-Manifest: The gtk-rs Project Developers |
| `block2` | 0.6.2 | macOS | Autoren laut Cargo-Manifest: Mads Marquart |
| `bytes` | 1.12.1 | macOS, Linux, Windows | Copyright (c) 2018 Carl Lerche |
| `cairo-rs` | 0.18.5 | Linux | Autoren laut Cargo-Manifest: The gtk-rs Project Developers |
| `cairo-sys-rs` | 0.18.2 | Linux | Autoren laut Cargo-Manifest: The gtk-rs Project Developers |
| `cargo_metadata` | 0.19.2 | macOS, Linux, Windows | Autoren laut Cargo-Manifest: Oliver Schneider |
| `cfb` | 0.7.3 | macOS, Linux, Windows | Copyright (c) 2017 Matthew D. Steele |
| `dashmap` | 6.2.1 | macOS, Linux, Windows | Copyright (c) 2019 Acrimon |
| `data-encoding` | 2.11.0 | macOS, Linux, Windows | Copyright (c) 2015-2020 Julien Cretin; Copyright (c) 2017-2020 Google Inc. |
| `derive_more` | 2.1.1 | macOS, Linux, Windows | Copyright (c) 2016 Jelte Fennema |
| `dlopen2` | 0.8.2 | Linux | Autoren laut Cargo-Manifest: Szymon Wieloch, Ahmed Masud, OpenByte |
| `dom_query` | 0.27.0 | macOS, Linux, Windows | Copyright (c) 2023 Mykola Humanov |
| `endi` | 1.1.1 | Linux | Autoren laut Cargo-Manifest: Zeeshan Ali Khan |
| `gdk` | 0.18.2 | Linux | Autoren laut Cargo-Manifest: The gtk-rs Project Developers |
| `gdk-pixbuf` | 0.18.5 | Linux | Autoren laut Cargo-Manifest: The gtk-rs Project Developers |
| `gdk-pixbuf-sys` | 0.18.0 | Linux | Autoren laut Cargo-Manifest: The gtk-rs Project Developers |
| `gdk-sys` | 0.18.2 | Linux | Autoren laut Cargo-Manifest: The gtk-rs Project Developers |
| `gdkwayland-sys` | 0.18.2 | Linux | Autoren laut Cargo-Manifest: The gtk-rs Project Developers |
| `gdkx11` | 0.18.2 | Linux | Autoren laut Cargo-Manifest: The gtk-rs Project Developers |
| `gdkx11-sys` | 0.18.2 | Linux | Autoren laut Cargo-Manifest: The gtk-rs Project Developers |
| `generic-array` | 0.14.7 | macOS, Linux, Windows | Copyright (c) 2015 Bartłomiej Kamiński |
| `generic-array` | 1.4.4 | macOS, Linux, Windows | Copyright (c) 2015 Bartłomiej Kamiński |
| `gio` | 0.18.4 | Linux | Autoren laut Cargo-Manifest: The gtk-rs Project Developers |
| `gio-sys` | 0.18.1 | Linux | Autoren laut Cargo-Manifest: The gtk-rs Project Developers |
| `glib` | 0.18.5 | Linux | Autoren laut Cargo-Manifest: The gtk-rs Project Developers |
| `glib-sys` | 0.18.1 | Linux | Autoren laut Cargo-Manifest: The gtk-rs Project Developers |
| `gobject-sys` | 0.18.0 | Linux | Autoren laut Cargo-Manifest: The gtk-rs Project Developers |
| `gtk` | 0.18.2 | Linux | Autoren laut Cargo-Manifest: The gtk-rs Project Developers |
| `gtk-sys` | 0.18.2 | Linux | Autoren laut Cargo-Manifest: The gtk-rs Project Developers |
| `http-body` | 1.0.1 | macOS, Linux, Windows | Copyright (c) 2019-2024 Sean McArthur & Hyper Contributors |
| `http-body-util` | 0.1.3 | macOS, Linux, Windows | Copyright (c) 2019-2025 Sean McArthur & Hyper Contributors |
| `hyper` | 1.10.1 | macOS, Linux, Windows | Copyright (c) 2014-2026 Sean McArthur |
| `hyper-util` | 0.1.20 | macOS, Linux, Windows | Copyright (c) 2023-2025 Sean McArthur |
| `infer` | 0.19.0 | macOS, Linux, Windows | Copyright (c) 2019 Bojan |
| `javascriptcore-rs` | 1.1.2 | Linux | Copyright (c) 2013-2021, The Gtk-rs Project Developers.; Copyright (c) 2021, Tauri Programme within The Commons Conservancy. |
| `javascriptcore-rs-sys` | 1.1.1 | Linux | Copyright (c) 2013-2017, The Gtk-rs Project Developers. |
| `lazy-regex` | 3.6.0 | macOS, Linux, Windows | Copyright (c) 2018 Canop |
| `lz4_flex` | 0.13.1 | macOS, Linux, Windows | Copyright (c) 2020 Pascal Seitz |
| `memoffset` | 0.9.1 | Linux | Copyright (c) 2017 Gilad Naaman |
| `minisign-verify` | 0.2.5 | macOS, Linux, Windows | Copyright (c) 2019-2025 Frank Denis; Copyright (c) 2006-2009 Graydon Hoare; Copyright (c) 2009-2013 Mozilla Foundation |
| `mio` | 1.2.1 | macOS, Linux, Windows | Copyright (c) 2014 Carl Lerche and other MIO contributors |
| `new_debug_unreachable` | 1.0.6 | macOS, Linux, Windows | Copyright (c) 2015 Jonathan Reem |
| `nix` | 0.31.3 | macOS, Linux | Copyright (c) 2015 Carl Lerche + nix-rust Authors |
| `objc2` | 0.6.4 | macOS | Autoren laut Cargo-Manifest: Mads Marquart |
| `objc2-encode` | 4.1.0 | macOS | Autoren laut Cargo-Manifest: Mads Marquart |
| `objc2-foundation` | 0.3.2 | macOS | Copyright madsmtm / Mitwirkende (siehe Upstream-Repository) |
| `pango` | 0.18.3 | Linux | Autoren laut Cargo-Manifest: The gtk-rs Project Developers |
| `pango-sys` | 0.18.0 | Linux | Autoren laut Cargo-Manifest: The gtk-rs Project Developers |
| `phf` | 0.13.1 | macOS, Linux, Windows | Copyright (c) 2014-2022 Steven Fackler, Yuki Okushi |
| `phf_shared` | 0.13.1 | macOS, Linux, Windows | Copyright (c) 2014-2022 Steven Fackler, Yuki Okushi |
| `plist` | 1.10.0 | macOS, Linux, Windows | Copyright (c) 2015 Edward Barnard |
| `precomputed-hash` | 0.1.1 | macOS, Linux, Windows | Copyright (c) 2017 Emilio Cobos Álvarez |
| `quick-xml` | 0.41.0 | macOS, Linux, Windows | Copyright (c) 2016 Johann Tuffe |
| `rawzip` | 0.5.2 | macOS, Linux, Windows | Autoren laut Cargo-Manifest: Nick Babcock |
| `schemars` | 0.8.22 | macOS, Linux, Windows | Copyright (c) 2019 Graham Esau |
| `schemars` | 0.9.0 | macOS, Linux, Windows | Copyright (c) 2019 Graham Esau |
| `schemars` | 1.2.1 | macOS, Linux, Windows | Copyright (c) 2019 Graham Esau |
| `simd-adler32` | 0.3.9 | macOS, Linux, Windows | Copyright (c) [2021] [Marvin Countryman] |
| `slab` | 0.4.12 | macOS, Linux, Windows | Copyright (c) 2019 Carl Lerche |
| `soup3` | 0.5.0 | Linux | Copyright (c) 2013-2017, The Gtk-rs Project Developers. |
| `soup3-sys` | 0.5.0 | Linux | Copyright (c) 2013-2017, The Gtk-rs Project Developers. |
| `strsim` | 0.11.1 | macOS, Linux, Windows | Copyright (c) 2015 Danny Guo; Copyright (c) 2016 Titus Wormer <tituswormer@gmail.com>; Copyright (c) 2018 Akash Kurdekar |
| `tokio` | 1.52.3 | macOS, Linux, Windows | Copyright (c) Tokio Contributors |
| `tokio-util` | 0.7.18 | macOS, Linux, Windows | Copyright (c) Tokio Contributors |
| `tower` | 0.5.3 | macOS, Linux, Windows | Copyright (c) 2019 Tower Contributors |
| `tower-http` | 0.6.11 | macOS, Linux, Windows | Copyright (c) 2019-2021 Tower Contributors |
| `tower-layer` | 0.3.3 | macOS, Linux, Windows | Copyright (c) 2019 Tower Contributors |
| `tower-service` | 0.3.3 | macOS, Linux, Windows | Copyright (c) 2019 Tower Contributors |
| `tracing` | 0.1.44 | macOS, Linux, Windows | Copyright (c) 2019 Tokio Contributors |
| `tracing-core` | 0.1.36 | macOS, Linux, Windows | Copyright (c) 2019 Tokio Contributors |
| `try-lock` | 0.2.5 | macOS, Linux, Windows | Copyright (c) 2018-2023 Sean McArthur; Copyright (c) 2016 Alex Crichton |
| `twox-hash` | 2.1.2 | macOS, Linux, Windows | Copyright (c) 2015 Jake Goulding |
| `urlpattern` | 0.3.0 | macOS, Linux, Windows | Copyright (c) 2021 the Deno authors |
| `want` | 0.3.1 | macOS, Linux, Windows | Copyright (c) 2018-2019 Sean McArthur |
| `webkit2gtk` | 2.0.2 | Linux | Copyright (c) 2016 Boucher, Antoni <bouanto@zoho.com>; Copyright (c) 2017-2021, The Gtk-rs Project Developers.; Copyright (c) 2021, Tauri Programme within The Commons Conservancy |
| `webkit2gtk-sys` | 2.0.2 | Linux | Copyright (c) 2016 Boucher, Antoni <bouanto@zoho.com> |
| `webview2-com` | 0.38.2 | Windows | Copyright wravery / Mitwirkende (siehe Upstream-Repository) |
| `webview2-com-sys` | 0.38.2 | Windows | Copyright wravery / Mitwirkende (siehe Upstream-Repository) |
| `winnow` | 1.0.3 | macOS, Linux, Windows | Copyright winnow-rs / Mitwirkende (siehe Upstream-Repository) |
| `x11` | 2.21.0 | Linux | Autoren laut Cargo-Manifest: daggerbot, Erle Pereira, AltF02 |
| `x11-dl` | 2.21.0 | Linux | Autoren laut Cargo-Manifest: daggerbot, Erle Pereira, AltF02 |
| `zbus` | 5.17.0 | Linux | Copyright (c) 2024 Zeeshan Ali Khan & zbus contributors |
| `zbus_names` | 4.3.3 | Linux | Copyright (c) 2024 Zeeshan Ali Khan & zbus contributors |
| `zip` | 4.6.1 | macOS, Linux, Windows | Copyright (c) 2014 Mathijs van de Nes |
| `zmij` | 1.0.21 | macOS, Linux, Windows | Autoren laut Cargo-Manifest: David Tolnay |
| `zvariant` | 5.13.0 | Linux | Copyright (c) 2024 Zeeshan Ali Khan & zbus contributors |
| `zvariant_utils` | 3.5.0 | Linux | Autoren laut Cargo-Manifest: Zeeshan Ali Khan, turbocooler |

### MIT-Lizenztext

```text
MIT License

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

---

## Vollständiges Laufzeit-Verzeichnis (493 Cargo-Pakete)

Zielgefilterte normale Laufzeit-Abhängigkeiten über macOS (`aarch64-apple-darwin`),
Linux (`x86_64-unknown-linux-gnu`) und Windows (`aarch64-pc-windows-msvc`,
`x86_64-pc-windows-msvc`) gemäß `Cargo.lock` (ohne reine Dev-, Build- und Proc-Macro-Crates).

| Crate | Version | Plattformen | Lizenz | Quelle |
| --- | --- | --- | --- | --- |
| `adler2` | 2.0.1 | macOS, Linux, Windows | 0BSD OR MIT OR Apache-2.0 | https://github.com/oyvindln/adler2 |
| `aead` | 0.6.1 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/traits |
| `aes` | 0.8.4 | Linux | MIT OR Apache-2.0 | https://github.com/RustCrypto/block-ciphers |
| `aes` | 0.9.1 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/block-ciphers |
| `aes-gcm` | 0.11.0 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/AEADs |
| `aho-corasick` | 1.1.4 | macOS, Linux, Windows | Unlicense OR MIT | https://github.com/BurntSushi/aho-corasick |
| `alloc-no-stdlib` | 2.0.4 | macOS, Linux, Windows | BSD-3-Clause | https://github.com/dropbox/rust-alloc-no-stdlib |
| `alloc-stdlib` | 0.2.4 | macOS, Linux, Windows | BSD-3-Clause | https://github.com/dropbox/rust-alloc-no-stdlib |
| `anstream` | 1.0.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-cli/anstyle |
| `anstyle` | 1.0.14 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-cli/anstyle |
| `anstyle-parse` | 1.0.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-cli/anstyle |
| `anstyle-query` | 1.1.5 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-cli/anstyle |
| `anstyle-wincon` | 3.0.11 | Windows | MIT OR Apache-2.0 | https://github.com/rust-cli/anstyle |
| `anyhow` | 1.0.103 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/dtolnay/anyhow |
| `apple-native-keyring-store` | 1.0.1 | macOS | MIT OR Apache-2.0 | https://github.com/open-source-cooperative/apple-native-keyring-store |
| `argon2` | 0.6.0-rc.8 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/password-hashes |
| `arrayref` | 0.3.9 | macOS, Linux, Windows | BSD-2-Clause | https://github.com/droundy/arrayref |
| `arrayvec` | 0.7.8 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/bluss/arrayvec |
| `async-broadcast` | 0.7.2 | Linux | MIT OR Apache-2.0 | https://github.com/smol-rs/async-broadcast |
| `async-channel` | 2.5.0 | Linux | Apache-2.0 OR MIT | https://github.com/smol-rs/async-channel |
| `async-executor` | 1.14.0 | Linux | Apache-2.0 OR MIT | https://github.com/smol-rs/async-executor |
| `async-io` | 2.6.0 | Linux | Apache-2.0 OR MIT | https://github.com/smol-rs/async-io |
| `async-lock` | 3.4.2 | Linux | Apache-2.0 OR MIT | https://github.com/smol-rs/async-lock |
| `async-process` | 2.5.0 | Linux | Apache-2.0 OR MIT | https://github.com/smol-rs/async-process |
| `async-signal` | 0.2.14 | Linux | Apache-2.0 OR MIT | https://github.com/smol-rs/async-signal |
| `async-task` | 4.7.1 | Linux | Apache-2.0 OR MIT | https://github.com/smol-rs/async-task |
| `atk` | 0.18.2 | Linux | MIT | https://github.com/gtk-rs/gtk3-rs |
| `atk-sys` | 0.18.2 | Linux | MIT | https://github.com/gtk-rs/gtk3-rs |
| `atomic-waker` | 1.1.2 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/smol-rs/atomic-waker |
| `base16ct` | 1.0.0 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/formats |
| `base64` | 0.21.7 | macOS | MIT OR Apache-2.0 | https://github.com/marshallpierce/rust-base64 |
| `base64` | 0.22.1 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/marshallpierce/rust-base64 |
| `base64ct` | 1.8.3 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/formats |
| `bcrypt-pbkdf` | 0.11.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/password-hashes |
| `bit-set` | 0.8.0 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/contain-rs/bit-set |
| `bit-vec` | 0.8.0 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/contain-rs/bit-vec |
| `bitflags` | 1.3.2 | Linux, Windows | MIT/Apache-2.0 | https://github.com/bitflags/bitflags |
| `bitflags` | 2.13.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/bitflags/bitflags |
| `blake2` | 0.11.0-rc.6 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/hashes |
| `blake3` | 1.8.5 | macOS, Linux, Windows | CC0-1.0 OR Apache-2.0 OR Apache-2.0 WITH LLVM-exception | https://github.com/BLAKE3-team/BLAKE3 |
| `block-buffer` | 0.10.4 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/utils |
| `block-buffer` | 0.12.1 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/utils |
| `block-padding` | 0.3.3 | Linux | MIT OR Apache-2.0 | https://github.com/RustCrypto/utils |
| `block-padding` | 0.4.2 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/utils |
| `block2` | 0.6.2 | macOS | MIT | https://github.com/madsmtm/objc2 |
| `blocking` | 1.6.2 | Linux | Apache-2.0 OR MIT | https://github.com/smol-rs/blocking |
| `blowfish` | 0.10.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/block-ciphers |
| `brotli` | 8.0.4 | macOS, Linux, Windows | BSD-3-Clause AND MIT | https://github.com/dropbox/rust-brotli |
| `brotli-decompressor` | 5.0.3 | macOS, Linux, Windows | BSD-3-Clause/MIT | https://github.com/dropbox/rust-brotli-decompressor |
| `bs58` | 0.5.1 | macOS, Linux, Windows | MIT/Apache-2.0 | https://github.com/Nullus157/bs58-rs |
| `bytemuck` | 1.25.0 | macOS, Linux, Windows | Zlib OR Apache-2.0 OR MIT | https://github.com/Lokathor/bytemuck |
| `byteorder` | 1.5.0 | macOS, Linux, Windows | Unlicense OR MIT | https://github.com/BurntSushi/byteorder |
| `byteorder-lite` | 0.1.0 | macOS, Linux, Windows | Unlicense OR MIT | https://github.com/image-rs/byteorder-lite |
| `bytes` | 1.12.1 | macOS, Linux, Windows | MIT | https://github.com/tokio-rs/bytes |
| `cairo-rs` | 0.18.5 | Linux | MIT | https://github.com/gtk-rs/gtk-rs-core |
| `cairo-sys-rs` | 0.18.2 | Linux | MIT | https://github.com/gtk-rs/gtk-rs-core |
| `camino` | 1.2.4 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/camino-rs/camino |
| `cargo-platform` | 0.1.9 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-lang/cargo |
| `cargo_metadata` | 0.19.2 | macOS, Linux, Windows | MIT | https://github.com/oli-obk/cargo_metadata |
| `cbc` | 0.1.2 | Linux | MIT OR Apache-2.0 | https://github.com/RustCrypto/block-modes |
| `cbc` | 0.2.1 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/block-modes |
| `ccm` | 0.6.0-rc.3 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/AEADs |
| `cfb` | 0.7.3 | macOS, Linux, Windows | MIT | https://github.com/mdsteele/rust-cfb |
| `cfg-if` | 1.0.4 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-lang/cfg-if |
| `chacha20` | 0.10.1 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/stream-ciphers |
| `chrono` | 0.4.45 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/chronotope/chrono |
| `cipher` | 0.4.4 | Linux | MIT OR Apache-2.0 | https://github.com/RustCrypto/traits |
| `cipher` | 0.5.2 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/traits |
| `clap` | 4.6.1 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/clap-rs/clap |
| `clap_builder` | 4.6.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/clap-rs/clap |
| `clap_lex` | 1.1.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/clap-rs/clap |
| `cmac` | 0.8.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/MACs |
| `cmov` | 0.5.4 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/utils |
| `colorchoice` | 1.0.5 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-cli/anstyle |
| `concurrent-queue` | 2.5.0 | Linux | Apache-2.0 OR MIT | https://github.com/smol-rs/concurrent-queue |
| `const-oid` | 0.10.2 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/formats |
| `constant_time_eq` | 0.4.2 | macOS, Linux, Windows | CC0-1.0 OR MIT-0 OR Apache-2.0 | https://github.com/cesarb/constant_time_eq |
| `cookie` | 0.18.1 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/SergioBenitez/cookie-rs |
| `core-foundation` | 0.10.1 | macOS | MIT OR Apache-2.0 | https://github.com/servo/core-foundation-rs |
| `core-foundation-sys` | 0.8.7 | macOS | MIT OR Apache-2.0 | https://github.com/servo/core-foundation-rs |
| `core-graphics` | 0.25.0 | macOS | MIT OR Apache-2.0 | https://github.com/servo/core-foundation-rs |
| `core-graphics-types` | 0.2.0 | macOS | MIT OR Apache-2.0 | https://github.com/servo/core-foundation-rs |
| `cpubits` | 0.1.1 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/utils |
| `cpufeatures` | 0.2.17 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/utils |
| `cpufeatures` | 0.3.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/utils |
| `crc32fast` | 1.5.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/srijs/rust-crc32fast |
| `crossbeam-channel` | 0.5.16 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/crossbeam-rs/crossbeam |
| `crossbeam-utils` | 0.8.22 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/crossbeam-rs/crossbeam |
| `crypto-bigint` | 0.7.5 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/crypto-bigint |
| `crypto-common` | 0.1.7 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/traits |
| `crypto-common` | 0.2.2 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/traits |
| `crypto-primes` | 0.7.2 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/entropyxyz/crypto-primes |
| `cssparser` | 0.36.0 | macOS, Linux, Windows | MPL-2.0 | https://github.com/servo/rust-cssparser |
| `ctor` | 0.8.0 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/mmastrac/rust-ctor |
| `ctr` | 0.10.1 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/block-modes |
| `ctrlc` | 3.5.2 | macOS, Linux, Windows | MIT/Apache-2.0 | https://github.com/Detegr/rust-ctrlc |
| `ctutils` | 0.4.2 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/utils |
| `curve25519-dalek` | 5.0.0-rc.1 | macOS, Linux, Windows | BSD-3-Clause | https://github.com/dalek-cryptography/curve25519-dalek/tree/main/curve25519-dalek |
| `dashmap` | 6.2.1 | macOS, Linux, Windows | MIT | https://github.com/xacrimon/dashmap |
| `data-encoding` | 2.11.0 | macOS, Linux, Windows | MIT | https://github.com/ia0/data-encoding |
| `dbl` | 0.5.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/utils |
| `dbus` | 0.9.12 | Linux | Apache-2.0/MIT | https://github.com/diwic/dbus-rs |
| `der` | 0.8.1 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/formats |
| `deranged` | 0.5.8 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/jhpratt/deranged |
| `derive_more` | 2.1.1 | macOS, Linux, Windows | MIT | https://github.com/JelteF/derive_more |
| `des` | 0.9.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/block-ciphers |
| `digest` | 0.10.7 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/traits |
| `digest` | 0.11.3 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/traits |
| `dirs` | 6.0.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/soc/dirs-rs |
| `dirs-sys` | 0.5.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/dirs-dev/dirs-sys-rs |
| `dispatch2` | 0.3.1 | macOS | Zlib OR Apache-2.0 OR MIT | https://github.com/madsmtm/objc2 |
| `dlopen2` | 0.8.2 | Linux | MIT | https://github.com/OpenByteDev/dlopen2 |
| `dom_query` | 0.27.0 | macOS, Linux, Windows | MIT | https://github.com/niklak/dom_query |
| `dpi` | 0.1.2 | macOS, Linux, Windows | Apache-2.0 AND MIT | https://github.com/rust-windowing/winit |
| `dtoa` | 1.0.11 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/dtolnay/dtoa |
| `dtoa-short` | 0.3.5 | macOS, Linux, Windows | MPL-2.0 | https://github.com/upsuper/dtoa-short |
| `dtor` | 0.3.0 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/mmastrac/rust-ctor |
| `dunce` | 1.0.5 | macOS, Linux, Windows | CC0-1.0 OR MIT-0 OR Apache-2.0 | https://gitlab.com/kornelski/dunce |
| `dyn-clone` | 1.0.20 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/dtolnay/dyn-clone |
| `ecdsa` | 0.17.0 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/signatures |
| `ed25519` | 3.0.0 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/signatures |
| `ed25519-dalek` | 3.0.0-rc.1 | macOS, Linux, Windows | BSD-3-Clause | https://github.com/dalek-cryptography/curve25519-dalek/tree/main/ed25519-dalek |
| `elliptic-curve` | 0.14.1 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/traits |
| `embed_plist` | 1.2.2 | macOS | MIT OR Apache-2.0 | https://github.com/nvzqz/embed-plist-rs |
| `endi` | 1.1.1 | Linux | MIT | https://github.com/zeenix/endi |
| `enumflags2` | 0.7.12 | Linux | MIT OR Apache-2.0 | https://github.com/meithecatte/enumflags2 |
| `equivalent` | 1.0.2 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/indexmap-rs/equivalent |
| `erased-serde` | 0.4.10 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/dtolnay/erased-serde |
| `errno` | 0.3.14 | macOS, Linux | MIT OR Apache-2.0 | https://github.com/lambda-fairy/rust-errno |
| `event-listener` | 5.4.1 | Linux | Apache-2.0 OR MIT | https://github.com/smol-rs/event-listener |
| `event-listener-strategy` | 0.5.4 | Linux | Apache-2.0 OR MIT | https://github.com/smol-rs/event-listener-strategy |
| `fastrand` | 2.4.1 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/smol-rs/fastrand |
| `fdeflate` | 0.3.7 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/image-rs/fdeflate |
| `ff` | 0.14.0 | macOS, Linux, Windows | MIT/Apache-2.0 | https://github.com/zkcrypto/ff |
| `field-offset` | 0.3.6 | Linux | MIT OR Apache-2.0 | https://github.com/Diggsey/rust-field-offset |
| `filetime` | 0.2.29 | macOS, Linux, Windows | MIT/Apache-2.0 | https://github.com/alexcrichton/filetime |
| `flate2` | 1.1.9 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-lang/flate2-rs |
| `fnv` | 1.0.7 | macOS, Linux, Windows | Apache-2.0 / MIT | https://github.com/servo/rust-fnv |
| `foldhash` | 0.2.0 | macOS, Linux, Windows | Zlib | https://github.com/orlp/foldhash |
| `foreign-types` | 0.5.0 | macOS | MIT/Apache-2.0 | https://github.com/sfackler/foreign-types |
| `foreign-types-shared` | 0.3.1 | macOS | MIT/Apache-2.0 | https://github.com/sfackler/foreign-types |
| `form_urlencoded` | 1.2.2 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/servo/rust-url |
| `futures` | 0.3.32 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-lang/futures-rs |
| `futures-channel` | 0.3.32 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-lang/futures-rs |
| `futures-core` | 0.3.32 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-lang/futures-rs |
| `futures-executor` | 0.3.32 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-lang/futures-rs |
| `futures-io` | 0.3.32 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-lang/futures-rs |
| `futures-lite` | 2.6.1 | Linux | Apache-2.0 OR MIT | https://github.com/smol-rs/futures-lite |
| `futures-sink` | 0.3.32 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-lang/futures-rs |
| `futures-task` | 0.3.32 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-lang/futures-rs |
| `futures-util` | 0.3.32 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-lang/futures-rs |
| `gdk` | 0.18.2 | Linux | MIT | https://github.com/gtk-rs/gtk3-rs |
| `gdk-pixbuf` | 0.18.5 | Linux | MIT | https://github.com/gtk-rs/gtk-rs-core |
| `gdk-pixbuf-sys` | 0.18.0 | Linux | MIT | https://github.com/gtk-rs/gtk-rs-core |
| `gdk-sys` | 0.18.2 | Linux | MIT | https://github.com/gtk-rs/gtk3-rs |
| `gdkwayland-sys` | 0.18.2 | Linux | MIT | https://github.com/gtk-rs/gtk3-rs |
| `gdkx11` | 0.18.2 | Linux | MIT | https://github.com/gtk-rs/gtk3-rs |
| `gdkx11-sys` | 0.18.2 | Linux | MIT | https://github.com/gtk-rs/gtk3-rs |
| `generic-array` | 0.14.7 | macOS, Linux, Windows | MIT | https://github.com/fizyk20/generic-array |
| `generic-array` | 1.4.4 | macOS, Linux, Windows | MIT | https://github.com/fizyk20/generic-array |
| `getrandom` | 0.2.17 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-random/getrandom |
| `getrandom` | 0.3.4 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-random/getrandom |
| `getrandom` | 0.4.3 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-random/getrandom |
| `ghash` | 0.6.0 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/universal-hashes |
| `gio` | 0.18.4 | Linux | MIT | https://github.com/gtk-rs/gtk-rs-core |
| `gio-sys` | 0.18.1 | Linux | MIT | https://github.com/gtk-rs/gtk-rs-core |
| `glib` | 0.18.5 | Linux | MIT | https://github.com/gtk-rs/gtk-rs-core |
| `glib-sys` | 0.18.1 | Linux | MIT | https://github.com/gtk-rs/gtk-rs-core |
| `glob` | 0.3.3 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-lang/glob |
| `gobject-sys` | 0.18.0 | Linux | MIT | https://github.com/gtk-rs/gtk-rs-core |
| `group` | 0.14.0 | macOS, Linux, Windows | MIT/Apache-2.0 | https://github.com/zkcrypto/group |
| `gtk` | 0.18.2 | Linux | MIT | https://github.com/gtk-rs/gtk3-rs |
| `gtk-sys` | 0.18.2 | Linux | MIT | https://github.com/gtk-rs/gtk3-rs |
| `hashbrown` | 0.12.3 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-lang/hashbrown |
| `hashbrown` | 0.14.5 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-lang/hashbrown |
| `hashbrown` | 0.17.1 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-lang/hashbrown |
| `heck` | 0.5.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/withoutboats/heck |
| `hex` | 0.4.3 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/KokaKiwi/rust-hex |
| `hex-literal` | 1.1.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/utils |
| `hkdf` | 0.12.4 | Linux | MIT OR Apache-2.0 | https://github.com/RustCrypto/KDFs/ |
| `hkdf` | 0.13.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/KDFs/ |
| `hmac` | 0.12.1 | Linux | MIT OR Apache-2.0 | https://github.com/RustCrypto/MACs |
| `hmac` | 0.13.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/MACs |
| `html5ever` | 0.38.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/servo/html5ever |
| `http` | 1.4.2 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/hyperium/http |
| `http-body` | 1.0.1 | macOS, Linux, Windows | MIT | https://github.com/hyperium/http-body |
| `http-body-util` | 0.1.3 | macOS, Linux, Windows | MIT | https://github.com/hyperium/http-body |
| `httparse` | 1.10.1 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/seanmonstar/httparse |
| `httpdate` | 1.0.3 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/pyfisch/httpdate |
| `hybrid-array` | 0.4.13 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/hybrid-array |
| `hyper` | 1.10.1 | macOS, Linux, Windows | MIT | https://github.com/hyperium/hyper |
| `hyper-rustls` | 0.27.9 | macOS, Linux, Windows | Apache-2.0 OR ISC OR MIT | https://github.com/rustls/hyper-rustls |
| `hyper-util` | 0.1.20 | macOS, Linux, Windows | MIT | https://github.com/hyperium/hyper-util |
| `iana-time-zone` | 0.1.65 | macOS, Linux | MIT OR Apache-2.0 | https://github.com/strawlab/iana-time-zone |
| `icu_collections` | 2.2.0 | macOS, Linux, Windows | Unicode-3.0 | https://github.com/unicode-org/icu4x |
| `icu_locale_core` | 2.2.0 | macOS, Linux, Windows | Unicode-3.0 | https://github.com/unicode-org/icu4x |
| `icu_normalizer` | 2.2.0 | macOS, Linux, Windows | Unicode-3.0 | https://github.com/unicode-org/icu4x |
| `icu_normalizer_data` | 2.2.0 | macOS, Linux, Windows | Unicode-3.0 | https://github.com/unicode-org/icu4x |
| `icu_properties` | 2.2.0 | macOS, Linux, Windows | Unicode-3.0 | https://github.com/unicode-org/icu4x |
| `icu_properties_data` | 2.2.0 | macOS, Linux, Windows | Unicode-3.0 | https://github.com/unicode-org/icu4x |
| `icu_provider` | 2.2.0 | macOS, Linux, Windows | Unicode-3.0 | https://github.com/unicode-org/icu4x |
| `idna` | 1.1.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/servo/rust-url/ |
| `idna_adapter` | 1.2.2 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/hsivonen/idna_adapter |
| `image` | 0.25.10 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/image-rs/image |
| `indexmap` | 1.9.3 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/bluss/indexmap |
| `indexmap` | 2.14.0 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/indexmap-rs/indexmap |
| `infer` | 0.19.0 | macOS, Linux, Windows | MIT | https://github.com/bojand/infer |
| `inout` | 0.1.4 | Linux | MIT OR Apache-2.0 | https://github.com/RustCrypto/utils |
| `inout` | 0.2.2 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/utils |
| `internal-russh-num-bigint` | 0.5.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-num/num-bigint |
| `ipnet` | 2.12.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/krisprice/ipnet |
| `is_terminal_polyfill` | 1.70.2 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/polyfill-rs/is_terminal_polyfill |
| `itoa` | 1.0.18 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/dtolnay/itoa |
| `javascriptcore-rs` | 1.1.2 | Linux | MIT | https://github.com/tauri-apps/javascriptcore-rs |
| `javascriptcore-rs-sys` | 1.1.1 | Linux | MIT | https://github.com/tauri-apps/javascriptcore-rs |
| `json-patch` | 3.0.1 | macOS, Linux, Windows | MIT/Apache-2.0 | https://github.com/idubrov/json-patch |
| `jsonptr` | 0.6.3 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/chanced/jsonptr |
| `keccak` | 0.2.0 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/sponges |
| `kem` | 0.3.0 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/traits |
| `keyboard-types` | 0.7.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/pyfisch/keyboard-types |
| `keyring` | 4.1.4 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/open-source-cooperative/keyring-rs |
| `keyring-core` | 1.0.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/open-source-cooperative/keyring-core |
| `lazy-regex` | 3.6.0 | macOS, Linux, Windows | MIT | https://github.com/Canop/lazy-regex |
| `libappindicator` | 0.9.0 | Linux | Apache-2.0 OR MIT | https://crates.io/crates/libappindicator/0.9.0 |
| `libappindicator-sys` | 0.9.0 | Linux | Apache-2.0 OR MIT | https://crates.io/crates/libappindicator-sys/0.9.0 |
| `libc` | 0.2.186 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-lang/libc |
| `libdbus-sys` | 0.2.7 | Linux | Apache-2.0/MIT | https://github.com/diwic/dbus-rs |
| `libloading` | 0.7.4 | Linux | ISC | https://github.com/nagisa/rust_libloading/ |
| `linux-raw-sys` | 0.12.1 | Linux | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | https://github.com/sunfishcode/linux-raw-sys |
| `litemap` | 0.8.2 | macOS, Linux, Windows | Unicode-3.0 | https://github.com/unicode-org/icu4x |
| `lock_api` | 0.4.14 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/Amanieu/parking_lot |
| `log` | 0.4.33 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-lang/log |
| `lz4_flex` | 0.13.1 | macOS, Linux, Windows | MIT | https://github.com/pseitz/lz4_flex |
| `markup5ever` | 0.38.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/servo/html5ever |
| `md-5` | 0.11.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/hashes |
| `md4` | 0.11.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/hashes |
| `md5` | 0.8.1 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/stainless-steel/md5 |
| `memchr` | 2.8.3 | macOS, Linux, Windows | Unlicense OR MIT | https://github.com/BurntSushi/memchr |
| `memoffset` | 0.9.1 | Linux | MIT | https://github.com/Gilnaa/memoffset |
| `mime` | 0.3.17 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/hyperium/mime |
| `minisign-verify` | 0.2.5 | macOS, Linux, Windows | MIT | https://github.com/jedisct1/rust-minisign-verify |
| `miniz_oxide` | 0.8.9 | macOS, Linux, Windows | MIT OR Zlib OR Apache-2.0 | https://github.com/Frommi/miniz_oxide/tree/master/miniz_oxide |
| `mio` | 1.2.1 | macOS, Linux, Windows | MIT | https://github.com/tokio-rs/mio |
| `ml-kem` | 0.3.2 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/KEMs |
| `module-lattice` | 0.2.3 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/KEMs |
| `moxcms` | 0.8.1 | macOS, Linux, Windows | BSD-3-Clause OR Apache-2.0 | https://github.com/awxkee/moxcms |
| `muda` | 0.19.3 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/tauri-apps/muda |
| `new_debug_unreachable` | 1.0.6 | macOS, Linux, Windows | MIT | https://github.com/mbrubeck/rust-debug-unreachable |
| `nix` | 0.31.3 | macOS, Linux | MIT | https://github.com/nix-rust/nix |
| `num` | 0.4.3 | Linux | MIT OR Apache-2.0 | https://github.com/rust-num/num |
| `num-bigint` | 0.4.8 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-num/num-bigint |
| `num-complex` | 0.4.6 | Linux | MIT OR Apache-2.0 | https://github.com/rust-num/num-complex |
| `num-conv` | 0.2.2 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/jhpratt/num-conv |
| `num-integer` | 0.1.46 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-num/num-integer |
| `num-iter` | 0.1.46 | Linux | MIT OR Apache-2.0 | https://github.com/rust-num/num-iter |
| `num-rational` | 0.4.2 | Linux | MIT OR Apache-2.0 | https://github.com/rust-num/num-rational |
| `num-traits` | 0.2.19 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-num/num-traits |
| `num_enum` | 0.7.6 | macOS, Linux, Windows | BSD-3-Clause OR MIT OR Apache-2.0 | https://github.com/illicitonion/num_enum |
| `objc2` | 0.6.4 | macOS | MIT | https://github.com/madsmtm/objc2 |
| `objc2-app-kit` | 0.3.2 | macOS | Zlib OR Apache-2.0 OR MIT | https://github.com/madsmtm/objc2 |
| `objc2-core-foundation` | 0.3.2 | macOS | Zlib OR Apache-2.0 OR MIT | https://github.com/madsmtm/objc2 |
| `objc2-core-graphics` | 0.3.2 | macOS | Zlib OR Apache-2.0 OR MIT | https://github.com/madsmtm/objc2 |
| `objc2-core-services` | 0.3.2 | macOS | Zlib OR Apache-2.0 OR MIT | https://github.com/madsmtm/objc2 |
| `objc2-encode` | 4.1.0 | macOS | MIT | https://github.com/madsmtm/objc2 |
| `objc2-exception-helper` | 0.1.1 | macOS | Zlib OR Apache-2.0 OR MIT | https://github.com/madsmtm/objc2 |
| `objc2-foundation` | 0.3.2 | macOS | MIT | https://github.com/madsmtm/objc2 |
| `objc2-io-surface` | 0.3.2 | macOS | Zlib OR Apache-2.0 OR MIT | https://github.com/madsmtm/objc2 |
| `objc2-osa-kit` | 0.3.2 | macOS | Zlib OR Apache-2.0 OR MIT | https://github.com/madsmtm/objc2 |
| `objc2-security` | 0.3.2 | macOS | Zlib OR Apache-2.0 OR MIT | https://github.com/madsmtm/objc2 |
| `objc2-web-kit` | 0.3.2 | macOS | Zlib OR Apache-2.0 OR MIT | https://github.com/madsmtm/objc2 |
| `once_cell` | 1.21.4 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/matklad/once_cell |
| `once_cell_polyfill` | 1.70.2 | Windows | MIT OR Apache-2.0 | https://github.com/polyfill-rs/once_cell_polyfill |
| `openssl-probe` | 0.2.1 | Linux | MIT OR Apache-2.0 | https://github.com/rustls/openssl-probe |
| `option-ext` | 0.2.0 | macOS, Linux, Windows | MPL-2.0 | https://github.com/soc/option-ext |
| `ordered-stream` | 0.2.0 | Linux | MIT OR Apache-2.0 | https://github.com/danieldg/ordered-stream |
| `osakit` | 0.3.1 | macOS | MIT OR Apache-2.0 | https://github.com/mdevils/rust-osakit |
| `p256` | 0.14.0-rc.15 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/elliptic-curves |
| `p384` | 0.14.0-rc.15 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/elliptic-curves |
| `p521` | 0.14.0-rc.15 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/elliptic-curves |
| `pageant` | 0.2.1 | Windows | Apache-2.0 | https://github.com/warp-tech/russh |
| `pango` | 0.18.3 | Linux | MIT | https://github.com/gtk-rs/gtk-rs-core |
| `pango-sys` | 0.18.0 | Linux | MIT | https://github.com/gtk-rs/gtk-rs-core |
| `parking` | 2.2.1 | Linux | Apache-2.0 OR MIT | https://github.com/smol-rs/parking |
| `parking_lot` | 0.12.5 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/Amanieu/parking_lot |
| `parking_lot_core` | 0.9.12 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/Amanieu/parking_lot |
| `password-hash` | 0.6.1 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/traits |
| `pbkdf2` | 0.13.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/password-hashes |
| `pem-rfc7468` | 1.0.0 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/formats |
| `percent-encoding` | 2.3.2 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/servo/rust-url/ |
| `phc` | 0.6.1 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/formats |
| `phf` | 0.13.1 | macOS, Linux, Windows | MIT | https://github.com/rust-phf/rust-phf |
| `phf_shared` | 0.13.1 | macOS, Linux, Windows | MIT | https://github.com/rust-phf/rust-phf |
| `pin-project-lite` | 0.2.17 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/taiki-e/pin-project-lite |
| `piper` | 0.2.5 | Linux | MIT OR Apache-2.0 | https://github.com/smol-rs/piper |
| `pkcs1` | 0.8.0-rc.4 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/formats |
| `pkcs5` | 0.8.1 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/formats |
| `pkcs8` | 0.11.0 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/formats |
| `plist` | 1.10.0 | macOS, Linux, Windows | MIT | https://github.com/ebarnard/rust-plist/ |
| `png` | 0.17.16 | Windows | MIT OR Apache-2.0 | https://github.com/image-rs/image-png |
| `png` | 0.18.1 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/image-rs/image-png |
| `polling` | 3.11.0 | Linux | Apache-2.0 OR MIT | https://github.com/smol-rs/polling |
| `poly1305` | 0.9.1 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/universal-hashes |
| `polyval` | 0.7.2 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/universal-hashes |
| `potential_utf` | 0.1.5 | macOS, Linux, Windows | Unicode-3.0 | https://github.com/unicode-org/icu4x |
| `powerfmt` | 0.2.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/jhpratt/powerfmt |
| `precomputed-hash` | 0.1.1 | macOS, Linux, Windows | MIT | https://github.com/emilio/precomputed-hash |
| `primefield` | 0.14.0 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/elliptic-curves |
| `primeorder` | 0.14.0 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/elliptic-curves |
| `proc-macro2` | 1.0.106 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/dtolnay/proc-macro2 |
| `pxfm` | 0.1.29 | macOS, Linux, Windows | BSD-3-Clause OR Apache-2.0 | https://github.com/awxkee/pxfm |
| `quick-xml` | 0.41.0 | macOS, Linux, Windows | MIT | https://github.com/tafia/quick-xml |
| `quote` | 1.0.46 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/dtolnay/quote |
| `rand` | 0.10.2 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-random/rand |
| `rand_core` | 0.10.1 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-random/rand_core |
| `raw-window-handle` | 0.6.2 | macOS, Linux, Windows | MIT OR Apache-2.0 OR Zlib | https://github.com/rust-windowing/raw-window-handle |
| `rawzip` | 0.5.2 | macOS, Linux, Windows | MIT | https://github.com/nickbabcock/rawzip |
| `ref-cast` | 1.0.25 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/dtolnay/ref-cast |
| `regex` | 1.12.4 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-lang/regex |
| `regex-automata` | 0.4.14 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-lang/regex |
| `regex-syntax` | 0.8.11 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-lang/regex |
| `reqwest` | 0.13.4 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/seanmonstar/reqwest |
| `rfc6979` | 0.6.0 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/signatures |
| `ring` | 0.17.14 | macOS, Linux, Windows | Apache-2.0 AND ISC | https://github.com/briansmith/ring |
| `rsa` | 0.10.0-rc.18 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/RSA |
| `russh` | 0.62.2 | macOS, Linux, Windows | Apache-2.0 | https://github.com/warp-tech/russh |
| `russh-cryptovec` | 0.62.0 | macOS, Linux, Windows | Apache-2.0 | https://github.com/warp-tech/russh |
| `russh-sftp` | 2.3.0 | macOS, Linux, Windows | Apache-2.0 | https://github.com/AspectUnk/russh-sftp |
| `russh-util` | 0.52.0 | macOS, Linux, Windows | Apache-2.0 | https://github.com/warp-tech/russh |
| `rustc-hash` | 2.1.3 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/rust-lang/rustc-hash |
| `rustix` | 1.1.4 | macOS, Linux | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | https://github.com/bytecodealliance/rustix |
| `rustls` | 0.23.41 | macOS, Linux, Windows | Apache-2.0 OR ISC OR MIT | https://github.com/rustls/rustls |
| `rustls-native-certs` | 0.8.4 | Linux | Apache-2.0 OR ISC OR MIT | https://github.com/rustls/rustls-native-certs |
| `rustls-pki-types` | 1.15.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rustls/pki-types |
| `rustls-platform-verifier` | 0.7.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rustls/rustls-platform-verifier |
| `rustls-webpki` | 0.103.13 | macOS, Linux, Windows | ISC | https://github.com/rustls/webpki |
| `salsa20` | 0.11.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/stream-ciphers |
| `same-file` | 1.0.6 | macOS, Linux, Windows | Unlicense/MIT | https://github.com/BurntSushi/same-file |
| `schemars` | 0.8.22 | macOS, Linux, Windows | MIT | https://github.com/GREsau/schemars |
| `schemars` | 0.9.0 | macOS, Linux, Windows | MIT | https://github.com/GREsau/schemars |
| `schemars` | 1.2.1 | macOS, Linux, Windows | MIT | https://github.com/GREsau/schemars |
| `scopeguard` | 1.2.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/bluss/scopeguard |
| `scrypt` | 0.12.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/password-hashes |
| `sec1` | 0.8.1 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/formats |
| `secret-service` | 5.1.0 | Linux | MIT OR Apache-2.0 | https://github.com/hwchen/secret-service-rs |
| `security-framework` | 3.7.0 | macOS | MIT OR Apache-2.0 | https://github.com/kornelski/rust-security-framework |
| `security-framework-sys` | 2.17.0 | macOS | MIT OR Apache-2.0 | https://github.com/kornelski/rust-security-framework |
| `selectors` | 0.36.1 | macOS, Linux, Windows | MPL-2.0 | https://github.com/servo/stylo |
| `semver` | 1.0.28 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/dtolnay/semver |
| `serde` | 1.0.228 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/serde-rs/serde |
| `serde-untagged` | 0.1.9 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/dtolnay/serde-untagged |
| `serde_bytes` | 0.11.19 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/serde-rs/bytes |
| `serde_core` | 1.0.228 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/serde-rs/serde |
| `serde_json` | 1.0.150 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/serde-rs/json |
| `serde_spanned` | 1.1.1 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/toml-rs/toml |
| `serde_with` | 3.21.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/jonasbb/serde_with/ |
| `serdect` | 0.4.3 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/formats |
| `serialize-to-javascript` | 0.1.2 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/chippers/serialize-to-javascript |
| `servo_arc` | 0.4.3 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/servo/stylo |
| `sha1` | 0.11.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/hashes |
| `sha2` | 0.10.9 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/hashes |
| `sha2` | 0.11.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/hashes |
| `sha3` | 0.11.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/hashes |
| `signal-hook-registry` | 1.4.8 | macOS, Linux | MIT OR Apache-2.0 | https://github.com/vorner/signal-hook |
| `signature` | 3.0.0 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/traits |
| `simd-adler32` | 0.3.9 | macOS, Linux, Windows | MIT | https://github.com/mcountryman/simd-adler32 |
| `siphasher` | 1.0.3 | macOS, Linux, Windows | MIT/Apache-2.0 | https://github.com/jedisct1/rust-siphash |
| `slab` | 0.4.12 | macOS, Linux, Windows | MIT | https://github.com/tokio-rs/slab |
| `smallvec` | 1.15.2 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/servo/rust-smallvec |
| `smb2` | 0.13.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/vdavid/smb2 |
| `socket2` | 0.6.4 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rust-lang/socket2 |
| `softbuffer` | 0.4.8 | Windows | MIT OR Apache-2.0 | https://github.com/rust-windowing/softbuffer |
| `soup3` | 0.5.0 | Linux | MIT | https://gitlab.gnome.org/World/Rust/soup3-rs |
| `soup3-sys` | 0.5.0 | Linux | MIT | https://gitlab.gnome.org/World/Rust/soup3-rs |
| `spki` | 0.8.0 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/formats |
| `ssh-cipher` | 0.3.0 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/SSH |
| `ssh-encoding` | 0.3.0 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/SSH |
| `ssh-key` | 0.7.0-rc.11 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/SSH |
| `stable_deref_trait` | 1.2.1 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/storyyeller/stable_deref_trait |
| `string_cache` | 0.9.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/servo/string-cache |
| `strsim` | 0.11.1 | macOS, Linux, Windows | MIT | https://github.com/rapidfuzz/strsim-rs |
| `subtle` | 2.6.1 | macOS, Linux, Windows | BSD-3-Clause | https://github.com/dalek-cryptography/subtle |
| `suppaftp` | 10.0.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/veeso/suppaftp |
| `swift-rs` | 1.0.7 | macOS | MIT OR Apache-2.0 | https://github.com/Brendonovich/swift-rs |
| `syn` | 2.0.118 | Linux | MIT OR Apache-2.0 | https://github.com/dtolnay/syn |
| `sync_wrapper` | 1.0.2 | macOS, Linux, Windows | Apache-2.0 | https://github.com/Actyx/sync_wrapper |
| `tao` | 0.35.3 | macOS, Linux, Windows | Apache-2.0 | https://github.com/tauri-apps/tao |
| `tar` | 0.4.46 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/composefs/tar-rs |
| `tauri` | 2.11.5 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/tauri-apps/tauri |
| `tauri-plugin-updater` | 2.10.1 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/tauri-apps/plugins-workspace |
| `tauri-runtime` | 2.11.3 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/tauri-apps/tauri |
| `tauri-runtime-wry` | 2.11.4 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/tauri-apps/tauri |
| `tauri-utils` | 2.9.3 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/tauri-apps/tauri |
| `tempfile` | 3.27.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/Stebalien/tempfile |
| `tendril` | 0.5.1 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/servo/html5ever |
| `thiserror` | 1.0.69 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/dtolnay/thiserror |
| `thiserror` | 2.0.18 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/dtolnay/thiserror |
| `time` | 0.3.53 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/time-rs/time |
| `time-core` | 0.1.9 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/time-rs/time |
| `tinystr` | 0.8.3 | macOS, Linux, Windows | Unicode-3.0 | https://github.com/unicode-org/icu4x |
| `tinyvec` | 1.11.0 | macOS, Linux, Windows | Zlib OR Apache-2.0 OR MIT | https://github.com/Lokathor/tinyvec |
| `tinyvec_macros` | 0.1.1 | macOS, Linux, Windows | MIT OR Apache-2.0 OR Zlib | https://github.com/Soveu/tinyvec_macros |
| `tokio` | 1.52.3 | macOS, Linux, Windows | MIT | https://github.com/tokio-rs/tokio |
| `tokio-rustls` | 0.26.4 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/rustls/tokio-rustls |
| `tokio-util` | 0.7.18 | macOS, Linux, Windows | MIT | https://github.com/tokio-rs/tokio |
| `toml` | 1.1.2+spec-1.1.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/toml-rs/toml |
| `toml_datetime` | 1.1.1+spec-1.1.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/toml-rs/toml |
| `toml_parser` | 1.1.2+spec-1.1.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/toml-rs/toml |
| `toml_writer` | 1.1.1+spec-1.1.0 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/toml-rs/toml |
| `tower` | 0.5.3 | macOS, Linux, Windows | MIT | https://github.com/tower-rs/tower |
| `tower-http` | 0.6.11 | macOS, Linux, Windows | MIT | https://github.com/tower-rs/tower-http |
| `tower-layer` | 0.3.3 | macOS, Linux, Windows | MIT | https://github.com/tower-rs/tower |
| `tower-service` | 0.3.3 | macOS, Linux, Windows | MIT | https://github.com/tower-rs/tower |
| `tracing` | 0.1.44 | macOS, Linux, Windows | MIT | https://github.com/tokio-rs/tracing |
| `tracing-core` | 0.1.36 | macOS, Linux, Windows | MIT | https://github.com/tokio-rs/tracing |
| `tray-icon` | 0.24.1 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/tauri-apps/tray-icon |
| `try-lock` | 0.2.5 | macOS, Linux, Windows | MIT | https://github.com/seanmonstar/try-lock |
| `twox-hash` | 2.1.2 | macOS, Linux, Windows | MIT | https://github.com/shepmaster/twox-hash |
| `typeid` | 1.0.3 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/dtolnay/typeid |
| `typenum` | 1.20.1 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/paholg/typenum |
| `unic-char-property` | 0.9.0 | macOS, Linux, Windows | MIT/Apache-2.0 | https://github.com/open-i18n/rust-unic/ |
| `unic-char-range` | 0.9.0 | macOS, Linux, Windows | MIT/Apache-2.0 | https://github.com/open-i18n/rust-unic/ |
| `unic-common` | 0.9.0 | macOS, Linux, Windows | MIT/Apache-2.0 | https://github.com/open-i18n/rust-unic/ |
| `unic-ucd-ident` | 0.9.0 | macOS, Linux, Windows | MIT/Apache-2.0 | https://github.com/open-i18n/rust-unic/ |
| `unic-ucd-version` | 0.9.0 | macOS, Linux, Windows | MIT/Apache-2.0 | https://github.com/open-i18n/rust-unic/ |
| `unicode-ident` | 1.0.24 | macOS, Linux, Windows | (MIT OR Apache-2.0) AND Unicode-3.0 | https://github.com/dtolnay/unicode-ident |
| `unicode-normalization` | 0.1.25 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/unicode-rs/unicode-normalization |
| `unicode-segmentation` | 1.13.3 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/unicode-rs/unicode-segmentation |
| `universal-hash` | 0.6.1 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/RustCrypto/traits |
| `untrusted` | 0.9.0 | macOS, Linux, Windows | ISC | https://github.com/briansmith/untrusted |
| `url` | 2.5.8 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/servo/rust-url |
| `urlpattern` | 0.3.0 | macOS, Linux, Windows | MIT | https://github.com/denoland/rust-urlpattern |
| `utf8_iter` | 1.0.4 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/hsivonen/utf8_iter |
| `utf8parse` | 0.2.2 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/alacritty/vte |
| `uuid` | 1.23.4 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/uuid-rs/uuid |
| `walkdir` | 2.5.0 | macOS, Linux, Windows | Unlicense/MIT | https://github.com/BurntSushi/walkdir |
| `want` | 0.3.1 | macOS, Linux, Windows | MIT | https://github.com/seanmonstar/want |
| `web_atoms` | 0.2.5 | macOS, Linux, Windows | MIT OR Apache-2.0 | https://github.com/servo/html5ever |
| `webkit2gtk` | 2.0.2 | Linux | MIT | https://github.com/tauri-apps/webkit2gtk-rs |
| `webkit2gtk-sys` | 2.0.2 | Linux | MIT | https://github.com/tauri-apps/webkit2gtk-rs |
| `webpki-roots` | 1.0.8 | macOS, Linux, Windows | CDLA-Permissive-2.0 | https://github.com/rustls/webpki-roots |
| `webview2-com` | 0.38.2 | Windows | MIT | https://github.com/wravery/webview2-rs |
| `webview2-com-sys` | 0.38.2 | Windows | MIT | https://github.com/wravery/webview2-rs |
| `winapi-util` | 0.1.11 | Windows | Unlicense OR MIT | https://github.com/BurntSushi/winapi-util |
| `window-vibrancy` | 0.6.0 | macOS, Windows | Apache-2.0 OR MIT | https://github.com/tauri-apps/tauri-plugin-vibrancy |
| `windows` | 0.61.3 | Windows | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `windows` | 0.62.2 | Windows | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `windows-collections` | 0.2.0 | Windows | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `windows-collections` | 0.3.2 | Windows | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `windows-core` | 0.61.2 | Windows | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `windows-core` | 0.62.2 | Windows | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `windows-future` | 0.2.1 | Windows | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `windows-future` | 0.3.2 | Windows | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `windows-link` | 0.1.3 | Windows | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `windows-link` | 0.2.1 | Windows | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `windows-native-keyring-store` | 1.1.0 | Windows | MIT OR Apache-2.0 | https://github.com/open-source-cooperative/windows-native-keyring-store |
| `windows-numerics` | 0.2.0 | Windows | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `windows-numerics` | 0.3.1 | Windows | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `windows-result` | 0.3.4 | Windows | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `windows-result` | 0.4.1 | Windows | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `windows-strings` | 0.4.2 | Windows | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `windows-strings` | 0.5.1 | Windows | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `windows-sys` | 0.52.0 | Windows ARM64 | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `windows-sys` | 0.59.0 | Windows | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `windows-sys` | 0.60.2 | Windows | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `windows-sys` | 0.61.2 | Windows | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `windows-targets` | 0.52.6 | Windows | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `windows-targets` | 0.53.5 | Windows | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `windows-threading` | 0.1.0 | Windows | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `windows-threading` | 0.2.1 | Windows | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `windows-version` | 0.1.7 | Windows | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `windows_aarch64_msvc` | 0.52.6 | Windows ARM64 | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `windows_aarch64_msvc` | 0.53.1 | Windows ARM64 | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `windows_x86_64_msvc` | 0.52.6 | Windows x64 | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `windows_x86_64_msvc` | 0.53.1 | Windows x64 | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `winnow` | 1.0.3 | macOS, Linux, Windows | MIT | https://github.com/winnow-rs/winnow |
| `wnaf` | 0.14.0 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/elliptic-curves |
| `writeable` | 0.6.3 | macOS, Linux, Windows | Unicode-3.0 | https://github.com/unicode-org/icu4x |
| `wry` | 0.55.1 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/tauri-apps/wry |
| `x11` | 2.21.0 | Linux | MIT | https://github.com/AltF02/x11-rs |
| `x11-dl` | 2.21.0 | Linux | MIT | https://github.com/AltF02/x11-rs |
| `xattr` | 1.6.1 | macOS, Linux | MIT OR Apache-2.0 | https://github.com/Stebalien/xattr |
| `yoke` | 0.8.3 | macOS, Linux, Windows | Unicode-3.0 | https://github.com/unicode-org/icu4x |
| `zbus` | 5.17.0 | Linux | MIT | https://github.com/z-galaxy/zbus/ |
| `zbus-secret-service-keyring-store` | 1.0.0 | Linux | MIT OR Apache-2.0 | https://github.com/open-source-cooperative/zbus-secret-service-keyring-store |
| `zbus_names` | 4.3.3 | Linux | MIT | https://github.com/z-galaxy/zbus/ |
| `zerofrom` | 0.1.8 | macOS, Linux, Windows | Unicode-3.0 | https://github.com/unicode-org/icu4x |
| `zeroize` | 1.9.0 | macOS, Linux, Windows | Apache-2.0 OR MIT | https://github.com/RustCrypto/utils |
| `zerotrie` | 0.2.4 | macOS, Linux, Windows | Unicode-3.0 | https://github.com/unicode-org/icu4x |
| `zerovec` | 0.11.6 | macOS, Linux, Windows | Unicode-3.0 | https://github.com/unicode-org/icu4x |
| `zip` | 4.6.1 | macOS, Linux, Windows | MIT | https://github.com/zip-rs/zip2 |
| `zmij` | 1.0.21 | macOS, Linux, Windows | MIT | https://github.com/dtolnay/zmij |
| `zvariant` | 5.13.0 | Linux | MIT | https://github.com/z-galaxy/zbus/ |
| `zvariant_utils` | 3.5.0 | Linux | MIT | https://github.com/z-galaxy/zbus/ |
