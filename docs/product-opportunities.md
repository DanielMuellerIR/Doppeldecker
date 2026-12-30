# Spätere Produkt- und Performancechancen

Stand: 2026-12-29. Diese Ideen sind keine Releasepflicht. Beauftragte offene Arbeit
steht im [Backlog](../backlog.md), das Releaseziel in der [Roadmap](roadmap.md).
Vor Umsetzung Nutzen, Fertigkriterium und Prüfweg festlegen.

## Alltagsfunktionen

| Idee | Nutzen / Grenze |
| --- | --- |
| Weitere fortsetzbare Provider-Transfers | WebDAV-Downloads verwenden bedingte Bytebereiche. Kompatible FTPS- und SFTP-Server liefern den vollständigen SHA-256 der Quelle. Weitere Server und Remoteziele benötigen belastbare Inhalts- und Tempidentitätsbelege über die Wiederverbindung hinweg. |
| Weitere TAR-Varianten | GNU-Sparse und unbekannte PAX-Erweiterungen benötigen bei konkretem Bedarf einen geprüften Katalog- und Nutzdatenvertrag. |
| Zusätzliche native Metadatenmodelle | Nur nach konkretem Bedarf; [ForkLift-Parität](forklift-parity.md) begrenzt die Releasepflicht. |

## Erweiterungen für große Übertragungen

- Ein konfigurierbares Bandbreitenlimit könnte lange Transfers am NAS mit
  anderen Benutzern teilen. Die Begrenzung sollte pro Warteschlange wirken und
  Pausen und Abbrüche sofort durchlassen.
- Eine wählbare Dateisystemgrenze könnte eingebundene Datenträger vom Scan
  ausnehmen. Ausgelassene Teilbäume müssen auf beiden Seiten von
  Spiegelentfernungen ausgenommen bleiben.
- Für blockweise Netzwerkübertragung braucht die Gegenseite einen verlässlichen
  Blockvergleich und eine Möglichkeit, die neue Datei aus vorhandenen und
  übertragenen Daten zusammenzusetzen. Ein gewöhnlicher Download mit anschließendem
  Vergleich spart keine Netzwerkbytes. Der [lokale Delta-Pfad](delta-sync.md)
  nutzt feste Offsets. Verschobene Bereiche erfordern ein anderes Verfahren.

## Vergleichsmessungen am 2026-12-29

Im Chromium-Testfenster mit 1180 × 760 Pixeln und 1.500 Beispielnamen hielt
die linke Liste zuvor alle 1.500 Zeilen als Seitenelemente vor. Die neue
Oberfläche brauchte 32. Die übrigen Einträge blieben per Scrollen erreichbar.

In zwei Durchgängen mit je 16 Tabs derselben Seite und 5.000 Einträgen je
Ordner belegte der JavaScript-Heap nach der Speicherbereinigung jeweils
12,82 MiB vor und 5,63 MiB nach der Änderung. Bei einem Tab waren es 4,38
beziehungsweise 4,61 MiB. Die Ersparnis entsteht vor allem dadurch, dass
inaktive Tabs ihre Listen freigeben. Die Messung erfasst weder den Speicher
des Rust-Prozesses noch den gesamten Speicher der WebView.

Die beiden ausführbaren Programme für macOS auf Apple Silicon belegten
zusammen 41,34 MiB in der installierten Version 1.1.1 und 39,10 MiB in einem
lokalen optimierten Vergleichsbau. Dieser Vergleich enthält alle Änderungen
und unterschiedliche Signaturen. Der Anteil der unkomprimierten
[Fenstergrafik](../src-tauri/icons/README.md) lässt sich getrennt nachweisen.
Er sank von 4 auf 1 MiB. Die Werte beziehen sich auf die Programmdateien
ohne Paketressourcen und Benutzerdaten.

## Messbare Performancekandidaten

- Kanonische Baumbelege innerhalb derselben Prüfphase gemeinsam verwenden.
- Doppelte Pane-Sortierung und wiederholte Sortierschlüsselbildung vermeiden.
- Linux-Listing mit einem geeigneten Metadatenaufruf je Eintrag.

Vor Optimierung Laufzeit, Spitzen-Speicher, Dateisystem-/Netzwerkbytes,
Provideranfragen, Journalbytes und UI-Frames messen. Große flache/tiefe Bäume,
hohe Netzlatenz und große Queues gehören zur Messung. Keine vermutete
Beschleunigung als Befund ausgeben; Vertragsänderungen ausdrücklich entscheiden.

[Frühere Analyse und Entwürfe](history/product-opportunities-history-2026-10.md).
