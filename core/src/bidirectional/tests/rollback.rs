    #[test]
    fn rollbackabschluss_bleibt_an_die_alte_baseline_gebunden() {
        let fixture = Fixture::new();
        write(&fixture.left.join("bericht.txt"), "alt");
        write(&fixture.right.join("bericht.txt"), "alt");
        let pair = PairId([114; 16]);
        let baseline_path = fixture._temp.path().join("state/bound-rollback.json");
        prepare_and_run(&fixture, pair, &baseline_path, false);
        write(&fixture.left.join("bericht.txt"), "links");
        write(&fixture.right.join("bericht.txt"), "rechts");

        let conflict_name = "bericht-rechts-rollback.txt";
        let prepared = prepare_local_bidirectional_with_decisions(
            pair,
            "Gebundener Rollback",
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
        write(&fixture.right.join(conflict_name), "spaete Kollision");
        assert!(run
            .execute(&crate::Cancel::new(), &mut ignore_progress)
            .is_err());
        std::fs::remove_file(fixture.right.join(conflict_name)).unwrap();

        let rollback = prepare_local_bidirectional_rollback(
            "Gebundener Rollback",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        let phrase = rollback.preview().confirmation_phrase.clone();
        rollback
            .confirm(&phrase)
            .unwrap()
            .execute(&crate::Cancel::new())
            .unwrap();

        let store = BaselineStore::open(&baseline_path).unwrap();
        let original = store.load().unwrap().unwrap();
        let mut changed = original.clone();
        changed.generation += 1;
        changed.body_digest = changed.canonical_digest().unwrap();
        store.save(&changed).unwrap();
        drop(store);

        assert_eq!(
            classify_bidirectional_run_recovery(&baseline_path).unwrap(),
            BidirectionalRunRecovery::ResumeOrRollback
        );
        let error = finish_bidirectional_rollback_completion(&baseline_path).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(load_bidirectional_run_journal(&baseline_path)
            .unwrap()
            .is_some());

        let store = BaselineStore::open(&baseline_path).unwrap();
        store.save(&original).unwrap();
        drop(store);
        assert_eq!(
            classify_bidirectional_run_recovery(&baseline_path).unwrap(),
            BidirectionalRunRecovery::RollbackCompletionCleanup
        );
        finish_bidirectional_rollback_completion(&baseline_path).unwrap();
        assert!(load_bidirectional_run_journal(&baseline_path)
            .unwrap()
            .is_none());
    }

    #[test]
    fn legacy_v7_baselineabschluss_ohne_folgedigest_bleibt_nur_cleanup() {
        let fixture = Fixture::new();
        let pair = PairId([96; 16]);
        let baseline_path = fixture._temp.path().join("state/legacy-v7.json");
        prepare_and_run(&fixture, pair, &baseline_path, false);
        write(&fixture.left.join("neu.txt"), "legacy");

        let prepared = prepare_local_bidirectional(
            pair,
            "Legacy-v7-Paar",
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

        let store = BaselineStore::open(&baseline_path).unwrap();
        store
            .update_run_journal(|journal| {
                assert_eq!(journal.version, RUN_JOURNAL_VERSION);
                assert_eq!(journal.state, BidirectionalRunState::BaselineCommitted);
                journal.committed_baseline_digest = None;
                Ok(())
            })
            .unwrap();
        let serialized = std::fs::read_to_string(store.run_journal_path()).unwrap();
        assert!(!serialized.contains("committed_baseline_digest"));
        drop(store);

        assert_eq!(
            classify_bidirectional_run_recovery(&baseline_path).unwrap(),
            BidirectionalRunRecovery::CompletionCleanup
        );
        let resume = prepare_resume_local_bidirectional(
            "Legacy-v7-Paar",
            Path::new("darf-nicht-geoeffnet-werden-links"),
            Path::new("darf-nicht-geoeffnet-werden-rechts"),
            &baseline_path,
        )
        .err()
        .expect("Legacy-BaselineCommitted darf nie Resume anbieten");
        assert_eq!(resume.kind(), io::ErrorKind::AlreadyExists);
        finish_bidirectional_run_completion(&baseline_path).unwrap();
        assert_eq!(
            classify_bidirectional_run_recovery(&baseline_path).unwrap(),
            BidirectionalRunRecovery::Absent
        );
    }

    #[test]
    fn additiver_verzeichnis_teilcommit_rollt_als_ganzer_unterbaum_zurueck() {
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
        write(&fixture.left.join("projekt/links"), "links");
        write(&fixture.right.join("projekt/rechts"), "rechts");
        let baseline_path = fixture._temp.path().join("state/pair.json");
        let conflict_name = "projekt-rechts-rollback";
        let prepared = prepare_local_bidirectional_with_decisions(
            PairId([57; 16]),
            "Ordnerrollback",
            &fixture.left,
            &fixture.right,
            &baseline_path,
            &[resolution(
                "projekt",
                ConflictDecision::KeepBoth {
                    primary: EndpointSide::Left,
                    conflict_path: BinaryRelativePath(vec![conflict_name.as_bytes().to_vec()]),
                },
            )],
        )
        .unwrap();
        let phrase = prepared.preview().confirmation_phrase.clone();
        let run = prepared.confirm(&phrase, true).unwrap();
        std::fs::create_dir(fixture.right.join(conflict_name)).unwrap();
        assert!(run
            .execute(&crate::Cancel::new(), &mut ignore_progress)
            .is_err());
        std::fs::remove_dir(fixture.right.join(conflict_name)).unwrap();
        assert_eq!(
            std::fs::read(fixture.left.join(conflict_name).join("rechts")).unwrap(),
            b"rechts"
        );

        let prepared = prepare_local_bidirectional_rollback(
            "Ordnerrollback",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        let phrase = prepared.preview().confirmation_phrase.clone();
        let stats = prepared
            .confirm(&phrase)
            .unwrap()
            .execute(&crate::Cancel::new())
            .unwrap();
        assert!(!fixture.left.join(conflict_name).exists());
        assert_eq!(stats.projections_rolled_back, 1);
        assert_eq!(
            std::fs::read(
                Path::new(&stats.rollback_quarantines[0])
                    .join(conflict_name)
                    .join("rechts")
            )
            .unwrap(),
            b"rechts"
        );
    }

    #[test]
    fn verzeichnisprojektion_rollt_addition_und_modus_pfadgetreu_zurueck() {
        let fixture = Fixture::new();
        std::fs::create_dir(fixture.left.join("projekt")).unwrap();
        std::fs::create_dir(fixture.right.join("projekt")).unwrap();
        // Die Baseline darf nicht von der pro Rechner konfigurierten umask abhängen.
        // Nur die spätere linke 0700-Änderung soll als echte Metadatenwirkung gelten.
        for root in [&fixture.left, &fixture.right] {
            std::fs::set_permissions(root.join("projekt"), std::fs::Permissions::from_mode(0o755))
                .unwrap();
        }
        for index in 0..48 {
            let name = format!("gleich-{index:02}");
            write(&fixture.left.join("projekt").join(&name), "gleich");
            write(&fixture.right.join("projekt").join(&name), "gleich");
        }
        write(&fixture.left.join("projekt/alt"), "alt");
        write(&fixture.right.join("projekt/alt"), "alt");
        write(&fixture.left.join("spaeter-loeschen"), "gebunden");
        write(&fixture.right.join("spaeter-loeschen"), "gebunden");
        let baseline_path = fixture._temp.path().join("state/pair.json");
        let pair = PairId([58; 16]);
        prepare_and_run(&fixture, pair, &baseline_path, false);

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
        write(&fixture.left.join("projekt/neu"), "neu");
        std::fs::remove_file(fixture.left.join("spaeter-loeschen")).unwrap();
        let prepared = prepare_local_bidirectional(
            pair,
            "Unterbaumrollback",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        let phrase = prepared.preview().confirmation_phrase.clone();
        let run = prepared.confirm(&phrase, true).unwrap();
        // Die aufgeschobene Löschung muss den fremden Inhalt erkennen. Davor sind
        // die gebundenen Projekt-Unterbaumprojektionen bereits committed.
        write(&fixture.right.join("spaeter-loeschen"), "fremd");
        assert!(run
            .execute(&crate::Cancel::new(), &mut ignore_progress)
            .is_err());
        write(&fixture.right.join("spaeter-loeschen"), "gebunden");
        assert!(fixture.right.join("projekt/neu").exists());
        assert!(fixture.right.join("projekt/alt").exists());

        let prepared = prepare_local_bidirectional_rollback(
            "Unterbaumrollback",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        let phrase = prepared.preview().confirmation_phrase.clone();
        prepared
            .confirm(&phrase)
            .unwrap()
            .execute(&crate::Cancel::new())
            .unwrap();
        assert!(!fixture.right.join("projekt/neu").exists());
        assert_eq!(
            std::fs::read(fixture.right.join("projekt/alt")).unwrap(),
            b"alt"
        );
        assert_eq!(
            std::fs::metadata(fixture.right.join("projekt"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o755
        );
        assert_eq!(
            std::fs::read(fixture.right.join("spaeter-loeschen")).unwrap(),
            b"gebunden"
        );
    }

    #[test]
    fn geloeschter_verzeichnis_teilcommit_wird_mit_unterbaum_wiederhergestellt() {
        let fixture = Fixture::new();
        for index in 0..48 {
            let name = format!("bestand-{index:02}");
            write(&fixture.left.join(&name), "bleibt");
            write(&fixture.right.join(&name), "bleibt");
        }
        std::fs::create_dir(fixture.left.join("weg")).unwrap();
        std::fs::create_dir(fixture.right.join("weg")).unwrap();
        write(&fixture.left.join("weg/kind"), "original");
        write(&fixture.right.join("weg/kind"), "original");
        let baseline_path = fixture._temp.path().join("state/pair.json");
        let pair = PairId([59; 16]);
        prepare_and_run(&fixture, pair, &baseline_path, false);
        std::fs::remove_dir_all(fixture.left.join("weg")).unwrap();
        let prepared = prepare_local_bidirectional(
            pair,
            "Ordnerlöschrollback",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        let phrase = prepared.preview().confirmation_phrase.clone();
        let run = prepared.confirm(&phrase, true).unwrap();
        let LocalBidirectionalRun {
            staging: _staging,
            store,
            runs,
            run_ordinals,
            ..
        } = run;
        assert_eq!(run_ordinals, vec![0]);
        store
            .update_run_journal(|journal| {
                journal.state = BidirectionalRunState::Running;
                journal.projections[0].state = BidirectionalProjectionState::Running;
                Ok(())
            })
            .unwrap();
        let result = runs
            .into_iter()
            .next()
            .unwrap()
            .execute(&crate::Cancel::new(), &mut ignore_progress)
            .unwrap();
        store
            .update_run_journal(|journal| {
                journal.projections[0].state = BidirectionalProjectionState::Committed;
                journal.projections[0].quarantine = result.quarantine.clone();
                Ok(())
            })
            .unwrap();
        drop(store);
        assert!(!fixture.right.join("weg").exists());

        let prepared = prepare_local_bidirectional_rollback(
            "Ordnerlöschrollback",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        let phrase = prepared.preview().confirmation_phrase.clone();
        prepared
            .confirm(&phrase)
            .unwrap()
            .execute(&crate::Cancel::new())
            .unwrap();
        assert!(!fixture.left.join("weg").exists());
        assert_eq!(
            std::fs::read(fixture.right.join("weg/kind")).unwrap(),
            b"original"
        );
    }

    #[test]
    fn rollback_crash_nach_claim_wird_aus_dem_baumzustand_abgeschlossen() {
        let fixture = Fixture::new();
        write(&fixture.left.join("a"), "links");
        write(&fixture.right.join("a"), "rechts");
        let pair = PairId([46; 16]);
        let baseline_path = fixture._temp.path().join("state/pair.json");
        let conflict_name = "a-rollback";
        let prepared = prepare_local_bidirectional_with_decisions(
            pair,
            "Crashrollback",
            &fixture.left,
            &fixture.right,
            &baseline_path,
            &[resolution(
                "a",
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

        let prepared = prepare_local_bidirectional_rollback(
            "Crashrollback",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        let phrase = prepared.preview().confirmation_phrase.clone();
        let rollback = prepared.confirm(&phrase).unwrap();
        let LocalBidirectionalRollback {
            staging: _staging,
            left_root,
            left_vfs,
            store,
            mut journal,
            ..
        } = rollback;
        let delta = projection_rollback_units(&journal, 0).unwrap().remove(0);
        let (expected_left, _) = expected_maps_after_prefix(&journal, 1).unwrap();
        let parent = left_root.parent().unwrap();
        let mut quarantine_leases = Vec::new();
        let run_root = ensure_rollback_quarantine(
            &store,
            &mut journal,
            EndpointSide::Left,
            left_vfs.as_ref(),
            parent,
            &left_root,
            &mut quarantine_leases,
        )
        .unwrap();
        quarantine_rollback_entry(
            left_vfs.as_ref(),
            &left_root,
            &run_root,
            &delta.path,
            delta.after.as_ref().unwrap(),
            &expected_left,
        )
        .unwrap();
        // Simulation: Prozess endet nach dem Rename, aber vor dem Status-Commit.
        drop(quarantine_leases);
        drop(store);

        let resumed = prepare_local_bidirectional_rollback(
            "Crashrollback",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        assert_eq!(resumed.preview().committed_projections, 0);
        let phrase = resumed.preview().confirmation_phrase.clone();
        let stats = resumed
            .confirm(&phrase)
            .unwrap()
            .execute(&crate::Cancel::new())
            .unwrap();
        assert_eq!(stats.projections_rolled_back, 0);
        assert_eq!(
            std::fs::read(Path::new(&stats.rollback_quarantines[0]).join(conflict_name)).unwrap(),
            b"rechts"
        );
        assert_eq!(
            classify_bidirectional_run_recovery(&baseline_path).unwrap(),
            BidirectionalRunRecovery::RollbackCompletionCleanup
        );
        finish_bidirectional_rollback_completion(&baseline_path).unwrap();
        assert!(load_bidirectional_run_journal(&baseline_path)
            .unwrap()
            .is_none());
    }

    #[test]
    fn ersetzungs_teilcommit_quarantaenisiert_neuversion_und_stellt_altversion_wieder_her() {
        let fixture = Fixture::new();
        write(&fixture.left.join("a"), "baseline");
        write(&fixture.right.join("a"), "baseline");
        let pair = PairId([47; 16]);
        let baseline_path = fixture._temp.path().join("state/pair.json");
        prepare_and_run(&fixture, pair, &baseline_path, false);
        write(&fixture.left.join("a"), "links-neu");
        write(&fixture.right.join("a"), "rechts-neu");
        let prepared = prepare_local_bidirectional_with_decisions(
            pair,
            "Ersetzungsrollback",
            &fixture.left,
            &fixture.right,
            &baseline_path,
            &[resolution("a", ConflictDecision::KeepLeft)],
        )
        .unwrap();
        let phrase = prepared.preview().confirmation_phrase.clone();
        let run = prepared.confirm(&phrase, true).unwrap();
        let LocalBidirectionalRun {
            staging: _staging,
            store,
            runs,
            run_ordinals,
            right_root,
            right_vfs,
            ..
        } = run;
        assert_eq!(run_ordinals, vec![0]);
        store
            .update_run_journal(|journal| {
                journal.state = BidirectionalRunState::Running;
                journal.projections[0].state = BidirectionalProjectionState::Running;
                Ok(())
            })
            .unwrap();
        let result = runs
            .into_iter()
            .next()
            .unwrap()
            .execute(&crate::Cancel::new(), &mut ignore_progress)
            .unwrap();
        store
            .update_run_journal(|journal| {
                journal.projections[0].state = BidirectionalProjectionState::Committed;
                journal.projections[0].quarantine = result.quarantine.clone();
                Ok(())
            })
            .unwrap();
        drop(store);
        assert_eq!(
            std::fs::read(fixture.right.join("a")).unwrap(),
            b"links-neu"
        );

        let forward_run = PathBuf::from(result.quarantine.as_ref().unwrap());
        let foreign_lease =
            crate::quarantine::lease_quarantine_run(right_vfs.as_ref(), &forward_run, &right_root)
                .unwrap();
        let blocked = prepare_local_bidirectional_rollback(
            "Ersetzungsrollback",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        let blocked_phrase = blocked.preview().confirmation_phrase.clone();
        let error = blocked
            .confirm(&blocked_phrase)
            .unwrap()
            .execute(&crate::Cancel::new())
            .unwrap_err();
        assert_eq!(crate::error_code(&error), crate::ErrorCode::QuarantineBusy);
        assert_eq!(
            std::fs::read(fixture.right.join("a")).unwrap(),
            b"links-neu",
            "Lease-Konflikt muss vor der ersten Rollback-Dateimutation wirken"
        );
        drop(foreign_lease);

        let prepared = prepare_local_bidirectional_rollback(
            "Ersetzungsrollback",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        let phrase = prepared.preview().confirmation_phrase.clone();
        let stats = prepared
            .confirm(&phrase)
            .unwrap()
            .execute(&crate::Cancel::new())
            .unwrap();
        assert_eq!(stats.projections_rolled_back, 1);
        assert_eq!(std::fs::read(fixture.left.join("a")).unwrap(), b"links-neu");
        assert_eq!(
            std::fs::read(fixture.right.join("a")).unwrap(),
            b"rechts-neu"
        );
        assert_eq!(
            std::fs::read(Path::new(&stats.rollback_quarantines[0]).join("a")).unwrap(),
            b"links-neu"
        );
        let baseline = BaselineStore::open(&baseline_path)
            .unwrap()
            .load()
            .unwrap()
            .unwrap();
        assert_eq!(baseline.generation, 1);
    }

    #[test]
    fn ersetzungsrollback_setzt_nach_crash_zwischen_beiden_renames_fort() {
        let fixture = Fixture::new();
        write(&fixture.left.join("a"), "alt");
        write(&fixture.right.join("a"), "alt");
        let pair = PairId([48; 16]);
        let baseline_path = fixture._temp.path().join("state/pair.json");
        prepare_and_run(&fixture, pair, &baseline_path, false);
        write(&fixture.left.join("a"), "links");
        write(&fixture.right.join("a"), "rechts");
        let prepared = prepare_local_bidirectional_with_decisions(
            pair,
            "Crashrestore",
            &fixture.left,
            &fixture.right,
            &baseline_path,
            &[resolution("a", ConflictDecision::KeepLeft)],
        )
        .unwrap();
        let phrase = prepared.preview().confirmation_phrase.clone();
        let run = prepared.confirm(&phrase, true).unwrap();
        let LocalBidirectionalRun {
            staging: _staging,
            store,
            runs,
            run_ordinals,
            ..
        } = run;
        store
            .update_run_journal(|journal| {
                journal.state = BidirectionalRunState::Running;
                journal.projections[0].state = BidirectionalProjectionState::Running;
                Ok(())
            })
            .unwrap();
        let result = runs
            .into_iter()
            .next()
            .unwrap()
            .execute(&crate::Cancel::new(), &mut ignore_progress)
            .unwrap();
        assert_eq!(run_ordinals, vec![0]);
        store
            .update_run_journal(|journal| {
                journal.projections[0].state = BidirectionalProjectionState::Committed;
                journal.projections[0].quarantine = result.quarantine.clone();
                Ok(())
            })
            .unwrap();
        drop(store);

        let prepared = prepare_local_bidirectional_rollback(
            "Crashrestore",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        let phrase = prepared.preview().confirmation_phrase.clone();
        let rollback = prepared.confirm(&phrase).unwrap();
        let LocalBidirectionalRollback {
            staging: _staging,
            right_root,
            right_vfs,
            store,
            mut journal,
            ..
        } = rollback;
        let delta = projection_rollback_units(&journal, 0).unwrap().remove(0);
        let (_, expected_right) = expected_maps_after_prefix(&journal, 1).unwrap();
        journal.rollback_step = Some(BidirectionalRollbackStep {
                    exchange: None,
            ordinal: 0,
            unit_index: 0,
            side: EndpointSide::Right,
            path: delta.path.clone(),
            phase: BidirectionalRollbackPhase::QuarantineCurrent,
        });
        journal.refresh_digest().unwrap();
        store.save_run_journal(&journal).unwrap();
        let mut quarantine_leases = Vec::new();
        let run_root = ensure_rollback_quarantine(
            &store,
            &mut journal,
            EndpointSide::Right,
            right_vfs.as_ref(),
            right_root.parent().unwrap(),
            &right_root,
            &mut quarantine_leases,
        )
        .unwrap();
        ensure_current_quarantined(
            right_vfs.as_ref(),
            &right_root,
            &run_root,
            &delta.path,
            delta.after.as_ref().unwrap(),
            delta.before.as_ref(),
            &expected_right,
        )
        .unwrap();
        journal.rollback_step.as_mut().unwrap().phase = BidirectionalRollbackPhase::RestorePrevious;
        journal.refresh_digest().unwrap();
        store.save_run_journal(&journal).unwrap();
        assert!(!fixture.right.join("a").exists());
        drop(quarantine_leases);
        drop(store);

        let resumed = prepare_local_bidirectional_rollback(
            "Crashrestore",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        let phrase = resumed.preview().confirmation_phrase.clone();
        resumed
            .confirm(&phrase)
            .unwrap()
            .execute(&crate::Cancel::new())
            .unwrap();
        assert_eq!(std::fs::read(fixture.right.join("a")).unwrap(), b"rechts");
        assert_eq!(
            classify_bidirectional_run_recovery(&baseline_path).unwrap(),
            BidirectionalRunRecovery::RollbackCompletionCleanup
        );
        finish_bidirectional_rollback_completion(&baseline_path).unwrap();
        assert!(load_bidirectional_run_journal(&baseline_path)
            .unwrap()
            .is_none());
    }

    #[test]
    fn loesch_teilcommit_wird_ohne_ueberschreiben_wiederhergestellt() {
        let fixture = Fixture::new();
        for index in 0..20 {
            let name = format!("bestand-{index:02}");
            write(&fixture.left.join(&name), "bleibt");
            write(&fixture.right.join(&name), "bleibt");
        }
        write(&fixture.left.join("a"), "original");
        write(&fixture.right.join("a"), "original");
        let pair = PairId([49; 16]);
        let baseline_path = fixture._temp.path().join("state/pair.json");
        prepare_and_run(&fixture, pair, &baseline_path, false);
        std::fs::remove_file(fixture.left.join("a")).unwrap();
        let prepared = prepare_local_bidirectional(
            pair,
            "Löschrollback",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        let phrase = prepared.preview().confirmation_phrase.clone();
        let run = prepared.confirm(&phrase, true).unwrap();
        let LocalBidirectionalRun {
            staging: _staging,
            store,
            runs,
            run_ordinals,
            ..
        } = run;
        store
            .update_run_journal(|journal| {
                journal.state = BidirectionalRunState::Running;
                journal.projections[0].state = BidirectionalProjectionState::Running;
                Ok(())
            })
            .unwrap();
        let result = runs
            .into_iter()
            .next()
            .unwrap()
            .execute(&crate::Cancel::new(), &mut ignore_progress)
            .unwrap();
        assert_eq!(run_ordinals, vec![0]);
        store
            .update_run_journal(|journal| {
                journal.projections[0].state = BidirectionalProjectionState::Committed;
                journal.projections[0].quarantine = result.quarantine.clone();
                Ok(())
            })
            .unwrap();
        drop(store);
        assert!(!fixture.right.join("a").exists());

        let rollback = prepare_local_bidirectional_rollback(
            "Löschrollback",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        let phrase = rollback.preview().confirmation_phrase.clone();
        let stats = rollback
            .confirm(&phrase)
            .unwrap()
            .execute(&crate::Cancel::new())
            .unwrap();
        assert_eq!(stats.projections_rolled_back, 1);
        assert!(stats.rollback_quarantines.is_empty());
        assert!(!fixture.left.join("a").exists());
        assert_eq!(std::fs::read(fixture.right.join("a")).unwrap(), b"original");
    }

    #[test]
    fn journal_korruption_und_unbekannte_version_scheitern_fail_closed() {
        let fixture = Fixture::new();
        let baseline_path = fixture._temp.path().join("state/pair.json");
        let prepared = prepare_local_bidirectional(
            PairId([43; 16]),
            "Journalpaar",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        let path = prepared.store.run_journal_path();
        drop(prepared);
        let mut journal: BidirectionalRunJournal =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        journal.version = 99;
        std::fs::write(&path, serde_json::to_vec(&journal).unwrap()).unwrap();
        assert!(load_bidirectional_run_journal(&baseline_path).is_err());
        journal.version = RUN_JOURNAL_VERSION;
        journal.body_digest[0] ^= 0xff;
        std::fs::write(&path, serde_json::to_vec(&journal).unwrap()).unwrap();
        assert!(load_bidirectional_run_journal(&baseline_path).is_err());
    }
