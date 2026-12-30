# Rekursive Suche

Die Lupe einer Pane oder `⌘/Ctrl+Shift+F` öffnet die Suche ab dem aktuellen
Ordner. Sie prüft Einträge in diesem Ordner und seinen Unterordnern. Ohne
Platzhalteroption sucht sie einen wörtlichen Namensteil. Mit der Option prüft
sie wie Favenios Namensmuster den ganzen Dateinamen. `*` steht für beliebig
viele Zeichen, `?` für ein Zeichen. Beispielsweise findet `*.pdf` Dateien mit
der Endung `.pdf`. Groß-/Kleinschreibung und versteckte Namen sind wählbar.
Kanonisch gleichwertige Unicode-Schreibweisen finden dieselben Namen. Die
angezeigten Pfade behalten die Originalschreibweise.

Unter **Weitere Filter** lassen sich Typ, minimale und maximale Dateigröße
in Byte, ein Bereich von Änderungstagen und wörtlicher Text im Dateiinhalt
kombinieren. Ein nicht ausgefülltes Namensfeld lässt sich allein mit diesen
Filtern verwenden. Beide Kalendergrenzen schließen den gewählten Tag in
der lokalen Zeitzone ein. Bei der Inhaltssuche prüft Doppeldecker reguläre
UTF-8-Textdateien bis 2 MiB vollständig. Die Option zur Groß-/Kleinschreibung
gilt auch für den Inhalt. Unbelegte Größen oder Änderungszeiten erscheinen
als Auslassung, wenn sie für einen Filter benötigt werden. Die Suchfunktionen
sind in Doppeldeckers VFS integriert und laufen ohne Favenio-Installation.

## Treffer weiterverwenden

**Zu den Dateiansichten** lässt einen laufenden Scan im Fenster weiterarbeiten.
**Suchergebnisse** bei der betreffenden Pane öffnet dieselbe Ergebnisliste mit
Suchort, Filtern, Ergebnisseite und Auswahl erneut. Pro Pane bleibt der zuletzt
gestartete Suchlauf bis zum nächsten Lauf oder bis zum Schließen des Fensters
erreichbar. **Schließen** und Escape fordern bei einem laufenden Scan zusätzlich
den Abbruch an.

Ein Treffer öffnet seinen Elternordner und markiert den Namen. Die normale
Pane lädt den Ordner neu, schaltet bei Bedarf versteckte Namen sichtbar und leert
den Schnellfilter. **Informationen** öffnet die Dateiinformationen eines
markierten Treffers über denselben Weg. Mehrere Treffer lassen sich über
Kontrollkästchen oder **Alle Treffer auswählen** seitenübergreifend markieren.
**In andere Pane kopieren** oder F5 reiht reguläre Dateien und Ordner über
die normale Kopierfunktion ein. Kopierte Ordner schließen ihre Unterordner
ein. Die Auswahl zeigt, wie viele markierte Links oder Spezialdateien die
Kopie auslässt. Die Queue erhält Auswahlen mit verschiedenen Elternordnern in Gruppen
und verwendet ihre regulären Konfliktentscheidungen.

Vor einer Trefferaktion liest das Backend die Eltern der ausgewählten Namen
frisch, prüft die beobachteten Merkmale und bindet sich an die ursprüngliche
Profilsitzung. Gelöschte oder anhand der verfügbaren Merkmale veränderte
Treffer werden dabei gemeldet. Die Kopieroperation prüft anschließend ihre
eigenen Quellen und Zielkonflikte. Zeitgleiche Änderungen zwischen diesen
Schritten unterliegen dem normalen Vertrag des jeweiligen Providers.

## Lesender Vertrag

`core::name_search` enthält den iterativen Walker und typisierte Ergebnisdeltas.
Lokale und generische Remote-Reader verwenden `Vfs::list_complete`. SFTP
verwendet dessen typisiertes interaktives Best-Effort-Listing mit Prüfung
beobachteter Elternsymlinks. Sitzungsgeneration, Profilrevision und gehaltene
Providerverbindung bleiben über die gemeinsame Lese-Endpunktbindung geprüft.
Ein Verbindungswechsel beendet den Lauf.

Die Inhaltssuche filtert zuerst Namen und Metadaten. Für den verbleibenden
Kandidaten öffnet sie einen frischen gebundenen Lesekontext wie bei den
interaktiven Dateiübertragungen. Sie prüft Größe, Dateityp und die verfügbaren
Versionsmerkmale vor und nach dem Lesen. Fehlende Lesebelege, zu große Dateien,
Binärdaten und andere nicht als UTF-8-Text lesbare Dateien stehen in der
Teilbilanz. SFTP prüft Pfade und Inhalte nach Best Effort. Ein gleichzeitiger
unbeobachteter Austausch mit identischen gemeldeten Merkmalen kann bei
pfadbasierten Providern unerkannt bleiben. Die Suche selbst besitzt keine
Mutationsfreigabe und führt keine Schreibproben aus.

Symlinks können einen Namenstreffer liefern. Der Walker steigt nur in echte
Verzeichnisse ab. Nicht eindeutig dekodierte oder als einzelner Name nicht
adressierbare Einträge werden mit dem sicheren Elternpfad bilanziert.
Listingfehler und unvollständige Listings bleiben sichtbar. Unabhängige
Unterordner können weitere Treffer liefern.

## Aufwand und Abbruch

Pro Lauf gelten 250.000 geprüfte Einträge, 25.000 Verzeichnislistings im
Walker und 5.000 Treffer. Der Stapel wartet auf höchstens 25.000 Verzeichnisse
bei maximal 512 Ebenen. Trefferpfade und wartende Verzeichnispfade haben je
16 MiB Pfadbudget. Die Inhaltssuche begrenzt zusätzlich die Leseversuche
auf 2.500 Dateien und 256 MiB. Die Provider behalten ihre eigenen
Antwortgrenzen und Anforderungen an vorbereitende Lesezugriffe. Erreichte
Suchgrenzen beenden den Lauf mit sichtbarer Teilbilanz. Alle Auslassungen und
Fehler werden gezählt. Höchstens 100 pfadgenaue Details werden gehalten und
angezeigt. Jede Ergebnisseite zeigt höchstens 100 Treffer.

Ein Fensterslot verarbeitet jeweils eine Suche mit eigenem Abbruchsignal.
Provideranfragen laufen nacheinander. Die Dateioperations-Queue und andere
Fenster bleiben unabhängig. Fortschritt wird ungefähr zehnmal je Sekunde
ausgegeben. Ab 100 neuen Treffern oder beim Endzustand wird sofort gesendet.
Abbruchprüfungen liegen zwischen Einträgen, zwischen Leseabschnitten und
vor beziehungsweise nach Provideraufrufen. Ein laufender blockierender
Providerzugriff kann bis zu seiner Zeitgrenze weiterlaufen. Clienttoken,
Laufkennung und Fensterbindung ordnen verspätete Ereignisse dem richtigen
Lauf zu.
