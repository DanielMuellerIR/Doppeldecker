    #[test]
    fn baselineabschluss_bleibt_bis_terminalem_queuecommit_journalgebunden() {
        let fixture = Fixture::new();
        let pair = PairId([95; 16]);
        let baseline_path = fixture._temp.path().join("state/queue-abschluss.json");
        prepare_and_run(&fixture, pair, &baseline_path, false);
        write(&fixture.left.join("neu.txt"), "neuer Inhalt");

        let queue_path = fixture._temp.path().join("state/normal-queue.json");
        let queue = crate::OperationQueue::open(&queue_path).unwrap();
        let queued = queue
            .enqueue_claimed(crate::QueueOperation::Bidirectional {
                pair_id: pair,
                pair_name: "Queue-Abschlusspaar".into(),
                left: Box::new(crate::BidirectionalQueueEndpoint::Local {
                    root: fixture.left.to_string_lossy().into_owned(),
                }),
                right: Box::new(crate::BidirectionalQueueEndpoint::Local {
                    root: fixture.right.to_string_lossy().into_owned(),
                }),
                baseline_path: baseline_path.to_string_lossy().into_owned(),
                resolutions: Vec::new(),
                expected_baseline_digest: None,
                expected_plan_digest: [8; 32],
            })
            .unwrap();
        queue.mark_running(&queued.operation_id).unwrap();

        let prepared = prepare_local_bidirectional(
            pair,
            "Queue-Abschlusspaar",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        let phrase = prepared.preview().confirmation_phrase.clone();
        prepared
            .confirm(&phrase, false)
            .unwrap()
            .execute(&crate::Cancel::new(), &mut ignore_progress)
            .unwrap();

        // Die Baseline ist schon wirksam. Bis zum terminalen Queuecommit muss das
        // Core-Journal genau diese abgeschlossene Wirkung weiter binden.
        assert_eq!(
            classify_bidirectional_run_recovery(&baseline_path).unwrap(),
            BidirectionalRunRecovery::CompletionCleanup
        );

        let writes = std::cell::Cell::new(0_u8);
        let error = queue
            .finish_bidirectional_after_effect_using(
                &queued.operation_id,
                false,
                crate::Progress::default(),
                |_, _| {
                    writes.set(writes.get() + 1);
                    Err(io::Error::other("simulierter Fehler vor Queue-Rename"))
                },
            )
            .unwrap_err();
        assert_eq!(writes.get(), 2);
        assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
        let live = &queue.snapshot().entries[0];
        assert_eq!(live.state, crate::QueueState::Interrupted);
        assert_eq!(
            live.bidirectional_completion_recovery,
            Some(crate::queue::BidirectionalCompletionRecovery::Complete)
        );
        assert_eq!(
            crate::error_code(&queue.retry(&queued.operation_id).unwrap_err()),
            crate::ErrorCode::OutcomeUnclear
        );
        drop(queue);

        let queue = crate::OperationQueue::open(&queue_path).unwrap();
        let recovered = &queue.snapshot().entries[0];
        assert_eq!(recovered.state, crate::QueueState::Interrupted);
        assert_eq!(
            recovered.bidirectional_completion_recovery,
            Some(crate::queue::BidirectionalCompletionRecovery::Complete)
        );
        assert_eq!(
            crate::error_code(&queue.retry(&queued.operation_id).unwrap_err()),
            crate::ErrorCode::OutcomeUnclear
        );
        queue
            .finish_bidirectional_completion_recovery(&queued.operation_id)
            .unwrap();
        let completed = &queue.snapshot().entries[0];
        assert_eq!(completed.state, crate::QueueState::Completed);
        assert!(completed.bidirectional_completion_recovery.is_none());
        assert_eq!(
            classify_bidirectional_run_recovery(&baseline_path).unwrap(),
            BidirectionalRunRecovery::Absent
        );
    }

    #[test]
    fn queueuebergang_akzeptiert_nur_bewiesen_entferntes_oder_erhaltenes_journal() {
        let fixture = Fixture::new();
        let baseline_path = fixture._temp.path().join("state/queue-transition.json");
        let prepared = prepare_local_bidirectional(
            PairId([92; 16]),
            "Queue-Übergang",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        let journal = baseline_path.with_extension("run.json");

        let error = prepared
            .finish_enqueue_transition_using(
                |_| {
                    Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "vor Unlink",
                    ))
                },
                |_| Ok(()),
            )
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(
            journal.exists(),
            "Retry braucht dasselbe vorbereitete Journal"
        );

        prepared
            .finish_enqueue_transition_using(
                |path| {
                    std::fs::remove_file(path)?;
                    Err(io::Error::other("Unlink wirkte, Antwort ging verloren"))
                },
                |_| Ok(()),
            )
            .unwrap();
        assert!(
            !journal.exists(),
            "Nach bewiesenem Queuecommit ist ein sichtbar entferntes Journal abgeschlossen"
        );
    }

    #[test]
    fn lokale_erstbaseline_schreibt_nur_generation_eins() {
        let fixture = Fixture::new();
        write(&fixture.left.join("gleich"), "inhalt");
        write(&fixture.right.join("gleich"), "inhalt");
        let baseline_path = fixture._temp.path().join("state/pair.json");
        let stats = prepare_and_run(&fixture, PairId([21; 16]), &baseline_path, false);
        assert_eq!(stats.baseline_generation, 1);
        assert!(stats.baseline_committed);
        assert!(stats.runs.is_empty());
        assert_eq!(
            std::fs::read(fixture.left.join("gleich")).unwrap(),
            b"inhalt"
        );
        assert_eq!(
            std::fs::read(fixture.right.join("gleich")).unwrap(),
            b"inhalt"
        );
    }

    #[test]
    fn projektion_liest_nur_auswahl_aus_quelle_und_verweigert_jeden_schreibweg() {
        let fixture = Fixture::new();
        write(&fixture.left.join("a"), "quelle");
        write(&fixture.right.join("a"), "ziel");
        write(&fixture.left.join("nur-links"), "verdeckt");
        let projection = LocalProjectedVfs::new(
            Arc::new(fixture.left_vfs.clone()),
            fixture.left.clone(),
            Arc::new(fixture.right_vfs.clone()),
            fixture.right.clone(),
            BTreeSet::from([PathBuf::from("a")]),
            BTreeSet::new(),
        )
        .unwrap();
        let names: Vec<_> = projection
            .list(&fixture.right)
            .unwrap()
            .into_iter()
            .map(|entry| entry.name)
            .collect();
        assert_eq!(names, vec!["a"]);
        let mut bytes = Vec::new();
        projection
            .open_read(&fixture.right.join("a"))
            .unwrap()
            .read_to_end(&mut bytes)
            .unwrap();
        assert_eq!(bytes, b"quelle");
        assert!(projection.open_write(&fixture.right.join("a")).is_err());
        assert!(projection.remove_file(&fixture.right.join("a")).is_err());
    }

    #[test]
    fn lokale_additionen_laufen_in_beide_richtungen_und_werden_idempotent() {
        let fixture = Fixture::new();
        let pair = PairId([22; 16]);
        let baseline_path = fixture._temp.path().join("state/pair.json");
        prepare_and_run(&fixture, pair, &baseline_path, false);
        write(&fixture.left.join("von-links"), "links");
        write(&fixture.right.join("von-rechts"), "rechts");
        let stats = prepare_and_run(&fixture, pair, &baseline_path, false);
        assert_eq!(stats.baseline_generation, 2);
        assert_eq!(stats.runs.len(), 2);
        assert_eq!(
            std::fs::read(fixture.right.join("von-links")).unwrap(),
            b"links"
        );
        assert_eq!(
            std::fs::read(fixture.left.join("von-rechts")).unwrap(),
            b"rechts"
        );

        let no_op = prepare_and_run(&fixture, pair, &baseline_path, false);
        assert_eq!(no_op.baseline_generation, 2);
        assert!(!no_op.baseline_committed);
        assert!(no_op.runs.is_empty());
    }

    #[test]
    fn no_op_schreibt_eine_legacy_baseline_auf_das_aktuelle_schema_um() {
        let fixture = Fixture::new();
        write(&fixture.left.join("gleich"), "inhalt");
        write(&fixture.right.join("gleich"), "inhalt");
        let pair = PairId([29; 16]);
        let baseline_path = fixture._temp.path().join("state/legacy-no-op.json");
        prepare_and_run(&fixture, pair, &baseline_path, false);

        let store = BaselineStore::open(&baseline_path).unwrap();
        let mut legacy = store.load().unwrap().unwrap();
        legacy.version = LEGACY_BASELINE_VERSION;
        legacy.body_digest = legacy.canonical_digest().unwrap();
        store.save(&legacy).unwrap();
        drop(store);

        let upgraded = prepare_and_run(&fixture, pair, &baseline_path, false);
        assert!(upgraded.runs.is_empty());
        assert!(upgraded.baseline_committed);
        assert_eq!(upgraded.baseline_generation, 2);
        let persisted = BaselineStore::open(&baseline_path)
            .unwrap()
            .load()
            .unwrap()
            .unwrap();
        assert_eq!(persisted.version, BASELINE_VERSION);
        assert_eq!(persisted.generation, 2);
    }

    #[test]
    fn gemischte_ordner_additionen_und_ersetzung_bleiben_geordnet() {
        let fixture = Fixture::new();
        write(&fixture.left.join("bestand"), "alt");
        write(&fixture.right.join("bestand"), "alt");
        let pair = PairId([28; 16]);
        let baseline_path = fixture._temp.path().join("state/pair.json");
        prepare_and_run(&fixture, pair, &baseline_path, false);
        write(&fixture.left.join("bestand"), "neu");
        std::fs::create_dir(fixture.left.join("links-ordner")).unwrap();
        write(&fixture.left.join("links-ordner/datei"), "links");
        std::fs::create_dir(fixture.right.join("rechts-ordner")).unwrap();
        write(&fixture.right.join("rechts-ordner/datei"), "rechts");

        let stats = prepare_and_run(&fixture, pair, &baseline_path, true);
        assert_eq!(stats.runs.len(), 3);
        assert_eq!(
            std::fs::read(fixture.right.join("links-ordner/datei")).unwrap(),
            b"links"
        );
        assert_eq!(
            std::fs::read(fixture.left.join("rechts-ordner/datei")).unwrap(),
            b"rechts"
        );
        assert_eq!(
            std::fs::read(fixture.right.join("bestand")).unwrap(),
            b"neu"
        );
    }

    #[test]
    fn lokale_ersetzungen_ignorieren_mtime_als_gewinnerregel_aber_brauchen_backup() {
        let fixture = Fixture::new();
        write(&fixture.left.join("a"), "alt-a");
        write(&fixture.right.join("a"), "alt-a");
        write(&fixture.left.join("b"), "alt-b");
        write(&fixture.right.join("b"), "alt-b");
        let pair = PairId([23; 16]);
        let baseline_path = fixture._temp.path().join("state/pair.json");
        prepare_and_run(&fixture, pair, &baseline_path, false);

        write(&fixture.left.join("a"), "links-neu");
        write(&fixture.right.join("b"), "rechts-neu");
        filetime::set_file_mtime(
            fixture.left.join("a"),
            filetime::FileTime::from_unix_time(1_600_000_000, 0),
        )
        .unwrap();
        filetime::set_file_mtime(
            fixture.right.join("a"),
            filetime::FileTime::from_unix_time(1_800_000_000, 0),
        )
        .unwrap();
        filetime::set_file_mtime(
            fixture.right.join("b"),
            filetime::FileTime::from_unix_time(1_600_000_000, 0),
        )
        .unwrap();
        filetime::set_file_mtime(
            fixture.left.join("b"),
            filetime::FileTime::from_unix_time(1_800_000_000, 0),
        )
        .unwrap();

        let denied = prepare_local_bidirectional(
            pair,
            "Testpaar",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        assert!(denied.preview().backup_confirmation_required);
        let phrase = denied.preview().confirmation_phrase.clone();
        assert!(denied.confirm(&phrase, false).is_err());
        assert_eq!(std::fs::read(fixture.right.join("a")).unwrap(), b"alt-a");
        assert_eq!(std::fs::read(fixture.left.join("b")).unwrap(), b"alt-b");

        let stats = prepare_and_run(&fixture, pair, &baseline_path, true);
        assert_eq!(stats.baseline_generation, 2);
        assert_eq!(stats.runs.len(), 2);
        assert_eq!(
            std::fs::read(fixture.right.join("a")).unwrap(),
            b"links-neu"
        );
        assert_eq!(
            std::fs::read(fixture.left.join("b")).unwrap(),
            b"rechts-neu"
        );
    }

    #[test]
    fn lokale_drift_stoppt_vor_mutation_und_baseline_commit() {
        let fixture = Fixture::new();
        let pair = PairId([24; 16]);
        let baseline_path = fixture._temp.path().join("state/pair.json");
        prepare_and_run(&fixture, pair, &baseline_path, false);
        write(&fixture.left.join("geplant"), "eins");
        let prepared = prepare_local_bidirectional(
            pair,
            "Testpaar",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        write(&fixture.left.join("spaet"), "zwei");
        let phrase = prepared.preview().confirmation_phrase.clone();
        assert!(prepared.confirm(&phrase, false).is_err());
        assert!(!fixture.right.join("geplant").exists());
        let store = BaselineStore::open(&baseline_path).unwrap();
        assert_eq!(store.load().unwrap().unwrap().generation, 1);
    }

    #[test]
    fn spaete_bidirektionale_fehler_erhalten_alle_projektionsreste() {
        use std::os::unix::fs::PermissionsExt;
        for failure in ["journal", "followup", "cancel", "projection"] {
            let fixture = Fixture::new();
            let fixture_root = std::fs::canonicalize(fixture._temp.path()).unwrap();
            for root in [fixture_root.as_path(), &fixture.left, &fixture.right] {
                std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700)).unwrap();
                LocalVfs::new().write_acl_exact(root, None).unwrap();
            }
            let pair = PairId([97; 16]);
            let baseline_path = fixture._temp.path().join("state/pair.json");
            prepare_and_run(&fixture, pair, &baseline_path, false);
            std::fs::write(fixture.left.join("a"), vec![7; 262_144]).unwrap();
            std::fs::write(fixture.right.join("b"), vec![8; 262_144]).unwrap();
            let prepared = prepare_local_bidirectional(
                pair,
                "Recoverytest",
                &fixture.left,
                &fixture.right,
                &baseline_path,
            )
            .unwrap();
            let phrase = prepared.preview().confirmation_phrase.clone();
            let run = prepared.confirm(&phrase, false).unwrap();
            let cancel = crate::Cancel::new();
            let mut finished = 0;
            let error = run
                .execute(&cancel, &mut |progress| {
                    if progress.bytes_done > 0 {
                        for root in [fixture_root.as_path(), &fixture.left, &fixture.right] {
                            for stage in crate::atomic_file::staging_fault_tests::stages(root) {
                                std::fs::set_permissions(
                                    stage,
                                    std::fs::Permissions::from_mode(0o755),
                                )
                                .unwrap();
                            }
                        }
                    }
                    if progress.phase == "done" {
                        finished += 1;
                        if failure == "journal" && finished == 1 {
                            std::fs::write(baseline_path.with_extension("run.json"), b"{").unwrap();
                        }
                        if failure == "followup" && finished == 2 {
                            std::fs::write(fixture.left.join("spaete-drift"), b"spaete Aenderung")
                                .unwrap();
                        }
                    }
                    if finished == 1 && progress.phase == "copy" {
                        if failure == "cancel" && progress.bytes_done > 0 {
                            cancel.cancel();
                        }
                        if failure == "projection" {
                            let source = if progress.current == "a" {
                                &fixture.left
                            } else {
                                &fixture.right
                            };
                            let path = source.join(&progress.current);
                            if path.is_file() {
                                std::fs::remove_file(path).unwrap();
                            }
                        }
                    }
                })
                .expect_err(failure);
            let stages: Vec<_> = [fixture_root.as_path(), &fixture.left, &fixture.right]
                .into_iter()
                .flat_map(crate::atomic_file::staging_fault_tests::stages)
                .collect();
            assert!(!stages.is_empty(), "{failure}: künstlicher Rest fehlt");
            let paths = crate::error::recovery_paths(&error);
            for stage in &stages {
                let path = stage.to_string_lossy().into_owned();
                assert!(
                    paths
                        .iter()
                        .any(|known| Path::new(known).starts_with(stage)),
                    "{failure}: verlorener Rest {path}; {error}"
                );
            }
            assert!(paths.iter().all(|path| Path::new(path).exists()));
            assert_eq!(
                paths.len(),
                stages.len(),
                "{failure}: doppelte oder fremde Pfade"
            );
            assert!(fixture.right.join("a").is_file() || fixture.left.join("b").is_file());
            if failure == "followup" {
                assert_eq!(finished, 2);
                assert_eq!(stages.len(), 2);
                assert!(fixture.right.join("a").is_file() && fixture.left.join("b").is_file());
            }
            let store = BaselineStore::open(&baseline_path).unwrap();
            assert_eq!(store.load().unwrap().unwrap().generation, 1);
        }
    }

    #[test]
    fn projektionsabbruch_erhaelt_die_sync_recoverypfade() {
        let result = crate::SyncStats {
            cancelled: true,
            files_copied: 1,
            temp_recovery_paths: vec!["/isoliert/stage/rest".into()],
            ..crate::SyncStats::default()
        };
        for message in [
            "Bidirektionaler Lauf wurde vor dem Baseline-Commit abgebrochen",
            "Bidirektionale Löschprojektion wurde abgebrochen",
        ] {
            let error = cancelled_projection_error(message, &result);
            assert_eq!(error.kind(), io::ErrorKind::Interrupted);
            assert_eq!(crate::error_code(&error), crate::ErrorCode::Interrupted);
            assert_eq!(
                crate::error::recovery_paths(&error),
                result.temp_recovery_paths
            );
            assert!(error.to_string().contains("/isoliert/stage/rest"));
        }
    }

    #[test]
    fn lokaler_abbruch_laesst_alte_baseline_und_ziel_unveraendert() {
        let fixture = Fixture::new();
        let pair = PairId([27; 16]);
        let baseline_path = fixture._temp.path().join("state/pair.json");
        prepare_and_run(&fixture, pair, &baseline_path, false);
        std::fs::write(fixture.left.join("gross"), vec![0x5a; 1024 * 1024]).unwrap();
        let prepared = prepare_local_bidirectional(
            pair,
            "Abbruchtest",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        let phrase = prepared.preview().confirmation_phrase.clone();
        let run = prepared.confirm(&phrase, false).unwrap();
        let cancel = crate::Cancel::new();
        cancel.cancel();
        assert!(run.execute(&cancel, &mut ignore_progress).is_err());
        assert!(!fixture.right.join("gross").exists());
        let store = BaselineStore::open(&baseline_path).unwrap();
        assert_eq!(store.load().unwrap().unwrap().generation, 1);
    }

    #[test]
    fn spaete_kollision_und_quell_drift_stoppen_vor_baseline_commit() {
        let fixture = Fixture::new();
        let pair = PairId([29; 16]);
        let baseline_path = fixture._temp.path().join("state/pair.json");
        prepare_and_run(&fixture, pair, &baseline_path, false);
        write(&fixture.left.join("kollision"), "quelle");
        let prepared = prepare_local_bidirectional(
            pair,
            "Kollisionstest",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        let phrase = prepared.preview().confirmation_phrase.clone();
        let run = prepared.confirm(&phrase, false).unwrap();
        write(&fixture.right.join("kollision"), "spaet");
        assert!(run
            .execute(&crate::Cancel::new(), &mut ignore_progress)
            .is_err());
        assert_eq!(
            std::fs::read(fixture.right.join("kollision")).unwrap(),
            b"spaet"
        );
        let store = BaselineStore::open(&baseline_path).unwrap();
        assert_eq!(store.load().unwrap().unwrap().generation, 1);
        drop(store);

        std::fs::remove_file(fixture.right.join("kollision")).unwrap();
        discard_unchanged_bidirectional_run(&baseline_path, &fixture.left, &fixture.right).unwrap();
        let prepared = prepare_local_bidirectional(
            pair,
            "Drifttest",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        let phrase = prepared.preview().confirmation_phrase.clone();
        let run = prepared.confirm(&phrase, false).unwrap();
        write(&fixture.left.join("kollision"), "nach permit");
        assert!(run
            .execute(&crate::Cancel::new(), &mut ignore_progress)
            .is_err());
        assert!(!fixture.right.join("kollision").exists());
        let store = BaselineStore::open(&baseline_path).unwrap();
        assert_eq!(store.load().unwrap().unwrap().generation, 1);
    }

    #[test]
    fn konflikt_bleibt_offen_und_vollstaendige_loeschung_verlangt_wirkungsbestaetigung() {
        let fixture = Fixture::new();
        write(&fixture.left.join("a"), "alt");
        write(&fixture.right.join("a"), "alt");
        let pair = PairId([25; 16]);
        let baseline_path = fixture._temp.path().join("state/pair.json");
        prepare_and_run(&fixture, pair, &baseline_path, false);
        write(&fixture.left.join("a"), "links");
        write(&fixture.right.join("a"), "rechts");
        let conflict = prepare_local_bidirectional(
            pair,
            "Testpaar",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        assert!(conflict.preview().stage_blocker.is_some());
        let phrase = conflict.preview().confirmation_phrase.clone();
        assert!(conflict.confirm(&phrase, true).is_err());
        assert_eq!(std::fs::read(fixture.left.join("a")).unwrap(), b"links");
        assert_eq!(std::fs::read(fixture.right.join("a")).unwrap(), b"rechts");

        let deleted = Fixture::new();
        write(&deleted.left.join("a"), "alt");
        write(&deleted.right.join("a"), "alt");
        let deleted_pair = PairId([26; 16]);
        let deleted_baseline = deleted._temp.path().join("state/pair.json");
        prepare_and_run(&deleted, deleted_pair, &deleted_baseline, false);
        std::fs::remove_file(deleted.left.join("a")).unwrap();
        let deletion = prepare_local_bidirectional(
            deleted_pair,
            "Löschtest",
            &deleted.left,
            &deleted.right,
            &deleted_baseline,
        );
        let deletion = deletion.unwrap();
        assert!(deletion.preview().stage_blocker.is_none());
        assert!(deletion.confirm_effects(false).is_err());
        assert_eq!(std::fs::read(deleted.right.join("a")).unwrap(), b"alt");
        let stats = prepare_local_bidirectional(
            deleted_pair,
            "Löschtest",
            &deleted.left,
            &deleted.right,
            &deleted_baseline,
        )
        .unwrap()
        .confirm_effects(true)
        .unwrap()
        .execute(&crate::Cancel::new(), &mut ignore_progress)
        .unwrap();
        assert!(!deleted.right.join("a").exists());
        assert_eq!(stats.runs[0].files_deleted, 1);
    }

    #[test]
    fn bestaetigte_loeschung_quarantaenisiert_und_schreibt_tombstone() {
        let fixture = Fixture::new();
        for index in 0..20 {
            let name = format!("bestand-{index:02}");
            write(&fixture.left.join(&name), "bleibt");
            write(&fixture.right.join(&name), "bleibt");
        }
        write(&fixture.left.join("weg"), "original");
        write(&fixture.right.join("weg"), "original");
        let pair = PairId([30; 16]);
        let baseline_path = fixture._temp.path().join("state/pair.json");
        prepare_and_run(&fixture, pair, &baseline_path, false);
        std::fs::remove_file(fixture.left.join("weg")).unwrap();

        let prepared = prepare_local_bidirectional(
            pair,
            "Löschpaar",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        assert!(prepared.preview().backup_confirmation_required);
        assert!(prepared.preview().stage_blocker.is_none());
        let phrase = prepared.preview().confirmation_phrase.clone();
        let stats = prepared
            .confirm(&phrase, true)
            .unwrap()
            .execute(&crate::Cancel::new(), &mut ignore_progress)
            .unwrap();
        assert!(!fixture.right.join("weg").exists());
        assert_eq!(stats.baseline_generation, 2);
        assert_eq!(stats.runs.len(), 1);
        assert_eq!(stats.runs[0].files_deleted, 1);
        let quarantine = PathBuf::from(stats.runs[0].quarantine.as_ref().unwrap());
        assert_eq!(std::fs::read(quarantine.join("weg")).unwrap(), b"original");
        let store = BaselineStore::open(&baseline_path).unwrap();
        let baseline = store.load().unwrap().unwrap();
        assert!(baseline
            .entries
            .iter()
            .all(|record| record.path.display_lossy() != "weg"));
        assert!(baseline
            .tombstones
            .iter()
            .any(|record| record.path.display_lossy() == "weg"
                && record.direction == DeletionDirection::LeftToRight));
    }

    #[test]
    fn beidseitige_loeschung_braucht_keine_dateimutation_aber_schreibt_tombstone() {
        let fixture = Fixture::new();
        write(&fixture.left.join("weg"), "original");
        write(&fixture.right.join("weg"), "original");
        let pair = PairId([31; 16]);
        let baseline_path = fixture._temp.path().join("state/pair.json");
        prepare_and_run(&fixture, pair, &baseline_path, false);
        std::fs::remove_file(fixture.left.join("weg")).unwrap();
        std::fs::remove_file(fixture.right.join("weg")).unwrap();
        let stats = prepare_and_run(&fixture, pair, &baseline_path, true);
        assert!(stats.runs.is_empty());
        assert_eq!(stats.baseline_generation, 2);
        let store = BaselineStore::open(&baseline_path).unwrap();
        let baseline = store.load().unwrap().unwrap();
        assert!(baseline
            .tombstones
            .iter()
            .any(|record| record.path.display_lossy() == "weg"
                && record.direction == DeletionDirection::Both));
    }

    #[test]
    fn unvollstaendiges_listing_und_scanlimit_scheitern_fail_closed() {
        let fixture = Fixture::new();
        write(&fixture.left.join("a"), "x");
        let limits = SnapshotLimits {
            max_entries: 0,
            ..SnapshotLimits::default()
        };
        assert!(build_tree_snapshot(
            &fixture.left_vfs,
            &fixture.left,
            MetadataProfile::Portable,
            limits
        )
        .is_err());
        assert!(build_tree_snapshot(
            &fixture.left_vfs,
            &fixture.left,
            MetadataProfile::NativeBestEffort,
            SnapshotLimits::default()
        )
        .is_err());
    }

    #[test]
    fn explizite_gewinnerseiten_ersetzen_ohne_mtime_heuristik() {
        let fixture = Fixture::new();
        write(&fixture.left.join("a"), "alt");
        write(&fixture.right.join("a"), "alt");
        let pair = PairId([32; 16]);
        let baseline_path = fixture._temp.path().join("state/pair.json");
        prepare_and_run(&fixture, pair, &baseline_path, false);

        write(&fixture.left.join("a"), "links");
        write(&fixture.right.join("a"), "rechts");
        filetime::set_file_mtime(
            fixture.left.join("a"),
            filetime::FileTime::from_unix_time(1_600_000_000, 0),
        )
        .unwrap();
        filetime::set_file_mtime(
            fixture.right.join("a"),
            filetime::FileTime::from_unix_time(1_800_000_000, 0),
        )
        .unwrap();
        let stats = prepare_and_run_with_decisions(
            &fixture,
            pair,
            &baseline_path,
            true,
            &[resolution("a", ConflictDecision::KeepLeft)],
        );
        assert_eq!(stats.baseline_generation, 2);
        assert_eq!(std::fs::read(fixture.right.join("a")).unwrap(), b"links");

        write(&fixture.left.join("a"), "wieder-links");
        write(&fixture.right.join("a"), "wieder-rechts");
        let stats = prepare_and_run_with_decisions(
            &fixture,
            pair,
            &baseline_path,
            true,
            &[resolution("a", ConflictDecision::KeepRight)],
        );
        assert_eq!(stats.baseline_generation, 3);
        assert_eq!(
            std::fs::read(fixture.left.join("a")).unwrap(),
            b"wieder-rechts"
        );
    }

    #[test]
    fn verzeichnisentscheidung_bilanziert_den_vollstaendigen_unterbaum() {
        let fixture = Fixture::new();
        std::fs::create_dir(fixture.left.join("projekt")).unwrap();
        std::fs::create_dir(fixture.right.join("projekt")).unwrap();
        std::fs::set_permissions(
            fixture.left.join("projekt"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        std::fs::set_permissions(
            fixture.right.join("projekt"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        for index in 0..20 {
            let name = format!("gleich-{index:02}");
            write(&fixture.left.join("projekt").join(&name), "gleich");
            write(&fixture.right.join("projekt").join(&name), "gleich");
        }
        write(&fixture.left.join("projekt/nur-links"), "links");
        write(&fixture.right.join("projekt/nur-rechts"), "rechts");
        let pair = PairId([50; 16]);
        let baseline_path = fixture._temp.path().join("state/pair.json");
        let stats = prepare_and_run_with_decisions(
            &fixture,
            pair,
            &baseline_path,
            true,
            &[resolution("projekt", ConflictDecision::KeepLeft)],
        );
        assert_eq!(stats.baseline_generation, 1);
        assert_eq!(
            std::fs::read(fixture.right.join("projekt/nur-links")).unwrap(),
            b"links"
        );
        assert!(!fixture.right.join("projekt/nur-rechts").exists());
        assert_eq!(
            std::fs::metadata(fixture.right.join("projekt"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }

    #[test]
    fn verzeichnis_skip_friert_alle_kindkonflikte_ohne_baseline_ein() {
        let fixture = Fixture::new();
        std::fs::create_dir(fixture.left.join("projekt")).unwrap();
        std::fs::create_dir(fixture.right.join("projekt")).unwrap();
        std::fs::set_permissions(
            fixture.left.join("projekt"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        std::fs::set_permissions(
            fixture.right.join("projekt"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        write(&fixture.left.join("projekt/a"), "links");
        write(&fixture.right.join("projekt/a"), "rechts");
        let snapshots = fixture.snapshots();
        let bindings = fixture.bindings(&snapshots);
        let plan = plan_bidirectional(
            PairId([51; 16]),
            &bindings.0,
            &bindings.1,
            None,
            &snapshots.0,
            &snapshots.1,
        )
        .unwrap();
        assert!(plan.conflicts >= 2);
        let resolved = resolve_conflicts(
            &plan,
            &snapshots.0,
            &snapshots.1,
            &[resolution("projekt", ConflictDecision::Skip)],
        )
        .unwrap();
        assert!(resolved.executable);
        assert!(matches!(
            resolved.actions.as_slice(),
            [BidirectionalAction::SkippedConflict { path, .. }]
                if path.display_lossy() == "projekt"
        ));
    }

    #[test]
    fn verzeichnisgewinner_ersetzt_datei_atomar_im_entschiedenen_unterbaum() {
        let fixture = Fixture::new();
        std::fs::create_dir_all(fixture.left.join("projekt/knoten")).unwrap();
        std::fs::create_dir(fixture.right.join("projekt")).unwrap();
        write(&fixture.left.join("projekt/knoten/datei"), "inhalt");
        write(&fixture.right.join("projekt/knoten"), "datei");
        std::fs::set_permissions(
            fixture.left.join("projekt"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        std::fs::set_permissions(
            fixture.right.join("projekt"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        let pair = PairId([52; 16]);
        let baseline_path = fixture._temp.path().join("state/pair.json");
        let stats = prepare_and_run_with_decisions(
            &fixture,
            pair,
            &baseline_path,
            true,
            &[resolution("projekt", ConflictDecision::KeepLeft)],
        );
        assert_eq!(stats.baseline_generation, 1);
        for root in [&fixture.left, &fixture.right] {
            assert_eq!(
                std::fs::read(root.join("projekt/knoten/datei")).unwrap(),
                b"inhalt"
            );
            assert!(std::fs::read_dir(root).unwrap().all(|entry| !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains("swap")));
        }
    }

    #[test]
    fn dateigewinner_ersetzt_nichtleeres_verzeichnis_atomar() {
        let fixture = Fixture::new();
        write(&fixture.left.join("knoten"), "gewinner");
        std::fs::create_dir(fixture.right.join("knoten")).unwrap();
        write(&fixture.right.join("knoten/kind"), "verlierer");
        let pair = PairId([54; 16]);
        let baseline_path = fixture._temp.path().join("state/pair.json");

        let stats = prepare_and_run_with_decisions(
            &fixture,
            pair,
            &baseline_path,
            true,
            &[resolution("knoten", ConflictDecision::KeepLeft)],
        );

        assert_eq!(stats.baseline_generation, 1);
        assert_eq!(
            std::fs::read(fixture.left.join("knoten")).unwrap(),
            b"gewinner"
        );
        assert_eq!(
            std::fs::read(fixture.right.join("knoten")).unwrap(),
            b"gewinner"
        );
        let sandbox = fixture.right.parent().unwrap().to_path_buf();
        let base = sandbox.join(".doppeldecker-quarantine");
        let runs = crate::quarantine::list_quarantine_runs(&LocalVfs::new(), &base, &Some(sandbox))
            .unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].items_available, 1);
    }

    #[test]
    fn beide_behalten_sichert_verzeichnis_vor_typwechsel_auf_beiden_seiten() {
        let fixture = Fixture::new();
        write(&fixture.left.join("knoten"), "gewinner");
        std::fs::create_dir(fixture.right.join("knoten")).unwrap();
        write(&fixture.right.join("knoten/kind"), "verlierer");
        let baseline_path = fixture._temp.path().join("state/pair.json");

        prepare_and_run_with_decisions(
            &fixture,
            PairId([55; 16]),
            &baseline_path,
            true,
            &[resolution(
                "knoten",
                ConflictDecision::KeepBoth {
                    primary: EndpointSide::Left,
                    conflict_path: BinaryRelativePath(vec![b"knoten-rechts".to_vec()]),
                },
            )],
        );

        for root in [&fixture.left, &fixture.right] {
            assert_eq!(std::fs::read(root.join("knoten")).unwrap(), b"gewinner");
            assert_eq!(
                std::fs::read(root.join("knoten-rechts/kind")).unwrap(),
                b"verlierer"
            );
        }
    }
