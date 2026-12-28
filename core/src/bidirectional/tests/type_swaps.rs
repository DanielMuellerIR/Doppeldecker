    #[test]
    fn resume_normalisiert_manifestlosen_typwechsel_vor_erster_mutation() {
        let fixture = Fixture::new();
        write(&fixture.left.join("knoten"), "gewinner");
        std::fs::create_dir(fixture.right.join("knoten")).unwrap();
        write(&fixture.right.join("knoten/kind"), "verlierer");
        let baseline_path = fixture._temp.path().join("state/pair.json");
        let prepared = prepare_local_bidirectional_with_decisions(
            PairId([65; 16]),
            "Typresume-vor-manifest",
            &fixture.left,
            &fixture.right,
            &baseline_path,
            &[resolution("knoten", ConflictDecision::KeepLeft)],
        )
        .unwrap();
        let phrase = prepared.preview().confirmation_phrase.clone();
        let run = prepared.confirm(&phrase, true).unwrap();
        let LocalBidirectionalRun {
            staging: _staging,
            left_root,
            right_root,
            right_vfs,
            store,
            runs,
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
        store
            .update_run_journal(|journal| {
                journal.projections[0].state = BidirectionalProjectionState::Committed;
                journal.projections[0].quarantine = result.quarantine.clone();
                journal.projections[1].state = BidirectionalProjectionState::Running;
                Ok(())
            })
            .unwrap();
        let journal = store.load_run_journal().unwrap().unwrap();
        let BidirectionalProjectionKind::TypeSwap {
            path, staging_path, ..
        } = &journal.projections[1].projection
        else {
            panic!("zweite Projektion ist kein Typwechsel");
        };
        let base = right_root
            .parent()
            .unwrap()
            .join(".doppeldecker-quarantine");
        crate::real_mode::ensure_quarantine_root(
            right_vfs.as_ref(),
            right_root.parent().unwrap(),
            &base,
        )
        .unwrap();
        let run_root =
            crate::real_mode::reserve_quarantine_run_name(right_vfs.as_ref(), &base).unwrap();
        store
            .update_run_journal(|journal| {
                journal.projections[1].quarantine = Some(run_root.to_string_lossy().into_owned());
                journal.type_swap_step = Some(BidirectionalTypeSwapStep {
                    exchange: None,
                    ordinal: 1,
                    side: EndpointSide::Right,
                    path: path.clone(),
                    staging_path: staging_path.clone(),
                    quarantine_root: run_root.clone(),
                    phase: BidirectionalTypeSwapPhase::Exchange,
                });
                Ok(())
            })
            .unwrap();
        assert!(!base
            .join(format!(
                "{}.json",
                run_root.file_name().unwrap().to_string_lossy()
            ))
            .exists());
        drop(store);

        prepare_resume_local_bidirectional(
            "Typresume-vor-manifest",
            &left_root,
            &right_root,
            &baseline_path,
        )
        .unwrap();
        let sidecar = base.join(format!(
            "{}.json",
            run_root.file_name().unwrap().to_string_lossy()
        ));
        assert!(sidecar.exists());
        assert!(base
            .join(format!(
                "{}.purge-intent",
                run_root.file_name().unwrap().to_string_lossy()
            ))
            .exists());
        assert!(!run_root.exists());
        let run_id = run_root.file_name().unwrap().to_string_lossy();
        let runs =
            crate::quarantine::list_quarantine_runs(right_vfs.as_ref(), &base, &None).unwrap();
        assert_eq!(
            runs.iter().find(|run| run.id == run_id).unwrap().status,
            crate::quarantine::QuarantineRunStatus::Purged
        );
        assert!(fixture.right.join("knoten").is_dir());
    }

    #[test]
    fn resume_tauscht_abgebrochenen_typwechsel_nach_jedem_rename_zurueck() {
        for position in 1..=3 {
            resume_after_type_rename(position);
        }
    }

    fn resume_after_type_rename(position: usize) {
        let fixture = Fixture::new();
        write(&fixture.left.join("knoten"), "gewinner");
        std::fs::create_dir(fixture.right.join("knoten")).unwrap();
        write(&fixture.right.join("knoten/kind"), "verlierer");
        let baseline_path = fixture._temp.path().join("state/pair.json");
        let prepared = prepare_local_bidirectional_with_decisions(
            PairId([56; 16]),
            "Typresume",
            &fixture.left,
            &fixture.right,
            &baseline_path,
            &[resolution("knoten", ConflictDecision::KeepLeft)],
        )
        .unwrap();
        let phrase = prepared.preview().confirmation_phrase.clone();
        let run = prepared.confirm(&phrase, true).unwrap();
        let LocalBidirectionalRun {
            staging: _staging,
            left_root,
            right_root,
            left_vfs: _,
            right_vfs,
            store,
            runs,
            run_ordinals,
            deferred_run_ordinals,
            ..
        } = run;
        assert_eq!(run_ordinals, vec![0]);
        assert_eq!(deferred_run_ordinals, vec![1]);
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
                journal.projections[1].state = BidirectionalProjectionState::Running;
                Ok(())
            })
            .unwrap();
        let journal = store.load_run_journal().unwrap().unwrap();
        let BidirectionalProjectionKind::TypeSwap {
            path, staging_path, ..
        } = &journal.projections[1].projection
        else {
            panic!("zweite Projektion ist kein Typwechsel");
        };
        let relative = path.to_path_buf().unwrap();
        let staging_relative = staging_path.to_path_buf().unwrap();
        let base = right_root
            .parent()
            .unwrap()
            .join(".doppeldecker-quarantine");
        crate::real_mode::ensure_quarantine_root(
            right_vfs.as_ref(),
            right_root.parent().unwrap(),
            &base,
        )
        .unwrap();
        let run_root =
            crate::real_mode::reserve_quarantine_run_name(right_vfs.as_ref(), &base).unwrap();
        let a = right_root.join(&relative);
        let b = right_root.join(&staging_relative);
        let exchange = windows_exchange::Exchange::prepare(right_vfs.as_ref(), &a, &b).unwrap();
        store
            .update_run_journal(|journal| {
                journal.projections[1].quarantine = Some(run_root.to_string_lossy().into_owned());
                journal.type_swap_step = Some(BidirectionalTypeSwapStep {
                    exchange: Some(exchange.clone()),
                    ordinal: 1,
                    side: EndpointSide::Right,
                    path: path.clone(),
                    staging_path: staging_path.clone(),
                    quarantine_root: run_root.clone(),
                    phase: BidirectionalTypeSwapPhase::Exchange,
                });
                Ok(())
            })
            .unwrap();
        ensure_type_swap_quarantine_started(right_vfs.as_ref(), &run_root, &right_root).unwrap();
        exchange
            .run(right_vfs.as_ref(), &a, &b, 0, position, || Ok(()))
            .unwrap();
        drop(store);

        let resumed = prepare_resume_local_bidirectional(
            "Typresume",
            &left_root,
            &right_root,
            &baseline_path,
        )
        .unwrap();
        assert!(resumed.prepared_run_ordinals.is_empty());
        assert_eq!(resumed.deferred_run_ordinals, vec![1]);
        // Die Recovery-Vorbereitung hat den Zwischenzustand ohne fehlenden
        // Originalnamen wieder vor den Swap zurückgesetzt.
        assert!(fixture.right.join("knoten").is_dir());
        let phrase = resumed.preview().confirmation_phrase.clone();
        resumed
            .confirm(&phrase, true)
            .unwrap()
            .execute(&crate::Cancel::new(), &mut ignore_progress)
            .unwrap();
        assert_eq!(
            std::fs::read(fixture.right.join("knoten")).unwrap(),
            b"gewinner"
        );
    }

    #[test]
    fn typwechsel_zwischenzustand_tauscht_nicht_bei_neuer_sicherung_im_staging() {
        let fixture = Fixture::new();
        write(&fixture.left.join("knoten"), "gewinner");
        std::fs::create_dir(fixture.right.join("knoten")).unwrap();
        write(&fixture.right.join("knoten/kind"), "verlierer");
        let baseline_path = fixture._temp.path().join("state/pair.json");
        let prepared = prepare_local_bidirectional_with_decisions(
            PairId([57; 16]),
            "TypresumeSicherung",
            &fixture.left,
            &fixture.right,
            &baseline_path,
            &[resolution("knoten", ConflictDecision::KeepLeft)],
        )
        .unwrap();
        let phrase = prepared.preview().confirmation_phrase.clone();
        let run = prepared.confirm(&phrase, true).unwrap();
        let LocalBidirectionalRun {
            staging: _staging,
            left_root,
            right_root,
            left_vfs: _,
            right_vfs,
            store,
            runs,
            run_ordinals,
            deferred_run_ordinals,
            ..
        } = run;
        assert_eq!(run_ordinals, vec![0]);
        assert_eq!(deferred_run_ordinals, vec![1]);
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
                journal.projections[1].state = BidirectionalProjectionState::Running;
                Ok(())
            })
            .unwrap();
        let journal = store.load_run_journal().unwrap().unwrap();
        let BidirectionalProjectionKind::TypeSwap {
            path, staging_path, ..
        } = &journal.projections[1].projection
        else {
            panic!("zweite Projektion ist kein Typwechsel");
        };
        let relative = path.to_path_buf().unwrap();
        let staging_relative = staging_path.to_path_buf().unwrap();
        let base = right_root
            .parent()
            .unwrap()
            .join(".doppeldecker-quarantine");
        crate::real_mode::ensure_quarantine_root(
            right_vfs.as_ref(),
            right_root.parent().unwrap(),
            &base,
        )
        .unwrap();
        let run_root =
            crate::real_mode::reserve_quarantine_run_name(right_vfs.as_ref(), &base).unwrap();
        store
            .update_run_journal(|journal| {
                journal.projections[1].quarantine = Some(run_root.to_string_lossy().into_owned());
                journal.type_swap_step = Some(BidirectionalTypeSwapStep {
                    exchange: None,
                    ordinal: 1,
                    side: EndpointSide::Right,
                    path: path.clone(),
                    staging_path: staging_path.clone(),
                    quarantine_root: run_root.clone(),
                    phase: BidirectionalTypeSwapPhase::Exchange,
                });
                Ok(())
            })
            .unwrap();
        ensure_type_swap_quarantine_started(right_vfs.as_ref(), &run_root, &right_root).unwrap();
        right_vfs
            .rename_exchange(
                &right_root.join(&relative),
                &right_root.join(&staging_relative),
            )
            .unwrap();
        right_vfs
            .sync_dir(right_root.join(&relative).parent().unwrap())
            .unwrap();
        drop(store);

        // Nach dem Abbruch entsteht unter dem ausgelagerten Ordnernamen eine neue Sicherung.
        let staging_quarantine = fixture
            .right
            .join(&staging_relative)
            .join(".doppeldecker-quarantine");
        std::fs::create_dir(&staging_quarantine).unwrap();
        write(&staging_quarantine.join("spaet"), "nicht verschieben");

        let error = prepare_resume_local_bidirectional(
            "TypresumeSicherung",
            &left_root,
            &right_root,
            &baseline_path,
        )
        .err()
        .expect("neue Sicherung im Staging-Ordner muss vor dem Rücktausch stoppen");
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        // Weder Originaldatei noch ausgelagerter Ordner samt Sicherung wurden bewegt.
        assert_eq!(
            std::fs::read(fixture.right.join("knoten")).unwrap(),
            b"gewinner"
        );
        assert!(staging_quarantine.join("spaet").is_file());
    }

    #[test]
    fn typwechsel_rollback_setzt_nach_staging_und_jedem_rename_fort() {
        for position in 0..=3 {
            rollback_after_type_rename(position);
        }
    }

    fn rollback_after_type_rename(position: usize) {
        let fixture = Fixture::new();
        write(&fixture.left.join("knoten"), "gewinner");
        std::fs::create_dir(fixture.right.join("knoten")).unwrap();
        write(&fixture.right.join("knoten/kind"), "verlierer");
        let baseline_path = fixture._temp.path().join("state/pair.json");
        let prepared = prepare_local_bidirectional_with_decisions(
            PairId([60; 16]),
            "Typrollback",
            &fixture.left,
            &fixture.right,
            &baseline_path,
            &[resolution("knoten", ConflictDecision::KeepLeft)],
        )
        .unwrap();
        let phrase = prepared.preview().confirmation_phrase.clone();
        let run = prepared.confirm(&phrase, true).unwrap();
        let LocalBidirectionalRun {
            staging: _staging,
            left_root,
            right_root,
            left_vfs,
            right_vfs,
            store,
            expires_at,
            runs,
            run_ordinals,
            deferred_run_ordinals,
            ..
        } = run;
        assert_eq!(run_ordinals, vec![0]);
        assert_eq!(deferred_run_ordinals, vec![1]);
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
                journal.projections[1].state = BidirectionalProjectionState::Running;
                Ok(())
            })
            .unwrap();
        execute_local_type_swap_projection(
            &store,
            1,
            expires_at,
            LocalEndpointPair {
                staging_guard: &_staging,
                left_vfs: left_vfs.as_ref(),
                left_root: &left_root,
                right_vfs: right_vfs.as_ref(),
                right_root: &right_root,
            },
        )
        .unwrap();
        drop(store);

        let prepared = prepare_local_bidirectional_rollback(
            "Typrollback",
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
        let delta = projection_rollback_units(&journal, 1).unwrap().remove(0);
        journal.rollback_step = Some(rollback_step_for_unit(1, 0, &delta).unwrap());
        journal.refresh_digest().unwrap();
        store.save_run_journal(&journal).unwrap();
        let projection = journal.projections[1].clone();
        if !matches!(
            &projection.projection,
            BidirectionalProjectionKind::TypeSwap { .. }
        ) {
            panic!("zweite Projektion ist kein Typwechsel");
        }
        let (before_maps, _) =
            type_swap_before_after_maps(&journal, 1, EndpointSide::Right).unwrap();
        let run_root = PathBuf::from(projection.quarantine.as_ref().unwrap());
        let lease =
            crate::quarantine::lease_quarantine_run(right_vfs.as_ref(), &run_root, &right_root)
                .unwrap();
        let held = vec![HeldRollbackQuarantine {
            side: EndpointSide::Right,
            run_root,
            lease,
        }];
        restore_type_previous_to_staging(
            right_vfs.as_ref(),
            &right_root,
            EndpointSide::Right,
            &projection,
            delta.before.as_ref().unwrap(),
            &before_maps,
            &held,
        )
        .unwrap();
        // Position null simuliert den Abbruch unmittelbar nach dem Restore,
        // die übrigen Positionen jeweils vor dem nächsten Phasencommit.
        if position != 0 {
            let BidirectionalProjectionKind::TypeSwap { path, staging_path, .. } =
                &projection.projection else { unreachable!() };
            let a = right_root.join(path.to_path_buf().unwrap());
            let b = right_root.join(staging_path.to_path_buf().unwrap());
            let exchange = windows_exchange::Exchange::prepare(right_vfs.as_ref(), &a, &b).unwrap();
            let step = journal.rollback_step.as_mut().unwrap();
            step.phase = BidirectionalRollbackPhase::ExchangeTypeNames;
            step.exchange = Some(exchange.clone());
            journal.refresh_digest().unwrap();
            store.save_run_journal(&journal).unwrap();
            exchange
                .run(right_vfs.as_ref(), &a, &b, 0, position, || Ok(()))
                .unwrap();
        }
        drop(held);
        drop(store);

        let resumed = prepare_local_bidirectional_rollback(
            "Typrollback",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        // Auch eine zweite Unterbrechung nach Normalisierung ist zulässig.
        drop(resumed);
        let resumed = prepare_local_bidirectional_rollback(
            "Typrollback",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        let phrase = resumed.preview().confirmation_phrase.clone();
        let stats = resumed
            .confirm(&phrase)
            .unwrap()
            .execute(&crate::Cancel::new())
            .unwrap();
        // Nach dem dritten Rename steht das Original bereits wieder am Ziel.
        // Dann bleibt nur die additive Stagingprojektion zurückzunehmen.
        assert_eq!(stats.projections_rolled_back, if position == 3 { 1 } else { 2 });
        assert_eq!(
            std::fs::read(fixture.left.join("knoten")).unwrap(),
            b"gewinner"
        );
        assert_eq!(
            std::fs::read(fixture.right.join("knoten/kind")).unwrap(),
            b"verlierer"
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
    fn beide_behalten_materialisiert_zwei_vollstaendige_verzeichnisbaeume() {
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
        let pair = PairId([53; 16]);
        let baseline_path = fixture._temp.path().join("state/pair.json");
        let conflict = BinaryRelativePath(vec![b"projekt-rechts".to_vec()]);
        let stats = prepare_and_run_with_decisions(
            &fixture,
            pair,
            &baseline_path,
            true,
            &[resolution(
                "projekt",
                ConflictDecision::KeepBoth {
                    primary: EndpointSide::Left,
                    conflict_path: conflict,
                },
            )],
        );
        assert_eq!(stats.baseline_generation, 1);
        for root in [&fixture.left, &fixture.right] {
            assert_eq!(
                std::fs::read(root.join("projekt/nur-links")).unwrap(),
                b"links"
            );
            assert!(!root.join("projekt/nur-rechts").exists());
            assert_eq!(
                std::fs::read(root.join("projekt-rechts/nur-rechts")).unwrap(),
                b"rechts"
            );
            assert!(!root.join("projekt-rechts/nur-links").exists());
            assert_eq!(
                std::fs::metadata(root.join("projekt-rechts"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o755
            );
        }
    }

    #[test]
    fn skip_friert_nur_seinen_baseline_pfad_ein() {
        let fixture = Fixture::new();
        write(&fixture.left.join("konflikt"), "alt");
        write(&fixture.right.join("konflikt"), "alt");
        let pair = PairId([33; 16]);
        let baseline_path = fixture._temp.path().join("state/pair.json");
        prepare_and_run(&fixture, pair, &baseline_path, false);
        let old_baseline = BaselineStore::open(&baseline_path)
            .unwrap()
            .load()
            .unwrap()
            .unwrap();

        write(&fixture.left.join("konflikt"), "links");
        write(&fixture.right.join("konflikt"), "rechts");
        write(&fixture.left.join("neu"), "additiv");
        let stats = prepare_and_run_with_decisions(
            &fixture,
            pair,
            &baseline_path,
            false,
            &[resolution("konflikt", ConflictDecision::Skip)],
        );
        assert_eq!(stats.baseline_generation, 2);
        assert_eq!(
            std::fs::read(fixture.right.join("neu")).unwrap(),
            b"additiv"
        );
        assert_eq!(
            std::fs::read(fixture.left.join("konflikt")).unwrap(),
            b"links"
        );
        assert_eq!(
            std::fs::read(fixture.right.join("konflikt")).unwrap(),
            b"rechts"
        );

        let current = BaselineStore::open(&baseline_path)
            .unwrap()
            .load()
            .unwrap()
            .unwrap();
        let old = old_baseline
            .entries
            .iter()
            .find(|record| record.path.display_lossy() == "konflikt")
            .unwrap();
        let preserved = current
            .entries
            .iter()
            .find(|record| record.path.display_lossy() == "konflikt")
            .unwrap();
        assert_eq!(preserved.entry, old.entry);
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
