    #[test]
    fn geerbter_baseline_besitzer_gibt_den_elternlock_nicht_frei() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("pair.json");
        let mut inherited = BaselineStore::open(&path).unwrap();
        let parent_descriptor = inherited.process_lock.as_ref().unwrap().try_clone().unwrap();
        // Simuliert die abweichende PID eines geerbten Objekts, während ein
        // Deskriptor des ursprünglichen Besitzers dieselbe flock-Bindung hält.
        inherited.lock_owner ^= 1;
        drop(inherited);
        assert_eq!(
            BaselineStore::open(&path).err().unwrap().kind(),
            io::ErrorKind::WouldBlock
        );
        drop(parent_descriptor);
        assert!(BaselineStore::open(&path).is_ok());
    }

    #[test]
    fn baseline_lock_bleibt_von_vorbereitung_bis_zum_lauf_gehalten() {
        let fixture = Fixture::new();
        let baseline_path = fixture._temp.path().join("state/held-pair.json");
        let prepared = prepare_local_bidirectional(
            PairId([93; 16]),
            "Gehaltenes Paar",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        assert!(BaselineStore::open(&baseline_path).is_err());

        let phrase = prepared.preview().confirmation_phrase.clone();
        let run = prepared.confirm(&phrase, false).unwrap();
        assert!(BaselineStore::open(&baseline_path).is_err());
        drop(run);
        assert!(BaselineStore::open(&baseline_path).is_ok());
    }

    fn ignore_progress(_: &crate::Progress) {}

    fn prepare_and_run(
        fixture: &Fixture,
        pair: PairId,
        baseline_path: &Path,
        backup: bool,
    ) -> LocalBidirectionalStats {
        let prepared = prepare_local_bidirectional(
            pair,
            "Testpaar",
            &fixture.left,
            &fixture.right,
            baseline_path,
        )
        .unwrap();
        assert!(prepared.preview().stage_blocker.is_none());
        let phrase = prepared.preview().confirmation_phrase.clone();
        let stats = prepared
            .confirm(&phrase, backup)
            .unwrap()
            .execute(&crate::Cancel::new(), &mut ignore_progress)
            .unwrap();
        finish_bidirectional_run_completion(baseline_path).unwrap();
        stats
    }

    fn prepare_and_run_with_decisions(
        fixture: &Fixture,
        pair: PairId,
        baseline_path: &Path,
        backup: bool,
        resolutions: &[ConflictResolution],
    ) -> LocalBidirectionalStats {
        let prepared = prepare_local_bidirectional_with_decisions(
            pair,
            "Konfliktpaar",
            &fixture.left,
            &fixture.right,
            baseline_path,
            resolutions,
        )
        .unwrap();
        assert!(prepared.preview().stage_blocker.is_none());
        let phrase = prepared.preview().confirmation_phrase.clone();
        let stats = prepared
            .confirm(&phrase, backup)
            .unwrap()
            .execute(&crate::Cancel::new(), &mut ignore_progress)
            .unwrap();
        finish_bidirectional_run_completion(baseline_path).unwrap();
        stats
    }

    fn resolution(path: &str, decision: ConflictDecision) -> ConflictResolution {
        ConflictResolution {
            path: BinaryRelativePath(vec![path.as_bytes().to_vec()]),
            decision,
        }
    }

    /// Testinhalt fester Länge.
    ///
    /// Alle erzeugten Dateien sind gleich groß, damit sich zwei Bäume
    /// ausschließlich im Inhalt unterscheiden. Sonst würde schon der Größenvergleich
    /// die Projektionen auseinanderhalten und der Test bliebe blind dafür, ob die
    /// Recovery wirklich den Inhalt heranzieht.
    fn content(side: &str, index: usize) -> String {
        format!("{side}{index:04}")
    }

    /// Wie eine Pfadsituation vor dem Lauf aussieht. Der Produktionsplan darf
    /// gleichgerichtete Pfade zu einer Projektion bündeln; jede Lage erzeugt aber
    /// mindestens eine sichtbare Wirkung in einem der beiden Bäume.
    #[derive(Clone, Copy, Debug)]
    enum PathSituation {
        OnlyLeft,
        OnlyRight,
        ConflictKeepLeft,
        ConflictKeepRight,
    }

    fn path_situation() -> impl proptest::strategy::Strategy<Value = PathSituation> {
        proptest::prop_oneof![
            proptest::strategy::Just(PathSituation::OnlyLeft),
            proptest::strategy::Just(PathSituation::OnlyRight),
            proptest::strategy::Just(PathSituation::ConflictKeepLeft),
            proptest::strategy::Just(PathSituation::ConflictKeepRight),
        ]
    }

    /// Baut beide Bäume und die passenden Konfliktentscheidungen.
    fn build_situations(
        fixture: &Fixture,
        situations: &[PathSituation],
    ) -> Vec<ConflictResolution> {
        let mut resolutions = Vec::new();
        for (index, situation) in situations.iter().enumerate() {
            let name = format!("datei-{index}");
            match situation {
                PathSituation::OnlyLeft => {
                    write(&fixture.left.join(&name), &content("L", index));
                    // Ohne Baseline ist auch ein einseitig neuer Eintrag ein
                    // Erstkonflikt und braucht eine ausdrückliche Entscheidung.
                    resolutions.push(resolution(&name, ConflictDecision::KeepLeft));
                }
                PathSituation::OnlyRight => {
                    write(&fixture.right.join(&name), &content("R", index));
                    resolutions.push(resolution(&name, ConflictDecision::KeepRight));
                }
                PathSituation::ConflictKeepLeft | PathSituation::ConflictKeepRight => {
                    write(&fixture.left.join(&name), &content("L", index));
                    write(&fixture.right.join(&name), &content("R", index));
                    let decision = if matches!(situation, PathSituation::ConflictKeepLeft) {
                        ConflictDecision::KeepLeft
                    } else {
                        ConflictDecision::KeepRight
                    };
                    resolutions.push(resolution(&name, decision));
                }
            }
        }
        resolutions
    }

    /// So viele unberührte Dateien hält der Zweitlauf-Test vor, damit zwei
    /// Löschungen unter der 5-%-Grenze des Real-Mirrors bleiben.
    const ANCHOR_FILES: usize = 48;

    /// Was im zweiten Lauf mit einem Pfad passiert.
    #[derive(Clone, Copy, Debug)]
    enum SecondRunChange {
        Untouched,
        DeleteLeft,
        DeleteRight,
        ModifyLeft,
        ModifyRight,
    }

    fn second_run_change() -> impl proptest::strategy::Strategy<Value = SecondRunChange> {
        proptest::prop_oneof![
            proptest::strategy::Just(SecondRunChange::Untouched),
            proptest::strategy::Just(SecondRunChange::DeleteLeft),
            proptest::strategy::Just(SecondRunChange::DeleteRight),
            proptest::strategy::Just(SecondRunChange::ModifyLeft),
            proptest::strategy::Just(SecondRunChange::ModifyRight),
        ]
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config {
            // Jeder Fall legt zwei vollständige Bäume an und fährt zwei echte Läufe.
            cases: 16,
            .. proptest::test_runner::Config::default()
        })]

        /// Auch nach einem Teillauf MIT Baseline muss der Recovery-Präfix exakt
        /// die committeten Projektionen treffen.
        ///
        /// Erst der zweite Lauf erzeugt Lösch- und Ersetzungsprojektionen. Genau
        /// die tragen eine Quarantänewirkung: Würde das Resume eine davon
        /// fälschlich als erledigt überspringen, bliebe eine Löschung oder
        /// Ersetzung dauerhaft aus, ohne dass es jemand meldet.
        #[test]
        fn recovery_praefix_bleibt_nach_baseline_exakt(
            changes in proptest::collection::vec(second_run_change(), 1..5),
            committed_share in 0usize..=4,
            running_applied in proptest::bool::ANY,
        ) {
            // Mehr als zwei Löschungen sprengen die 5-%-Grenze des Real-Mirrors;
            // die ist eine eigene Regel und hier nicht der Prüfgegenstand.
            let deletions = changes
                .iter()
                .filter(|change| {
                    matches!(
                        change,
                        SecondRunChange::DeleteLeft | SecondRunChange::DeleteRight
                    )
                })
                .count();
            proptest::prop_assume!(deletions <= 2);

            let fixture = Fixture::new();
            let baseline_path = fixture._temp.path().join("state/property-second.json");

            // Erster Lauf: alle Pfade entstehen links und werden nach rechts
            // gespiegelt. Danach steht eine Baseline, gegen die der zweite Lauf
            // einseitige Änderungen ohne Konflikt einordnen kann.
            let mut first_resolutions = Vec::new();
            // Nie angetastete Ankerdateien. Sie halten beide Bäume nichtleer und
            // den Zielbestand groß genug, damit die getesteten Löschungen unter der
            // 5-%-Mirror-Grenze bleiben. Beide Schranken sind eigene, bereits
            // abgedeckte Sicherheitsregeln und nicht das Thema dieses Tests.
            for anchor in 0..ANCHOR_FILES {
                let name = format!("anker-{anchor}");
                write(&fixture.left.join(&name), "anker");
                first_resolutions.push(resolution(&name, ConflictDecision::KeepLeft));
            }
            for index in 0..changes.len() {
                let name = format!("datei-{index}");
                write(&fixture.left.join(&name), &content("A", index));
                first_resolutions.push(resolution(&name, ConflictDecision::KeepLeft));
            }
            let prepared = prepare_local_bidirectional_with_decisions(
                PairId([202; 16]),
                "Property-Zweitlauf",
                &fixture.left,
                &fixture.right,
                &baseline_path,
                &first_resolutions,
            )
            .unwrap();
            let phrase = prepared.preview().confirmation_phrase.clone();
            prepared
                .confirm(&phrase, true)
                .unwrap()
                .execute(&crate::Cancel::new(), &mut ignore_progress)
                .unwrap();
            // Ein abgeschlossener Lauf lässt sein Journal als gebundenen
            // Abschlussmarker stehen; erst dieser Aufruf gibt den Pfad frei.
            finish_bidirectional_run_completion(&baseline_path).unwrap();

            // Zweiter Lauf: einseitige Änderungen gegen die Baseline.
            for (index, change) in changes.iter().enumerate() {
                let name = format!("datei-{index}");
                match change {
                    SecondRunChange::Untouched => {}
                    SecondRunChange::DeleteLeft => {
                        std::fs::remove_file(fixture.left.join(&name)).unwrap()
                    }
                    SecondRunChange::DeleteRight => {
                        std::fs::remove_file(fixture.right.join(&name)).unwrap()
                    }
                    SecondRunChange::ModifyLeft => {
                        write(&fixture.left.join(&name), &content("L", index))
                    }
                    SecondRunChange::ModifyRight => {
                        write(&fixture.right.join(&name), &content("R", index))
                    }
                }
            }

            let prepared = prepare_local_bidirectional_with_decisions(
                PairId([202; 16]),
                "Property-Zweitlauf",
                &fixture.left,
                &fixture.right,
                &baseline_path,
                &[],
            )
            .unwrap();
            proptest::prop_assert!(
                prepared.preview().stage_blocker.is_none(),
                "die erzeugte Zweitlauflage darf nicht gesperrt sein: {:?}",
                prepared.preview().stage_blocker
            );
            let phrase = prepared.preview().confirmation_phrase.clone();
            let run = prepared.confirm(&phrase, true).unwrap();
            let LocalBidirectionalRun {
            staging: _staging,                store,
                runs,
                run_ordinals,
                ..
            } = run;
            let total = runs.len();
            proptest::prop_assume!(total > 0);
            // Es bleibt absichtlich immer eine nächste Projektion übrig. Nur dann
            // muss Recovery zwischen `Running` vor und nach deren Wirkung
            // unterscheiden; ein vollständig committeter Lauf besitzt diese
            // Mehrdeutigkeit nicht.
            let committed = committed_share % total;
            let mut pending_runs = runs.into_iter().enumerate();

            for (index, single) in pending_runs.by_ref().take(committed) {
                let ordinal = run_ordinals[index];
                store
                    .update_run_journal(|journal| {
                        journal.state = BidirectionalRunState::Running;
                        journal.projections[ordinal].state =
                            BidirectionalProjectionState::Running;
                        Ok(())
                    })
                    .unwrap();
                let result = single.execute(&crate::Cancel::new(), &mut ignore_progress).unwrap();
                store
                    .update_run_journal(|journal| {
                        journal.projections[ordinal].state =
                            BidirectionalProjectionState::Committed;
                        journal.projections[ordinal].quarantine = result.quarantine.clone();
                        Ok(())
                    })
                    .unwrap();
            }

            let (running_index, running) = pending_runs.next().unwrap();
            let running_ordinal = run_ordinals[running_index];
            store
                .update_run_journal(|journal| {
                    journal.state = BidirectionalRunState::Running;
                    journal.projections[running_ordinal].state =
                        BidirectionalProjectionState::Running;
                    Ok(())
                })
                .unwrap();
            if running_applied {
                // Simuliert den Crash nach der Datenwirkung, aber vor dem
                // Journalcommit. Der Quarantänepfad ist zu diesem Zeitpunkt
                // ebenfalls noch nicht in die Projektion zurückgeschrieben.
                running
                    .execute(&crate::Cancel::new(), &mut ignore_progress)
                    .unwrap();
            }

            let journal = store.load_run_journal().unwrap().unwrap();
            let (left_snapshot, right_snapshot) = fixture.snapshots();
            let prefix = recovery_prefix(&journal, &left_snapshot, &right_snapshot).unwrap();
            let expected = committed + usize::from(running_applied);

            proptest::prop_assert_eq!(
                prefix,
                expected,
                "Recovery-Präfix {} weicht vom erwarteten Präfix {} ab ({} committet, Running-Wirkung {}, Änderungen: {:?})",
                prefix,
                expected,
                committed,
                running_applied,
                changes
            );
        }
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config {
            cases: 48,
            // Die Fälle legen echte Verzeichnisbäume an; mehr Fälle kosten spürbar Zeit.
            .. proptest::test_runner::Config::default()
        })]

        /// Der Recovery-Präfix muss exakt die Zahl der tatsächlich committeten
        /// Projektionen treffen.
        ///
        /// `observed_projection_prefix` wählt unter allen passenden Präfixen das
        /// **größte**. Wäre eine geplante Projektion für den Baumvergleich
        /// unsichtbar, träfen zwei Präfixe gleichermaßen zu und das Resume würde
        /// eine nie ausgeführte Projektion als erledigt überspringen — also stillen
        /// Datenverlust erzeugen. Dieser Test führt eine zufällige Anzahl echter
        /// Projektionen aus und verlangt, dass das Resume genau dort wieder
        /// aufsetzt.
        #[test]
        fn recovery_praefix_trifft_genau_die_committeten_projektionen(
            situations in proptest::collection::vec(path_situation(), 1..5),
            committed_share in 0usize..=4,
            running_applied in proptest::bool::ANY,
        ) {
            let fixture = Fixture::new();
            let resolutions = build_situations(&fixture, &situations);
            let baseline_path = fixture._temp.path().join("state/property-resume.json");
            let prepared = prepare_local_bidirectional_with_decisions(
                PairId([201; 16]),
                "Property-Resume",
                &fixture.left,
                &fixture.right,
                &baseline_path,
                &resolutions,
            )
            .unwrap();
            proptest::prop_assert!(
                prepared.preview().stage_blocker.is_none(),
                "die erzeugte Lage darf nicht gesperrt sein"
            );
            let phrase = prepared.preview().confirmation_phrase.clone();
            let run = prepared.confirm(&phrase, true).unwrap();
            let LocalBidirectionalRun {
            staging: _staging,                store,
                runs,
                run_ordinals,
                ..
            } = run;
            let total = runs.len();
            proptest::prop_assume!(total > 0);
            let committed = committed_share % total;
            let mut pending_runs = runs.into_iter().enumerate();

            for (index, single) in pending_runs.by_ref().take(committed) {
                let ordinal = run_ordinals[index];
                store
                    .update_run_journal(|journal| {
                        journal.state = BidirectionalRunState::Running;
                        journal.projections[ordinal].state =
                            BidirectionalProjectionState::Running;
                        Ok(())
                    })
                    .unwrap();
                let result = single.execute(&crate::Cancel::new(), &mut ignore_progress).unwrap();
                store
                    .update_run_journal(|journal| {
                        journal.projections[ordinal].state =
                            BidirectionalProjectionState::Committed;
                        journal.projections[ordinal].quarantine = result.quarantine.clone();
                        Ok(())
                    })
                    .unwrap();
            }

            let (running_index, running) = pending_runs.next().unwrap();
            let running_ordinal = run_ordinals[running_index];
            store
                .update_run_journal(|journal| {
                    journal.state = BidirectionalRunState::Running;
                    journal.projections[running_ordinal].state =
                        BidirectionalProjectionState::Running;
                    Ok(())
                })
                .unwrap();
            if running_applied {
                running
                    .execute(&crate::Cancel::new(), &mut ignore_progress)
                    .unwrap();
            }

            let journal = store.load_run_journal().unwrap().unwrap();
            let (left_snapshot, right_snapshot) = fixture.snapshots();
            let prefix = recovery_prefix(&journal, &left_snapshot, &right_snapshot).unwrap();
            let expected = committed + usize::from(running_applied);

            proptest::prop_assert_eq!(
                prefix,
                expected,
                "Recovery-Präfix {} weicht vom erwarteten Präfix {} ab ({} committet, Running-Wirkung {}, Lage: {:?})",
                prefix,
                expected,
                committed,
                running_applied,
                situations
            );
        }
    }

    #[test]
    fn fehlgeschlagenes_discard_bleibt_mit_derselben_vorbereitung_wiederholbar() {
        let fixture = Fixture::new();
        let baseline_path = fixture._temp.path().join("state/discard-retry.json");
        let prepared = prepare_local_bidirectional(
            PairId([91; 16]),
            "Discard-Retry",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        let journal = baseline_path.with_extension("run.json");
        let saved_journal = journal.with_extension("retry-backup");
        std::fs::rename(&journal, &saved_journal).unwrap();
        std::fs::create_dir(&journal).unwrap();

        assert!(prepared.discard().is_err());
        std::fs::remove_dir(&journal).unwrap();
        std::fs::rename(&saved_journal, &journal).unwrap();
        prepared.discard().unwrap();
        assert!(!journal.exists());
    }

    #[test]
    fn discard_retry_synct_den_elternordner_auch_nach_bereits_wirkendem_unlink() {
        use std::cell::Cell;

        let journal_exists = Cell::new(true);
        let sync_attempts = Cell::new(0_u8);
        let journal = Path::new("/test/pair.run.json");

        let first = remove_file_and_sync_parent_using(
            journal,
            |_| {
                journal_exists.set(false);
                Ok(())
            },
            |_| {
                sync_attempts.set(sync_attempts.get() + 1);
                Err(io::Error::other("Eltern-fsync meldet einen späten Fehler"))
            },
        );
        assert!(first.is_err());

        remove_file_and_sync_parent_using(
            journal,
            |_| {
                assert!(!journal_exists.get());
                Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "Unlink hatte bereits gewirkt",
                ))
            },
            |_| {
                sync_attempts.set(sync_attempts.get() + 1);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(sync_attempts.get(), 2);
    }

    #[test]
    fn sichtbarer_laufjournalcommit_braucht_nachgeholte_durability() {
        use std::cell::Cell;

        let fixture = Fixture::new();
        write(&fixture.left.join("neu.txt"), "gebundener Inhalt");
        let baseline_path = fixture._temp.path().join("state/durability.json");
        let prepared = prepare_local_bidirectional_with_decisions(
            PairId([93; 16]),
            "Durability",
            &fixture.left,
            &fixture.right,
            &baseline_path,
            &[resolution("neu.txt", ConflictDecision::KeepLeft)],
        )
        .unwrap();
        let before = prepared.store.load_run_journal().unwrap().unwrap();
        assert!(!before.projections.is_empty());
        let sync_attempted = Cell::new(false);
        let result = prepared.store.update_run_journal_using(
            |journal| {
                journal.state = BidirectionalRunState::Running;
                journal.projections[0].state = BidirectionalProjectionState::Running;
                Ok(())
            },
            |store, next| {
                let temp = store.run_journal_path().with_extension("test-tmp");
                std::fs::write(&temp, serde_json::to_vec_pretty(next).unwrap())?;
                std::fs::rename(temp, store.run_journal_path())?;
                Err(io::Error::other("Fehler nach sichtbarem Journal-Rename"))
            },
            |_, _| {
                sync_attempted.set(true);
                Err(io::Error::other("Nachgeholter fsync verweigert"))
            },
        );
        let error = result.unwrap_err();
        assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
        assert!(sync_attempted.get());
        assert!(!fixture.right.join("neu.txt").exists());
        assert!(prepared.store.load().unwrap().is_none());
        let visible = prepared.store.load_run_journal().unwrap().unwrap();
        assert_eq!(visible.state, BidirectionalRunState::Running);
        drop(prepared);
        assert!(prepare_local_bidirectional(
            PairId([93; 16]),
            "Durability",
            &fixture.left,
            &fixture.right,
            &baseline_path
        )
        .is_err());
        let reopened = BaselineStore::open(&baseline_path).unwrap();
        assert_eq!(reopened.load_run_journal().unwrap(), Some(visible));
    }

    #[test]
    fn baselineabschluss_versoehnt_wirkenden_journalcommit_und_unlinkfehler() {
        use std::cell::Cell;

        let fixture = Fixture::new();
        let baseline_path = fixture._temp.path().join("state/abschluss.json");
        let prepared = prepare_local_bidirectional(
            PairId([94; 16]),
            "Abschlusspaar",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        let baseline = baseline_from_resolved_snapshots(
            prepared.pair_id,
            prepared.left_binding.clone(),
            prepared.right_binding.clone(),
            &prepared.left_snapshot,
            &prepared.right_snapshot,
            &prepared.preview.plan,
        )
        .unwrap();
        prepared.store.save(&baseline).unwrap();

        prepared
            .store
            .update_run_journal_using(
                |journal| {
                    journal.state = BidirectionalRunState::Running;
                    journal.committed_baseline_digest = Some(baseline.body_digest);
                    Ok(())
                },
                |store, next| {
                    store.save_run_journal(next)?;
                    Err(io::Error::other(
                        "simulierter Fehler nach atomarem Journal-Rename",
                    ))
                },
                BaselineStore::sync_run_journal,
            )
            .unwrap();
        drop(prepared);

        assert_eq!(
            classify_bidirectional_run_recovery(&baseline_path).unwrap(),
            BidirectionalRunRecovery::CompletionCleanup
        );

        let queue =
            crate::OperationQueue::open(fixture._temp.path().join("state/abschluss-queue.json"))
                .unwrap();
        let queued = queue
            .enqueue_claimed(crate::QueueOperation::Bidirectional {
                pair_id: PairId([94; 16]),
                pair_name: "Abschlusspaar".into(),
                left: Box::new(crate::BidirectionalQueueEndpoint::Local {
                    root: fixture.left.to_string_lossy().into_owned(),
                }),
                right: Box::new(crate::BidirectionalQueueEndpoint::Local {
                    root: fixture.right.to_string_lossy().into_owned(),
                }),
                baseline_path: baseline_path.to_string_lossy().into_owned(),
                resolutions: Vec::new(),
                expected_baseline_digest: None,
                expected_plan_digest: [7; 32],
            })
            .unwrap();
        queue.mark_running(&queued.operation_id).unwrap();
        queue
            .interrupt_bidirectional(
                &queued.operation_id,
                crate::Progress::default(),
                "simulierter Fehler nach Baselinewirkung",
            )
            .unwrap();
        let interrupted = &queue.snapshot().entries[0];
        assert!(!interrupted.recovery_available);
        assert_eq!(
            interrupted.bidirectional_completion_recovery,
            Some(crate::queue::BidirectionalCompletionRecovery::Complete)
        );
        queue
            .interrupt_bidirectional(
                &queued.operation_id,
                crate::Progress::default(),
                "simulierter Abschlussfehler eines Resume-Laufs",
            )
            .unwrap();
        assert_eq!(
            queue.snapshot().entries[0].bidirectional_completion_recovery,
            Some(crate::queue::BidirectionalCompletionRecovery::Complete)
        );

        let store = BaselineStore::open(&baseline_path).unwrap();
        let expected = store.load_run_journal().unwrap().unwrap();
        let syncs = Cell::new(0_u8);
        store
            .remove_run_journal_reconciled_using(
                &expected,
                |path| {
                    std::fs::remove_file(path)?;
                    Err(io::Error::other("simulierter Fehler nach Unlink"))
                },
                |_| {
                    syncs.set(syncs.get() + 1);
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(syncs.get(), 1);
        drop(store);
        queue
            .finish_bidirectional_completion_recovery(&queued.operation_id)
            .unwrap();
        assert_eq!(
            queue.snapshot().entries[0].state,
            crate::QueueState::Completed
        );
        assert_eq!(
            classify_bidirectional_run_recovery(&baseline_path).unwrap(),
            BidirectionalRunRecovery::Absent
        );
    }
