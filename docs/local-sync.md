# Normaler lokaler Sync

Stand: 2026-12-29. Der normale lokale Start unterstützt AddOnly und Update über
eine backendgebundene Vorbereitung und die eigene Fensterqueue. Bei geeigneten
großen lokalen Aktualisierungen kann der [Delta-Sync](delta-sync.md) die
Schreibmenge senken.

## Frühere Versionen und große Datenmengen

Beim Aktualisieren oder Spiegeln eines lokalen Ziels sichert Doppeldecker
standardmäßig die bisherigen Fassungen, sofern das Ziel das unterstützt.
Nach dem Lauf führt „Wiederherstellen…“ direkt zur Sicherung. Später öffnet
„Gehe zu → Frühere Versionen wiederherstellen“ die Sicherungen des aktuellen
Zielordners. Die Übersicht zeigt Datum und Dateigrößen. Dort lässt sich eine
Sicherung öffnen und nach Bestätigung endgültig löschen. Es gibt keine
automatische Löschung. Der Hinweis in der Seitenleiste erscheint nur bei Prüfbedarf
oder ab insgesamt 1 GiB gesicherter Dateiinhalte am Ziel. Der tatsächlich
belegte Platz kann etwa bei komprimierten Dateien abweichen.

Wer für große Datenmengen Platz sparen will, kann unter „Wirkung“ **Ohne Sicherung synchronisieren** wählen. Dann ersetzt Doppeldecker die alten
Fassungen endgültig. Beim Spiegeln entfernt es außerdem die in der Vorschau
genannten zusätzlichen Zieleinträge endgültig. Die Vorschau verlangt dafür
eine ausdrückliche Bestätigung. Bestehende Sicherungen bleiben erhalten.

Die Wahl gilt nur für diesen Einweg-Lauf, auch beim Herunterladen auf ein
lokales Ziel. Sie wird beim Schließen, beim Wechsel der Ordner, der Richtung
oder der Wirkung zurückgesetzt und nicht in Vorlagen gespeichert. Ein bereits
eingereihter Auftrag zeigt die Wahl weiterhin an und erfordert nach einem
Neustart eine neue Bestätigung. Reines Hinzufügen braucht keine Sicherung.
Bidirektionaler Sync und der strikte Assistent bleiben unverändert.

## Bedienung und Wirkung

Die automatisch aktualisierte Vorschau liest ausschließlich. „Testlauf simulieren“
reiht ausdrücklich eine Simulation ohne Schreibwirkung ein, auch innerhalb einer
markierten Testsandbox. „Sync-Ausführung vorbereiten“ prüft den echten lokalen
Auftrag und zeigt Quelle, Ziel, neue Dateien, Ersetzungen, Metadatenänderungen,
Auslassungen und Platzbedarf vor dem Start.
Vorschau und Simulation binden ein unterhalb der Sandbox eingehängtes Zielvolume
gesondert; dessen Fähigkeiten stammen nicht vom äußeren Sandbox-Mount.

AddOnly fügt ausschließlich Fehlendes hinzu. Es benötigt keine Laufphrase, keine
Quarantäne und keine Schreibrechte im Geschwisterordner des Ziels. Der vorhandene
Bestand bleibt erhalten. Der schnelle Vergleich nach Größe und Änderungszeit
ist der Standard für Portable. BLAKE3 liest zusätzlich die Inhalte und erkennt
Unterschiede bei gleichen Metadaten. Vor Ersetzungen und Änderungen bestehender
Metadaten wird die konkrete Wirkung bestätigt. Bei abgesicherten Zielen gehen alte
Dateiversionen vor ihrer Ersetzung in die manifestierte Quarantäne. Die begrenzte
Best-Effort-Klasse erklärt stattdessen jede dauerhafte Ersetzung ausdrücklich.
Ein Sync bleibt kein Backup.

Vorbereitung, laufender Status, Ergebnis und Queue unterscheiden abgesicherte
Ausführung, Best-Effort-Ausführung, echten Sandbox-Test und Simulation.
Abbruch bilanziert bereits abgeschlossene Kopien;
die ursprünglichen Endpunkte und der Versuch bleiben auch nach Navigation gebunden.

## Backendbindung und Neustart

Das Frontend erhält nur die darstellbare Vorschau. Es liefert beim Enqueue deren
backendseitigen Digest und die wirkungsbezogene Zustimmung zurück. Quelle, Ziel,
Optionen und ausführbarer Plan stammen aus der gehaltenen Vorbereitung. Sie hält
Root- und vorhandene Eltern-Deskriptoren, Mount-Identitäten und vollständige
Listing-Proofs. Der Digest bindet zusätzlich die konkrete Neunamen-Commitklasse,
Datei- und Verzeichnis-Flushzusagen sowie die Zahl dauerhafter Ersetzungen. Vor
Bestätigung und Wirkung werden Roots, Fähigkeiten, Listings, Plan, Ablaufzeit und
freier Platz erneut geprüft. Ein Zielbaum mit abweichenden eingehängten Untervolumes
wird vor Wirkung abgelehnt; ein Rootpfad allein erteilt dafür keine Freigabe.

Vorbereitung, Verwerfen und Enqueue laufen außerhalb des GUI-Threads. Ein verworfener
Scan kann keinen neueren Slot ersetzen. Die Reihenfolge von Journalcommit und
RAM-Beleg verhindert, dass ein schneller Worker einen gerade bestätigten Auftrag
ohne dessen gehaltene Roots startet. Jede Fensterqueue besitzt ihre eigenen Belege.

Journalversion 23 speichert `LocalSync` als geheimnisfreie Absicht. Ein optionaler
Ausführungshinweis dient ausschließlich der Anzeige. Permits, Handles
und Zustimmung werden nicht persistiert. Fehlt der RAM-Beleg nach einem Neustart
oder einer erneuten Prüfung, bereitet der Worker frisch vor und wartet auf einen
neuen Wirkungsdialog. Auch bei gleichem Plan wird kein dauerhaftes Schreibrecht
aus dem Journal abgeleitet. Alte `Sync`-Einträge ohne Sandbox bleiben Simulationen.

`Running` wird vor der ersten Mutation dauerhaft geschrieben. Der terminale
Queuecommit folgt vor dem Abschlussaudit; Fehler erhalten die vorhandene
Recoverybilanz. Privates C2-Staging gehört zur verursachenden Fensterqueue und
Operation. Nach einem Prozessabbruch bleiben unvollständige Zwischenstände als
Recoverypfade sichtbar; das Journal erteilt kein Recht zur blinden Wiederholung.
Ist privates Staging auf dem Ziel nicht verfügbar, registriert der Core vor der
Tempanlage einen privaten Recoveryintent im geschützten Queueverzeichnis. Nach
Neustart zeigt nur die verursachende Queue den Kandidaten, einen möglichen
AppleDouble-Begleiter und das zu prüfende Endziel. Dieser Index erlaubt weder
Wiederholung noch Löschen und wird erst nach belegtem Abschluss und Abwesenheit
der Zwischenstände entfernt. Eine schwache Ausführung ohne geschützten
Recoverybereich wird vor ihrer ersten Schreibwirkung abgelehnt.
Ein später belegter Drift oder eine Kollision führt vor weiterer
Wirkung zu einer konkreten Fehlermeldung und neuer Vorbereitung.

## Begrenzte Best-Effort-Ziele

Die Klasse wird am gehaltenen konkreten Ziel bestimmt. macOS-exFAT besitzt keinen
atomaren No-Replace-Commit; Linux-exFAT mit nativem Treiber besitzt ihn. Fehlende
Datei- und Verzeichnis-Flushzusagen werden davon unabhängig angezeigt. Auch ohne
Zusage versucht der Core beide Flushs. Nur maschinenlesbar nicht unterstützte
Operationen dürfen im bestätigten schwachen Profil weiterlaufen; I/O-, Platz-,
Rechte- und unklare Wirkungsfehler bleiben Fehler. Ein bereits wirksamer Rename mit
anschließendem Syncfehler gilt niemals als mutationsfreie Ablehnung.

Neue Dateien und dauerhafte Ersetzungen verwenden dieselben Commithelfer wie
interaktive Dateioperationen: vollständiger frischer Elternbestand, konservative
Case-/Unicode-Kollisionsprüfung, genau ein Rename und Namens-, Typ- und Größenprüfung.
Der Inhaltsmodus prüft zusätzlich die Prüfsumme.
Der Temp darf dabei einen anderen Elternordner besitzen. Nach verlorener Antwort
folgt nur Zustandsklärung, kein mutierender Blind-Retry. Das verbleibende Rennen
zwischen Zielcheck und gewöhnlichem Rename wird vorab erklärt. Eine erkennbare
späte Kollision oder Inhaltsdrift stoppt vor weiterer Wirkung.

Bei einer schwachen Update-Ausführung nennt der Dialog Zahl und Ziele der
dauerhaften Ersetzungen zuerst. Die Zustimmung erklärt ausdrücklich, dass für
diese alten Versionen keine Quarantäne oder Wiederherstellung bereitsteht.
Vorschau und Ergebnis unterscheiden geplante und tatsächlich abgeschlossene
dauerhafte Ersetzungen. Additionen benötigen auch hier keine Zufallsphrase.

`Portable` bilanziert nicht darstellbare POSIX-Rechte pfadgenau. Die Profilzeile
nennt die fehlende Rechteübertragung; Vorschau und Abschluss zeigen auch unter
`Portable` die Auslassungszahl. `NativeBestEffort` überträgt nur die am Ziel
nachgewiesenen Metadatenklassen; eine ACL ohne passenden
Rechtevertrag wird ausgelassen. `NativeStrict` wird niemals still herabgestuft.
Bei schwachen Commits bleiben Case-/Unicode-äquivalente Namen sichtbare Konflikte.
Ein abgesicherter lokaler Commit prüft zusätzlich per Stat, ob die andere
Schreibweise tatsächlich einen vorhandenen Namen trifft: Auf case-sensitivem
ext4 bleiben verschiedene Schreibweisen eigenständige Dateien. Unabhängige
Additionen bleiben ausführbar.

## Grenzen

Im abgesicherten Modus verwendet Mirror seinen eigenen vorbereiteten Plan mit vollständigem Zweitscan,
Quarantäne und einer konkreten Wirkungsbestätigung. Der schnelle Vergleich bindet
die vollständigen Metadaten zur Entfernung vorgesehener Teilbäume. Hohe Entfernungszahlen und
-anteile sowie eine leere Quelle erzeugen sichtbare Warnungen, keine festen
50-/100-Eintrags- oder 5-/25-Prozent-Sperren. Unvollständige Scans und ausgelassene
problematische Einträge erteilen weiterhin keine Entfernungsfreigabe.
Eine Umgebungsvariable allein erteilt keinem Modus Schreibrechte.

Git-Unterbäume und HOME sind mit konkreten Bereichswarnungen nutzbar. Für HOME
liegt die Quarantäne im reservierten direkten Unterordner
`.doppeldecker-quarantine`; dieser wird bei Sync auf beiden Seiten ausdrücklich
ausgeschlossen. Andere Ziele behalten die Geschwisterquarantäne. Der reservierte
Bereich bleibt in der normalen Dateiansicht sichtbar und ist nicht global
versteckt. Die Dateisystemwurzel `/` bleibt als Ganzbaumziel gesperrt.

Auch strikte lokale, Remote- und bidirektionale Starts bestätigen die konkrete
Wirkung ohne Laufphrase oder eine behauptete externe Backupprobe. Quarantäne und
Restore-Probe der abgesicherten Ersetzungsklasse bleiben erforderlich. Die
Backendvorbereitung hält weiterhin Roots, vollständige Bestandsbelege, Digest und
einmaliges Permit; Wiederaufnahme nach Neustart bereitet frisch vor und zeigt
einen einzigen neuen Wirkungsdialog.

GUI-Schreibtests verwenden weiterhin ausschließlich den markierten Sandbox-Launcher.
Auch die Vorbereitung mit eigener Restore-Probe bleibt dort an denselben gehaltenen
Marker-Root gebunden. Der normale Produktweg wird nicht durch die Testvariable
aktiviert.

## Prüfung und Reviewzuordnung

Gezielte Corefälle prüfen Additionen ohne Phrase und Geschwister-Schreibrecht,
leere und gleiche Bäume, überlappende Roots und den Austausch beider Wurzeln,
Update mit gleicher Größe/Zeit und anderem Inhalt, Zustimmung, Quarantäne,
Drift, späte Kollision, Abbruch vor Wirkung und nach Teilwirkung, Queue-Reopen
und einen echten Kindprozessabbruch
mitten in der Übertragung samt Wiederfinden des privaten Stagings. Appfälle prüfen
Vorbereitungsbesitz, Fenstertrennung und Fehlercodes. Browserfälle prüfen beide
Themes bei kleinem Fenster, Tastatur/Escape, ContentHash, Simulation, den
Reopen-Dialog und verspätete Antworten. Vollständige Core-/App-/CLI-Gates sowie
der isolierte Linux-Gegenlauf ergänzen diese Fälle.

Eigene APFS-/ext4- und exFAT-Images auf beiden Plattformen belegen seit 2026-10-17
Additionen, Update bei gleicher Größe/Zeit und anderem Inhalt, Quarantäne oder
dauerhafte Ersetzung, Metadatenprofile, normalisierte Namenskollisionen und
Elterntausch während der Übertragung. Ein tatsächlich abgebrochener Kindprozess
und Queue-Reopen finden schwache Temp-/AppleDouble-Reste wieder, ohne sie blind zu
wiederholen. Die Mounttests laufen nur nach ausdrücklichem Opt-in mit eigenem
Marker; ihre normalen Gateeinträge bleiben ignoriert. Vollständige Headless-Gates
auf macOS und in einer isolierten Linuxkopie sind ergänzend grün.

Dies ist eine Deltaprüfung des normalen lokalen Starts, kein neuer Vollreview der
übergeordneten CodeQA-Bereiche. Die historischen Bereichshashes werden dadurch
nicht aktualisiert; die offenen Ganzbereiche und der Querschnitt bleiben offen.
Die native macOS-Abnahme im markierten Testbereich belegt beide Themes bei
760 × 480 Pixeln, Escape und Tastaturstart, AddOnly mit Unterbaum, wirkungsfreie
Simulation, Update bei gleicher Größe/Zeit, Quarantäne und Drift, reine
Metadatenänderungen sowie frische Bestätigung nach echtem App-Neustart aus
`Pending` und bereits wartender Zustimmung. Die verlorene lokale Vorbereitung
wird als solche erklärt und erst über „Neu prüfen“ erneut vorbereitet. Der lange
Dialog ist per Tastatur scrollbar. Ein Abbruch nach 25 von 2.000 Dateien erhält
alle Quellen; Navigation und eine parallel abgeschlossene F5-Kopie im zweiten
Fenster bleiben möglich. Die interaktive Linux-GUI-Abnahme ist weiterhin offen;
der isolierte Linux-Gegenlauf prüft den Core und die App headless.

Die native AP03B-Abnahme vom 2026-10-18 belegt zusätzlich den abgesicherten
APFS-Start und exFAT-Best-Effort-Additionen, beide Themes bei 760 × 480 Pixeln,
Escape und Tastaturstart, sichtbare Portable-Auslassungen, dauerhafte Update-
Ersetzung bei gleicher Größe/Zeit und den Driftstopp vor Wirkung. Nach echtem
App-Neustart aus `Pending` sowie erneut aus wartender Zustimmung bleibt die neue
Datei bis zur frischen Bestätigung aus. Die Simulation gegen das eingehängte
exFAT-Ziel bleibt wirkungsfrei. Der abschließende unveränderte Produktbuild bestand
den vollständigen Block; eigenes App-/Image-Cleanup und Ressourcenfreigabe sind
bestätigt.
