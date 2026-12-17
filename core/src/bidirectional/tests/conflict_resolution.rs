    #[test]
    fn initiales_skip_schreibt_keine_falsche_gemeinsame_wahrheit() {
        let fixture = Fixture::new();
        write(&fixture.left.join("a"), "links");
        write(&fixture.right.join("a"), "rechts");
        let pair = PairId([34; 16]);
        let baseline_path = fixture._temp.path().join("state/pair.json");
        let stats = prepare_and_run_with_decisions(
            &fixture,
            pair,
            &baseline_path,
            false,
            &[resolution("a", ConflictDecision::Skip)],
        );
        assert_eq!(stats.baseline_generation, 1);
        let baseline = BaselineStore::open(&baseline_path)
            .unwrap()
            .load()
            .unwrap()
            .unwrap();
        assert!(baseline.entries.is_empty());
        let prepared = prepare_local_bidirectional(
            pair,
            "Konfliktpaar",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        assert_eq!(prepared.preview().plan.conflicts, 1);
    }

    #[test]
    fn einseitiges_initiales_skip_bleibt_vor_journal_und_wirkung_gesperrt() {
        let fixture = Fixture::new();
        write(&fixture.left.join("nur-links"), "bleibt links");
        let pair = PairId([113; 16]);
        let baseline_path = fixture._temp.path().join("state/one-sided-skip.json");
        let prepared = prepare_local_bidirectional_with_decisions(
            pair,
            "Einseitiges Skip",
            &fixture.left,
            &fixture.right,
            &baseline_path,
            &[resolution("nur-links", ConflictDecision::Skip)],
        )
        .unwrap();

        assert!(prepared
            .preview()
            .stage_blocker
            .as_deref()
            .is_some_and(|reason| reason.contains("Erstbaseline")));
        assert!(prepared.store.load_run_journal().unwrap().is_none());
        let phrase = prepared.preview().confirmation_phrase.clone();
        let error = prepared
            .confirm(&phrase, false)
            .err()
            .expect("Einseitiges initiales Skip muss vor dem Lauf blockieren");
        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
        assert!(!baseline_path.exists());
        assert!(!fixture.right.join("nur-links").exists());

        let unresolved = prepare_local_bidirectional(
            pair,
            "Einseitiges Skip",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        assert_eq!(unresolved.preview().plan.conflicts, 1);
    }

    #[cfg(unix)]
    #[test]
    fn gesperrtes_legacy_resume_startet_keine_restore_probe() {
        use std::os::unix::fs::PermissionsExt;

        let fixture = Fixture::new();
        write(&fixture.left.join("skip"), "bleibt links");
        write(&fixture.left.join("kopie"), "gewinnt links");
        write(&fixture.right.join("kopie"), "verliert rechts");
        let pair = PairId([116; 16]);
        let baseline_path = fixture._temp.path().join("state/legacy-blocked.json");
        let prepared = prepare_local_bidirectional_with_decisions(
            pair,
            "Legacy-Sperre",
            &fixture.left,
            &fixture.right,
            &baseline_path,
            &[
                resolution("skip", ConflictDecision::Skip),
                resolution("kopie", ConflictDecision::KeepLeft),
            ],
        )
        .unwrap();
        assert!(prepared.preview().stage_blocker.is_some());

        // Simuliert ein Journal einer älteren Version, die den heute gesperrten
        // Plan bereits persistiert hatte. Ein schreibgeschütztes Ziel macht jede
        // versehentlich gestartete Restore-Probe zuverlässig sichtbar.
        let journal = BidirectionalRunJournal::new(
            &prepared.preview().plan,
            prepared.left_binding.clone(),
            prepared.right_binding.clone(),
            &prepared.left_snapshot,
            &prepared.right_snapshot,
        )
        .unwrap();
        prepared.store.save_run_journal(&journal).unwrap();
        drop(prepared);
        let original_mode = std::fs::metadata(&fixture.right)
            .unwrap()
            .permissions()
            .mode();
        std::fs::set_permissions(&fixture.right, std::fs::Permissions::from_mode(0o555)).unwrap();

        let resumed = prepare_resume_local_bidirectional(
            "Legacy-Sperre",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        );

        std::fs::set_permissions(
            &fixture.right,
            std::fs::Permissions::from_mode(original_mode),
        )
        .unwrap();
        let resumed = resumed.expect("die Sperrvorschau darf keine Schreibprobe starten");
        assert!(resumed.preview().stage_blocker.is_some());
        assert!(resumed.prepared_runs.is_empty());
        assert_eq!(
            resumed.store.load_run_journal().unwrap().unwrap(),
            journal,
            "ein gesperrtes Resume darf das alte Journal nicht umschreiben"
        );
    }

    #[test]
    fn provider_sperrt_einseitiges_initiales_skip_ebenfalls_vor_dem_journal() {
        let fixture = Fixture::new();
        write(&fixture.left.join("nur-links"), "bleibt links");
        let pair = PairId([115; 16]);
        let baseline_path = fixture
            ._temp
            .path()
            .join("state/provider-one-sided-skip.json");
        let (left, right) = remote_test_endpoints(&fixture, crate::ProviderKind::Ftps);
        let prepared = prepare_provider_bidirectional_with_decisions(
            pair,
            "Provider Skip",
            left,
            right,
            &baseline_path,
            &[resolution("nur-links", ConflictDecision::Skip)],
        )
        .unwrap();

        assert!(prepared
            .preview()
            .stage_blocker
            .as_deref()
            .is_some_and(|reason| reason.contains("Erstbaseline")));
        assert!(prepared.store.load_run_journal().unwrap().is_none());
    }

    #[test]
    fn tombstone_wiederbelebung_kann_uebersprungen_oder_bestaetigt_werden() {
        let fixture = Fixture::new();
        for index in 0..20 {
            let name = format!("bestand-{index:02}");
            write(&fixture.left.join(&name), "bleibt");
            write(&fixture.right.join(&name), "bleibt");
        }
        write(&fixture.left.join("a"), "alt");
        write(&fixture.right.join("a"), "alt");
        let pair = PairId([35; 16]);
        let baseline_path = fixture._temp.path().join("state/pair.json");
        prepare_and_run(&fixture, pair, &baseline_path, false);
        std::fs::remove_file(fixture.left.join("a")).unwrap();
        std::fs::remove_file(fixture.right.join("a")).unwrap();
        prepare_and_run(&fixture, pair, &baseline_path, true);
        write(&fixture.left.join("a"), "wiederbelebt");

        let skipped = prepare_and_run_with_decisions(
            &fixture,
            pair,
            &baseline_path,
            false,
            &[resolution("a", ConflictDecision::Skip)],
        );
        assert!(!skipped.baseline_committed);
        assert!(!fixture.right.join("a").exists());
        let preserved = BaselineStore::open(&baseline_path)
            .unwrap()
            .load()
            .unwrap()
            .unwrap();
        assert!(preserved
            .tombstones
            .iter()
            .any(|item| item.path.display_lossy() == "a"));

        let accepted = prepare_and_run_with_decisions(
            &fixture,
            pair,
            &baseline_path,
            false,
            &[resolution("a", ConflictDecision::KeepLeft)],
        );
        assert_eq!(accepted.baseline_generation, 3);
        assert_eq!(
            std::fs::read(fixture.right.join("a")).unwrap(),
            b"wiederbelebt"
        );
        let baseline = BaselineStore::open(&baseline_path)
            .unwrap()
            .load()
            .unwrap()
            .unwrap();
        assert!(baseline
            .tombstones
            .iter()
            .all(|item| item.path.display_lossy() != "a"));
    }

    #[test]
    fn loeschung_gegen_aenderung_folgt_nur_expliziter_entscheidung() {
        let keep_change = Fixture::new();
        write(&keep_change.left.join("a"), "alt");
        write(&keep_change.right.join("a"), "alt");
        let pair = PairId([36; 16]);
        let baseline_path = keep_change._temp.path().join("state/pair.json");
        prepare_and_run(&keep_change, pair, &baseline_path, false);
        std::fs::remove_file(keep_change.left.join("a")).unwrap();
        write(&keep_change.right.join("a"), "geändert");
        prepare_and_run_with_decisions(
            &keep_change,
            pair,
            &baseline_path,
            false,
            &[resolution("a", ConflictDecision::KeepRight)],
        );
        assert_eq!(
            std::fs::read(keep_change.left.join("a")).unwrap(),
            "geändert".as_bytes()
        );

        let keep_deletion = Fixture::new();
        for index in 0..20 {
            let name = format!("bestand-{index:02}");
            write(&keep_deletion.left.join(&name), "bleibt");
            write(&keep_deletion.right.join(&name), "bleibt");
        }
        write(&keep_deletion.left.join("a"), "alt");
        write(&keep_deletion.right.join("a"), "alt");
        let pair = PairId([37; 16]);
        let baseline_path = keep_deletion._temp.path().join("state/pair.json");
        prepare_and_run(&keep_deletion, pair, &baseline_path, false);
        std::fs::remove_file(keep_deletion.left.join("a")).unwrap();
        write(&keep_deletion.right.join("a"), "geändert");
        let stats = prepare_and_run_with_decisions(
            &keep_deletion,
            pair,
            &baseline_path,
            true,
            &[resolution("a", ConflictDecision::KeepLeft)],
        );
        assert!(!keep_deletion.right.join("a").exists());
        assert_eq!(stats.runs[0].files_deleted, 1);
    }

    #[test]
    fn veraltete_und_doppelte_entscheidungen_scheitern_fail_closed() {
        let fixture = Fixture::new();
        write(&fixture.left.join("a"), "links");
        write(&fixture.right.join("a"), "rechts");
        let snapshots = fixture.snapshots();
        let bindings = fixture.bindings(&snapshots);
        let plan = plan_bidirectional(
            PairId([38; 16]),
            &bindings.0,
            &bindings.1,
            None,
            &snapshots.0,
            &snapshots.1,
        )
        .unwrap();
        let duplicate = vec![
            resolution("a", ConflictDecision::KeepLeft),
            resolution("a", ConflictDecision::KeepRight),
        ];
        assert!(resolve_conflicts(&plan, &snapshots.0, &snapshots.1, &duplicate).is_err());
        assert!(resolve_conflicts(
            &plan,
            &snapshots.0,
            &snapshots.1,
            &[resolution("fremd", ConflictDecision::Skip)]
        )
        .is_err());
        let keep_both = resolve_conflicts(
            &plan,
            &snapshots.0,
            &snapshots.1,
            &[resolution(
                "a",
                ConflictDecision::KeepBoth {
                    primary: EndpointSide::Left,
                    conflict_path: BinaryRelativePath(vec![b"a-konflikt".to_vec()]),
                },
            )],
        )
        .unwrap();
        assert!(keep_both.executable);
        assert_eq!(keep_both.actions.len(), 3);
    }

    #[test]
    fn beide_behalten_materialisiert_verlierer_vor_dem_originalersatz() {
        let fixture = Fixture::new();
        write(&fixture.left.join("bericht.txt"), "links");
        write(&fixture.right.join("bericht.txt"), "rechts");
        let pair = PairId([39; 16]);
        let baseline_path = fixture._temp.path().join("state/pair.json");
        let stats = prepare_and_run_with_decisions(
            &fixture,
            pair,
            &baseline_path,
            true,
            &[resolution(
                "bericht.txt",
                ConflictDecision::KeepBoth {
                    primary: EndpointSide::Left,
                    conflict_path: BinaryRelativePath(
                        vec![b"bericht-rechts-konflikt.txt".to_vec()],
                    ),
                },
            )],
        );
        assert_eq!(stats.runs.len(), 3);
        for root in [&fixture.left, &fixture.right] {
            assert_eq!(std::fs::read(root.join("bericht.txt")).unwrap(), b"links");
            assert_eq!(
                std::fs::read(root.join("bericht-rechts-konflikt.txt")).unwrap(),
                b"rechts"
            );
        }
        let baseline = BaselineStore::open(&baseline_path)
            .unwrap()
            .load()
            .unwrap()
            .unwrap();
        assert_eq!(baseline.entries.len(), 2);
    }

    #[test]
    fn beide_behalten_bindet_kollisionsfreien_namen() {
        let fixture = Fixture::new();
        write(&fixture.left.join("a"), "links");
        write(&fixture.right.join("a"), "rechts");
        write(&fixture.left.join("belegt"), "x");
        let pair = PairId([40; 16]);
        let baseline_path = fixture._temp.path().join("state/pair.json");
        let result = prepare_local_bidirectional_with_decisions(
            pair,
            "Konfliktpaar",
            &fixture.left,
            &fixture.right,
            &baseline_path,
            &[resolution(
                "a",
                ConflictDecision::KeepBoth {
                    primary: EndpointSide::Right,
                    conflict_path: BinaryRelativePath(vec![b"belegt".to_vec()]),
                },
            )],
        );
        assert!(result.is_err());
        assert_eq!(std::fs::read(fixture.left.join("a")).unwrap(), b"links");
        assert_eq!(std::fs::read(fixture.right.join("a")).unwrap(), b"rechts");
    }

    #[test]
    fn beide_behalten_verweigert_namensalias_zwischen_neuen_konfliktzielen() {
        let fixture = Fixture::new();
        for name in ["a", "b"] {
            write(&fixture.left.join(name), "links");
            write(&fixture.right.join(name), "rechts");
        }
        let snapshots = fixture.snapshots();
        let bindings = fixture.bindings(&snapshots);
        let plan = plan_bidirectional(
            PairId([85; 16]),
            &bindings.0,
            &bindings.1,
            None,
            &snapshots.0,
            &snapshots.1,
        )
        .unwrap();
        let decisions = |first: &str, second: &str| {
            [("a", first), ("b", second)].map(|(original, target)| {
                resolution(
                    original,
                    ConflictDecision::KeepBoth {
                        primary: EndpointSide::Left,
                        conflict_path: BinaryRelativePath(vec![target.as_bytes().to_vec()]),
                    },
                )
            })
        };
        assert!(
            resolve_conflicts(
                &plan,
                &snapshots.0,
                &snapshots.1,
                &decisions("kopie-a.txt", "kopie-b.txt"),
            )
            .unwrap()
            .executable
        );
        let distinct = decisions("kopie-a.txt", "kopie-b.txt");
        let partial = resolve_conflicts(&plan, &snapshots.0, &snapshots.1, &distinct[..1]).unwrap();
        assert!(
            resolve_conflicts(&partial, &snapshots.0, &snapshots.1, &distinct[1..])
                .unwrap()
                .executable
        );
        for (first, second) in [
            ("kopie.txt", "Kopie.txt"),
            ("Änderung.txt", "A\u{308}nderung.txt"),
        ] {
            assert!(
                resolve_conflicts(&plan, &snapshots.0, &snapshots.1, &decisions(first, second),)
                    .is_err(),
                "Zwei geplante Konfliktkopien kollidieren: {first:?}, {second:?}"
            );
            let choices = decisions(first, second);
            let partial =
                resolve_conflicts(&plan, &snapshots.0, &snapshots.1, &choices[..1]).unwrap();
            assert!(
                resolve_conflicts(&partial, &snapshots.0, &snapshots.1, &choices[1..]).is_err(),
                "Schrittweise geplante Konfliktkopien kollidieren: {first:?}, {second:?}"
            );
        }
        for root in [&fixture.left, &fixture.right] {
            assert_eq!(std::fs::read_dir(root).unwrap().count(), 2);
            let expected: &[u8] = if root == &fixture.left {
                b"links"
            } else {
                b"rechts"
            };
            for name in ["a", "b"] {
                assert_eq!(std::fs::read(root.join(name)).unwrap(), expected);
            }
        }
    }

    #[test]
    fn konfliktname_bindet_seite_utc_und_zufall_neben_dem_original() {
        let original = BinaryRelativePath(vec![b"ordner".to_vec(), b"bericht.txt".to_vec()]);
        let generated = generate_conflict_path(&original, EndpointSide::Right).unwrap();
        assert_eq!(generated.0[0], b"ordner");
        let name = std::str::from_utf8(&generated.0[1]).unwrap();
        assert!(name.starts_with("bericht (Konflikt rechts "));
        assert!(name.ends_with(".txt"));
        assert!(name.contains('T') && name.contains("Z "));
        assert_ne!(
            generated,
            generate_conflict_path(&original, EndpointSide::Right).unwrap()
        );
    }

    #[test]
    fn journal_existiert_vor_bestaetigung_und_falsche_phrase_verwirft_es() {
        let fixture = Fixture::new();
        let pair = PairId([41; 16]);
        let baseline_path = fixture._temp.path().join("state/pair.json");
        let prepared = prepare_local_bidirectional(
            pair,
            "Journalpaar",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        let journal = prepared.store.load_run_journal().unwrap().unwrap();
        assert_eq!(journal.state, BidirectionalRunState::Prepared);
        assert!(journal.projections.is_empty());
        assert!(prepared.confirm("falsch", false).is_err());
        let store = BaselineStore::open(&baseline_path).unwrap();
        assert!(store.load_run_journal().unwrap().is_none());
    }

    #[test]
    fn teilcommit_bleibt_im_journal_und_blockiert_neuen_normalplan() {
        let fixture = Fixture::new();
        write(&fixture.left.join("bericht.txt"), "links");
        write(&fixture.right.join("bericht.txt"), "rechts");
        let pair = PairId([42; 16]);
        let baseline_path = fixture._temp.path().join("state/pair.json");
        let conflict_name = "bericht-rechts-konflikt.txt";
        let prepared = prepare_local_bidirectional_with_decisions(
            pair,
            "Journalpaar",
            &fixture.left,
            &fixture.right,
            &baseline_path,
            &[resolution(
                "bericht.txt",
                ConflictDecision::KeepBoth {
                    primary: EndpointSide::Left,
                    conflict_path: BinaryRelativePath(vec![conflict_name.as_bytes().to_vec()]),
                },
            )],
        )
        .unwrap();
        let phrase = prepared.preview().confirmation_phrase.clone();
        let run = prepared.confirm(&phrase, true).unwrap();
        // Die Kollision entsteht erst nach der Permit-Ausgabe auf der zweiten
        // Zielseite. Die erste Konfliktkopie ist dann bereits ein echter Teilcommit.
        write(&fixture.right.join(conflict_name), "fremd");
        assert!(run
            .execute(&crate::Cancel::new(), &mut ignore_progress)
            .is_err());
        assert_eq!(
            std::fs::read(fixture.left.join(conflict_name)).unwrap(),
            b"rechts"
        );
        assert_eq!(
            std::fs::read(fixture.right.join(conflict_name)).unwrap(),
            b"fremd"
        );
        let store = BaselineStore::open(&baseline_path).unwrap();
        let journal = store.load_run_journal().unwrap().unwrap();
        assert_eq!(journal.state, BidirectionalRunState::Running);
        assert_eq!(
            journal.projections[0].state,
            BidirectionalProjectionState::Committed
        );
        assert_eq!(
            journal.projections[1].state,
            BidirectionalProjectionState::Running
        );
        assert_eq!(
            journal.projections[2].state,
            BidirectionalProjectionState::Prepared
        );
        drop(store);
        assert!(prepare_local_bidirectional(
            pair,
            "Journalpaar",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .is_err());
        assert!(
            discard_unchanged_bidirectional_run(&baseline_path, &fixture.left, &fixture.right)
                .is_err()
        );

        std::fs::remove_file(fixture.right.join(conflict_name)).unwrap();
        let resumed = prepare_resume_local_bidirectional(
            "Journalpaar",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        assert_eq!(resumed.prepared_run_ordinals, vec![1, 2]);
        assert!(resumed.confirm("falsch", true).is_err());
        assert!(load_bidirectional_run_journal(&baseline_path)
            .unwrap()
            .is_some());
        let resumed = prepare_resume_local_bidirectional(
            "Journalpaar",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        let phrase = resumed.preview().confirmation_phrase.clone();
        let stats = resumed
            .confirm(&phrase, true)
            .unwrap()
            .execute(&crate::Cancel::new(), &mut ignore_progress)
            .unwrap();
        finish_bidirectional_run_completion(&baseline_path).unwrap();
        assert_eq!(stats.baseline_generation, 1);
        for root in [&fixture.left, &fixture.right] {
            assert_eq!(std::fs::read(root.join("bericht.txt")).unwrap(), b"links");
            assert_eq!(std::fs::read(root.join(conflict_name)).unwrap(), b"rechts");
        }
        let store = BaselineStore::open(&baseline_path).unwrap();
        assert!(store.load_run_journal().unwrap().is_none());
    }

    #[test]
    fn resume_lehnt_einen_dritten_ungebundenen_zustand_ab() {
        let fixture = Fixture::new();
        let pair = PairId([44; 16]);
        let baseline_path = fixture._temp.path().join("state/pair.json");
        prepare_and_run(&fixture, pair, &baseline_path, false);
        write(&fixture.left.join("neu"), "quelle");
        let prepared = prepare_local_bidirectional(
            pair,
            "Journalpaar",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        let phrase = prepared.preview().confirmation_phrase.clone();
        let run = prepared.confirm(&phrase, false).unwrap();
        write(&fixture.right.join("neu"), "fremd");
        assert!(run
            .execute(&crate::Cancel::new(), &mut ignore_progress)
            .is_err());
        write(&fixture.right.join("neu"), "noch-anders");
        assert!(prepare_resume_local_bidirectional(
            "Journalpaar",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .is_err());
    }

    #[test]
    fn rollbackabschluss_bleibt_bis_terminalem_queuecommit_journalgebunden() {
        let fixture = Fixture::new();
        write(&fixture.left.join("bericht.txt"), "links");
        write(&fixture.right.join("bericht.txt"), "rechts");
        let pair = PairId([45; 16]);
        let baseline_path = fixture._temp.path().join("state/pair.json");
        let conflict_name = "bericht-rechts-rollback.txt";
        let prepared = prepare_local_bidirectional_with_decisions(
            pair,
            "Rollbackpaar",
            &fixture.left,
            &fixture.right,
            &baseline_path,
            &[resolution(
                "bericht.txt",
                ConflictDecision::KeepBoth {
                    primary: EndpointSide::Left,
                    conflict_path: BinaryRelativePath(vec![conflict_name.as_bytes().to_vec()]),
                },
            )],
        )
        .unwrap();
        let phrase = prepared.preview().confirmation_phrase.clone();
        let run = prepared.confirm(&phrase, true).unwrap();
        write(&fixture.right.join(conflict_name), "fremd");
        assert!(run
            .execute(&crate::Cancel::new(), &mut ignore_progress)
            .is_err());
        std::fs::remove_file(fixture.right.join(conflict_name)).unwrap();

        let queue_path = fixture._temp.path().join("state/rollback-queue.json");
        let queue = crate::OperationQueue::open(&queue_path).unwrap();
        let queued = queue
            .enqueue_claimed(crate::QueueOperation::Bidirectional {
                pair_id: pair,
                pair_name: "Rollbackpaar".into(),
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
                "Teilwirkung wartet auf Rollback",
            )
            .unwrap();

        let rollback = prepare_local_bidirectional_rollback(
            "Rollbackpaar",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        assert_eq!(rollback.preview().committed_projections, 1);
        let phrase = rollback.preview().confirmation_phrase.clone();
        let stats = rollback
            .confirm(&phrase)
            .unwrap()
            .execute(&crate::Cancel::new())
            .unwrap();
        assert_eq!(stats.projections_rolled_back, 1);
        assert_eq!(stats.rollback_quarantines.len(), 1);
        assert!(!fixture.left.join(conflict_name).exists());
        assert!(!fixture.right.join(conflict_name).exists());
        assert_eq!(
            std::fs::read(fixture.left.join("bericht.txt")).unwrap(),
            b"links"
        );
        assert_eq!(
            std::fs::read(fixture.right.join("bericht.txt")).unwrap(),
            b"rechts"
        );
        assert_eq!(
            std::fs::read(Path::new(&stats.rollback_quarantines[0]).join(conflict_name)).unwrap(),
            b"rechts"
        );
        let store = BaselineStore::open(&baseline_path).unwrap();
        assert!(store.load().unwrap().is_none());
        // Der vollständig rückgängig gemachte Lauf bleibt bis zum bewiesenen
        // terminalen Queuecommit als mutationsloser Abschluss gebunden. Würde
        // das Journal hier schon fehlen, könnte ein Queue-Schreibfehler den alten
        // Eintrag später fälschlich als normalen Retry anbieten.
        let expected = store.load_run_journal().unwrap().unwrap();
        assert_eq!(expected.state, BidirectionalRunState::RollbackCommitted);
        drop(store);
        assert_eq!(
            classify_bidirectional_run_recovery(&baseline_path).unwrap(),
            BidirectionalRunRecovery::RollbackCompletionCleanup
        );

        // Beide Queue-Schreibversuche scheitern sicher vor dem Rename. Das
        // weiterhin vorhandene Core-Journal muss schon den lebenden Prozess auf
        // mutationslosen Rollback-Abschluss statt normalen Retry lenken.
        let writes = std::cell::Cell::new(0_u8);
        let error = queue
            .finish_bidirectional_after_effect_using(
                &queued.operation_id,
                true,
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
            Some(crate::queue::BidirectionalCompletionRecovery::RolledBack)
        );
        assert_eq!(
            crate::error_code(&queue.retry(&queued.operation_id).unwrap_err()),
            crate::ErrorCode::OutcomeUnclear
        );

        let resume_error = prepare_resume_local_bidirectional(
            "Rollbackpaar",
            Path::new("darf-nicht-geoeffnet-werden-links"),
            Path::new("darf-nicht-geoeffnet-werden-rechts"),
            &baseline_path,
        )
        .err()
        .expect("RollbackCommitted darf nie als normaler Resume-Lauf starten");
        assert_eq!(resume_error.kind(), io::ErrorKind::AlreadyExists);
        let rollback_error = prepare_local_bidirectional_rollback(
            "Rollbackpaar",
            Path::new("darf-nicht-geoeffnet-werden-links"),
            Path::new("darf-nicht-geoeffnet-werden-rechts"),
            &baseline_path,
        )
        .err()
        .expect("RollbackCommitted darf keinen zweiten Rollback starten");
        assert_eq!(rollback_error.kind(), io::ErrorKind::AlreadyExists);
        drop(queue);

        let queue = crate::OperationQueue::open(&queue_path).unwrap();
        let recovered = &queue.snapshot().entries[0];
        assert_eq!(recovered.state, crate::QueueState::Interrupted);
        assert!(!recovered.recovery_available);
        assert_eq!(
            recovered.bidirectional_completion_recovery,
            Some(crate::queue::BidirectionalCompletionRecovery::RolledBack)
        );
        assert_eq!(
            crate::error_code(&queue.retry(&queued.operation_id).unwrap_err()),
            crate::ErrorCode::OutcomeUnclear
        );

        // Auch der wiederaufgenommene Abschluss schreibt zuerst den terminalen
        // Queuezustand samt Marker. Erst danach simulieren wir ein wirksames
        // Unlink, dessen Parent-fsync weiterhin fehlschlägt.
        queue
            .finish_bidirectional_after_effect(
                &queued.operation_id,
                true,
                crate::Progress::default(),
            )
            .unwrap();
        let terminal = &queue.snapshot().entries[0];
        assert_eq!(terminal.state, crate::QueueState::Cancelled);
        assert_eq!(
            terminal.bidirectional_completion_recovery,
            Some(crate::queue::BidirectionalCompletionRecovery::RolledBack)
        );

        let store = BaselineStore::open(&baseline_path).unwrap();
        let expected = store.load_run_journal().unwrap().unwrap();
        let syncs = std::cell::Cell::new(0_u8);
        let cleanup_error = store
            .remove_run_journal_reconciled_using(
                &expected,
                |path| std::fs::remove_file(path),
                |_| {
                    syncs.set(syncs.get() + 1);
                    Err(io::Error::other("simulierter Parent-fsync-Fehler"))
                },
            )
            .unwrap_err();
        assert_eq!(
            crate::error_code(&cleanup_error),
            crate::ErrorCode::OutcomeUnclear
        );
        assert_eq!(syncs.get(), 2);
        assert!(store.load_run_journal().unwrap().is_none());
        drop(store);
        drop(queue);

        let queue = crate::OperationQueue::open(&queue_path).unwrap();
        assert_eq!(
            crate::error_code(&queue.retry(&queued.operation_id).unwrap_err()),
            crate::ErrorCode::OutcomeUnclear
        );
        queue
            .finish_bidirectional_completion_recovery(&queued.operation_id)
            .unwrap();
        let finished = &queue.snapshot().entries[0];
        assert_eq!(finished.state, crate::QueueState::Cancelled);
        assert!(finished.bidirectional_completion_recovery.is_none());
        assert_eq!(
            classify_bidirectional_run_recovery(&baseline_path).unwrap(),
            BidirectionalRunRecovery::Absent
        );
    }
