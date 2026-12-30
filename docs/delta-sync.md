# Delta-Übertragung beim lokalen Update

Das [normale lokale Update](local-sync.md) kann bei vorhandenen, gleich großen
Dateien ab 16 MiB die Schreibmenge am Ziel senken. Der Core prüft die Möglichkeit
automatisch für `Portable` mit Quarantäne und privatem Staging. Er verwendet
APFS-Klone unter macOS oder Reflinks auf Btrfs und dafür formatiertem XFS unter
Linux. Fehlt die passende Klonbasis, läuft die bestehende Vollkopie.

Der Core öffnet die bestätigte Altversion lesend am gehaltenen Ziel-Elternordner.
Der Klon bekommt einen exklusiven Namen im privaten Staging desselben Volumes.
Doppeldecker vergleicht Quelle und Klon in Blöcken von 128 KiB am gleichen
Dateioffset und schreibt nur Blöcke mit abweichenden Bytes. Auch beim
Schnellvergleich liest der Core den fertigen Klon vollständig zurück und prüft
seinen BLAKE3-Digest gegen den tatsächlich gelesenen Quellstrom. Bei Inhaltsvergleich
bleibt zusätzlich dessen Bindung an die Vorschau wirksam.

Auf APFS setzt der Core frische Zeitstempel im privaten Staging. Klone mit Flags
oder erweiterten Attributen wie einem Resource Fork werden verworfen. Eine von
macOS vergebene Herkunftsmarkierung darf nur bytegleich zu der einer regulären
Neuanlage im selben Staging bestehen bleiben. Bei Reflinks unter Linux erhält die
Tempdatei nur Datenextents vom bisherigen Ziel. Der
Staging-Helfer wendet auf beiden Plattformen die Vererbung aus dem Ziel-Elternordner
an. Die reguläre Metadatenphase übernimmt Quellrechte und Änderungszeit. Danach
folgen die vorhandene Identitätsprüfung, der Dateiflush, die Quarantäne und der
exklusive Commit. Abbruch vor dem Commit erhält die alte Fassung im Ziel.

Hardlink-Basen und Basen mit unbelegten Dateibereichen verwenden die Vollkopie.
Dasselbe gilt für neue, kleinere und unterschiedlich große Dateien. Remote-Sync,
spiegelnde oder bidirektionale Läufe, Läufe ohne Sicherung und native
Metadatenprofile verwenden ihre bisherigen Übertragungspfade. Fehlschläge der
Klonfunktion wegen fehlender Unterstützung fallen auf Vollkopie zurück. Kann ein
angelegter Klon dabei nicht sicher entfernt werden, stoppt der Lauf mit Recoverypfad.

Der Vorteil betrifft die Menge der geschriebenen Dateidaten. Der Vergleich liest die Quelle und den Klon
vollständig. Dazu kommt die Inhaltsprüfung. Eine Einfügung kann die folgenden
Offsets verschieben und damit viele Blöcke ändern. Die Laufzeit hängt daher von
Änderungsmuster, Lesegeschwindigkeit und Schreibkosten ab. Fortschritt und Audit
zählen weiterhin die logische Dateigröße. Platzprüfung und Vorschau kalkulieren
weiterhin eine Vollkopie, damit der bestätigte Lauf Platz für den Rückfallpfad hat.

## Vergleich mit rsync

[rsync](https://rsync.samba.org/tech_report/node2.html) kann mithilfe rollender
Prüfsummen auch verschobene Blöcke wiederfinden. Bei zwei lokalen Pfaden verwendet
es [standardmäßig ganze Dateien](https://download.samba.org/pub/rsync/rsync.1#opt--whole-file).
Doppeldecker braucht für sein lokales Verfahren weder ein zusätzliches Programm
noch einen Hintergrunddienst. Bei einem geänderten Dateianfang mit nachfolgenden
Verschiebungen kann der Vergleich an festen Positionen deutlich mehr schreiben.

## Prüfung

Der Coretest `delta_sync_schreibt_nur_abweichende_bloecke_und_sichert_alte_version`
aktualisiert eine 16-MiB-Datei mit Änderungen in zwei Blöcken. Er erfasst die
Schreibvorgänge am Klon und prüft den vollständigen Inhalt, die Metadaten und die
unveränderte Altversion in der Quarantäne. Die Läufe auf APFS und Btrfs am 2026-12-29 schrieben jeweils
256 KiB von 16 MiB. Das sind 98,44 Prozent weniger geschriebene Dateidaten auf
Anwendungsebene. Die Zahl erfasst weder Dateisystem-Metadaten noch physische
Schreibvorgänge auf dem Laufwerk. Weitere Fälle prüfen Vollkopie bei alten APFS-xattrs, Abbruch und
Zieldrift während der Übertragung.
