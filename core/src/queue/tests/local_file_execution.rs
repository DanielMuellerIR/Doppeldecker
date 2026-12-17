    #[test]
    fn lokaler_executor_auditiert_actuals_auch_bei_spaetem_fehler() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source_dir = root.join("quelle");
        let target_dir = root.join("ziel");
        std::fs::create_dir(&source_dir).unwrap();
        std::fs::create_dir(&target_dir).unwrap();
        let first_source = source_dir.join("a.txt");
        let second_source = source_dir.join("b.txt");
        let first_target = target_dir.join("a.txt");
        let second_target = target_dir.join("b.txt");
        std::fs::write(&first_source, b"neu-a").unwrap();
        std::fs::write(&second_source, b"neu-b").unwrap();
        std::fs::write(&first_target, b"alt-a").unwrap();
        std::fs::write(&second_target, b"alt-b").unwrap();
        let conflicts = vec![
            first_target.to_string_lossy().into_owned(),
            second_target.to_string_lossy().into_owned(),
        ];
        let proofs = capture_file_conflict_proofs(&LocalVfs::new(), &conflicts).unwrap();
        let queue = OperationQueue::open(root.join("state/queue.json")).unwrap();
        queue
            .enqueue(QueueOperation::File {
                kind: FileQueueKind::Copy,
                items: vec![
                    first_source.to_string_lossy().into_owned(),
                    second_source.to_string_lossy().into_owned(),
                ],
                destination: target_dir.to_string_lossy().into_owned(),
                overwrite: true,
                expected_conflicts: conflicts,
                keep_both_targets: Vec::new(),
                expected_conflict_proofs: proofs,
                local_replace_best_effort_expected: Some(true),
                local_copy_new_best_effort_expected: None,
            })
            .unwrap();
        let mut removed = false;
        let failure = match execute_local_queue_entry_detailed(
            &queue,
            queue.claim_next().unwrap().unwrap(),
            &local_execution(),
            &Cancel::new(),
            &mut |_| {
                if !removed && std::fs::read(&first_target).is_ok_and(|bytes| bytes == b"neu-a") {
                    std::fs::remove_file(&second_source).unwrap();
                    removed = true;
                }
            },
        ) {
            Ok(_) => panic!("der entfernte zweite Quellname muss den Lauf stoppen"),
            Err(failure) => failure,
        };

        assert_eq!(failure.actuals.target_replace_best_effort, Some(true));
        assert_eq!(std::fs::read(&first_target).unwrap(), b"neu-a");
        assert_eq!(std::fs::read(&second_target).unwrap(), b"alt-b");
        let snapshot = queue.snapshot();
        assert_eq!(snapshot.entries[0].state, QueueState::Failed);
        assert_eq!(
            snapshot.entries[0].progress.files_done, 1,
            "der letzte gedrosselte Fortschritt muss vor dem Fehler persistiert werden"
        );
        assert_eq!(snapshot.entries[0].progress.bytes_done, 5);
        let records = std::fs::read_to_string(root.join("state/queue-audit.jsonl")).unwrap();
        let failed: serde_json::Value = records
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .find(|record: &serde_json::Value| record["status"] == "failed")
            .expect("lokaler Fehleraudit fehlt");
        assert_eq!(failed["target_replace_best_effort_actual"], true);
    }

    #[test]
    fn vollzogene_dateiwirkung_retryt_nur_den_terminalen_abschluss() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle.txt");
        let target = root.join("ziel");
        std::fs::write(&source, b"vollstaendig").unwrap();
        std::fs::create_dir(&target).unwrap();
        let queue = OperationQueue::open(root.join("state/queue.json")).unwrap();
        queue
            .enqueue(QueueOperation::File {
                kind: FileQueueKind::Copy,
                items: vec![source.to_str().unwrap().to_owned()],
                destination: target.to_str().unwrap().to_owned(),
                overwrite: false,
                expected_conflicts: Vec::new(),
                keep_both_targets: Vec::new(),
                expected_conflict_proofs: Vec::new(),
                local_replace_best_effort_expected: Some(false),
                local_copy_new_best_effort_expected: None,
            })
            .unwrap();
        queue.fail_next_file_completion_commit_for_test();

        let result = execute_local_queue_entry_detailed(
            &queue,
            queue.claim_next().unwrap().unwrap(),
            &local_execution(),
            &Cancel::new(),
            &mut |_| {},
        )
        .expect("der ausschließlich terminale Retry muss den Erfolg zurückgeben");

        assert!(matches!(result, QueueExecutionResult::File(stats) if stats.files == 1));
        assert_eq!(
            std::fs::read(target.join("quelle.txt")).unwrap(),
            b"vollstaendig"
        );
        let snapshot = queue.snapshot();
        assert_eq!(snapshot.entries[0].state, QueueState::Completed);
        assert_eq!(snapshot.entries[0].progress.phase, "done");
        assert!(queue.retry(&snapshot.entries[0].operation_id).is_err());
        let audit = std::fs::read_to_string(root.join("state/queue-audit.jsonl")).unwrap();
        let statuses = audit
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()["status"].clone())
            .collect::<Vec<_>>();
        assert_eq!(
            statuses,
            vec![
                serde_json::Value::String("started".into()),
                serde_json::Value::String("completed".into())
            ]
        );
    }

    #[test]
    fn abschlussauditfehler_macht_vollzogene_dateioperation_nicht_retryfaehig() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle.txt");
        let target = root.join("ziel");
        std::fs::write(&source, b"vollstaendig").unwrap();
        std::fs::create_dir(&target).unwrap();
        let queue = OperationQueue::open(root.join("state/queue.json")).unwrap();
        queue
            .enqueue(QueueOperation::File {
                kind: FileQueueKind::Copy,
                items: vec![source.to_str().unwrap().to_owned()],
                destination: target.to_str().unwrap().to_owned(),
                overwrite: false,
                expected_conflicts: Vec::new(),
                keep_both_targets: Vec::new(),
                expected_conflict_proofs: Vec::new(),
                local_replace_best_effort_expected: Some(false),
                local_copy_new_best_effort_expected: None,
            })
            .unwrap();
        let audit = root.join("state/queue-audit.jsonl");
        let displaced_audit = root.join("state/queue-audit-vor-fehler.jsonl");
        let mut blocked = false;

        let failure = match execute_local_queue_entry_detailed(
            &queue,
            queue.claim_next().unwrap().unwrap(),
            &local_execution(),
            &Cancel::new(),
            &mut |progress| {
                if progress.phase == "done" && !blocked {
                    std::fs::rename(&audit, &displaced_audit).unwrap();
                    std::fs::create_dir(&audit).unwrap();
                    blocked = true;
                }
            },
        ) {
            Ok(_) => panic!("der absichtlich blockierte Abschlussaudit muss sichtbar scheitern"),
            Err(failure) => failure,
        };

        assert_eq!(failure.error.kind(), io::ErrorKind::IsADirectory);
        assert_eq!(
            std::fs::read(target.join("quelle.txt")).unwrap(),
            b"vollstaendig"
        );
        let snapshot = queue.snapshot();
        assert_eq!(snapshot.entries[0].state, QueueState::Completed);
        assert_eq!(snapshot.entries[0].progress.phase, "done");
        assert!(snapshot.entries[0].error.is_none());
    }

    #[test]
    fn persistenzfehler_hat_vorrang_vor_spaetem_dateifehler() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source_dir = root.join("quelle");
        let target_dir = root.join("ziel");
        std::fs::create_dir(&source_dir).unwrap();
        std::fs::create_dir(&target_dir).unwrap();
        let first_source = source_dir.join("a.txt");
        let second_source = source_dir.join("b.txt");
        let first_target = target_dir.join("a.txt");
        let second_target = target_dir.join("b.txt");
        std::fs::write(&first_source, b"neu-a").unwrap();
        std::fs::write(&second_source, b"neu-b").unwrap();
        std::fs::write(&first_target, b"alt-a").unwrap();
        std::fs::write(&second_target, b"alt-b").unwrap();
        let conflicts = vec![
            first_target.to_str().unwrap().to_owned(),
            second_target.to_str().unwrap().to_owned(),
        ];
        let proofs = capture_file_conflict_proofs(&LocalVfs::new(), &conflicts).unwrap();
        let queue = OperationQueue::open(root.join("state/queue.json")).unwrap();
        queue
            .enqueue(QueueOperation::File {
                kind: FileQueueKind::Copy,
                items: vec![
                    first_source.to_str().unwrap().to_owned(),
                    second_source.to_str().unwrap().to_owned(),
                ],
                destination: target_dir.to_str().unwrap().to_owned(),
                overwrite: true,
                expected_conflicts: conflicts,
                keep_both_targets: Vec::new(),
                expected_conflict_proofs: proofs,
                local_replace_best_effort_expected: Some(true),
                local_copy_new_best_effort_expected: None,
            })
            .unwrap();
        let mut armed = false;
        let failure = execute_local_queue_entry_detailed(
            &queue,
            queue.claim_next().unwrap().unwrap(),
            &local_execution(),
            &Cancel::new(),
            &mut |_| {
                if !armed && std::fs::read(&first_target).is_ok_and(|bytes| bytes == b"neu-a") {
                    // Die vorherige Callback-Momentaufnahme ist bereits geschrieben.
                    // Ab jetzt simuliert das Testflag einen unklaren Journalzustand;
                    // zugleich erzeugen wir den späteren eigentlichen Dateifehler.
                    queue.journal_outcome_unclear.store(true, Ordering::Release);
                    std::fs::remove_file(&second_source).unwrap();
                    armed = true;
                }
            },
        )
        .err()
        .unwrap();

        assert_eq!(
            crate::error_code(&failure.error),
            crate::ErrorCode::OutcomeUnclear
        );
        assert!(failure.error.to_string().contains("Queue-Fortschritt"));
        assert_eq!(std::fs::read(&first_target).unwrap(), b"neu-a");
        assert_eq!(std::fs::read(&second_target).unwrap(), b"alt-b");
    }

    #[test]
    fn lokale_dateikopie_laeuft_bis_completed() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle.txt");
        let target = root.join("ziel");
        std::fs::write(&source, b"inhalt").unwrap();
        std::fs::create_dir(&target).unwrap();
        let queue = OperationQueue::open(root.join("state/queue.json")).unwrap();
        queue
            .enqueue(QueueOperation::File {
                kind: FileQueueKind::Copy,
                items: vec![source.to_string_lossy().into_owned()],
                destination: target.to_string_lossy().into_owned(),
                overwrite: false,
                expected_conflicts: Vec::new(),
                keep_both_targets: Vec::new(),
                expected_conflict_proofs: Vec::new(),
                local_replace_best_effort_expected: Some(false),
                local_copy_new_best_effort_expected: None,
            })
            .unwrap();
        let claimed = queue.claim_next().unwrap().unwrap();
        execute_local_queue_entry(
            &queue,
            claimed,
            &local_execution(),
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(queue.snapshot().entries[0].state, QueueState::Completed);
        assert_eq!(std::fs::read(target.join("quelle.txt")).unwrap(), b"inhalt");
    }

    #[test]
    fn spaete_ersetzungskollision_stoppt_vor_mutation() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle.txt");
        let target = root.join("ziel");
        std::fs::write(&source, b"neu").unwrap();
        std::fs::create_dir(&target).unwrap();
        let queue = OperationQueue::open(root.join("state/queue.json")).unwrap();
        queue
            .enqueue(QueueOperation::File {
                kind: FileQueueKind::Copy,
                items: vec![source.to_string_lossy().into_owned()],
                destination: target.to_string_lossy().into_owned(),
                overwrite: true,
                expected_conflicts: Vec::new(),
                keep_both_targets: Vec::new(),
                expected_conflict_proofs: Vec::new(),
                local_replace_best_effort_expected: Some(false),
                local_copy_new_best_effort_expected: None,
            })
            .unwrap();
        let claimed = queue.claim_next().unwrap().unwrap();
        std::fs::write(target.join("quelle.txt"), b"fremd").unwrap();
        execute_local_queue_entry(
            &queue,
            claimed,
            &local_execution(),
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(
            queue.snapshot().entries[0].state,
            QueueState::AwaitingConfirmation
        );
        assert_eq!(std::fs::read(target.join("quelle.txt")).unwrap(), b"fremd");
    }

    #[test]
    fn lokaler_abbruch_laesst_quelle_und_ziel_unveraendert() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle.txt");
        let target = root.join("ziel");
        std::fs::write(&source, b"inhalt").unwrap();
        std::fs::create_dir(&target).unwrap();
        let queue = OperationQueue::open(root.join("state/queue.json")).unwrap();
        queue
            .enqueue(QueueOperation::File {
                kind: FileQueueKind::Copy,
                items: vec![source.to_string_lossy().into_owned()],
                destination: target.to_string_lossy().into_owned(),
                overwrite: false,
                expected_conflicts: Vec::new(),
                keep_both_targets: Vec::new(),
                expected_conflict_proofs: Vec::new(),
                local_replace_best_effort_expected: Some(false),
                local_copy_new_best_effort_expected: None,
            })
            .unwrap();
        let claimed = queue.claim_next().unwrap().unwrap();
        let cancel = Cancel::new();
        cancel.cancel();
        execute_local_queue_entry(&queue, claimed, &local_execution(), &cancel, &mut |_| {})
            .unwrap();
        assert_eq!(queue.snapshot().entries[0].state, QueueState::Cancelled);
        assert!(!target.join("quelle.txt").exists());
        assert_eq!(std::fs::read(source).unwrap(), b"inhalt");
    }

    #[test]
    fn lokaler_sync_drift_stoppt_vor_ausfuehrung() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle");
        let target = root.join("ziel");
        std::fs::create_dir(&source).unwrap();
        std::fs::create_dir(&target).unwrap();
        let options = SyncOptions::default();
        let vfs = LocalVfs::new();
        let expected = crate::plan(&vfs, &source, &vfs, &target, &options).unwrap();
        let queue = OperationQueue::open(root.join("state/queue.json")).unwrap();
        queue
            .enqueue(QueueOperation::Sync {
                source: source.to_string_lossy().into_owned(),
                target: target.to_string_lossy().into_owned(),
                sandbox: None,
                options,
                expected_plan: Box::new(expected),
            })
            .unwrap();
        let claimed = queue.claim_next().unwrap().unwrap();
        std::fs::write(source.join("spaet.txt"), b"drift").unwrap();
        execute_local_queue_entry(
            &queue,
            claimed,
            &local_execution(),
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(
            queue.snapshot().entries[0].state,
            QueueState::AwaitingConfirmation
        );
        assert!(std::fs::read_dir(target).unwrap().next().is_none());
    }

    #[test]
    fn lokaler_sync_persistiert_letzten_fortschritt_vor_fehler() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle");
        let target = root.join("ziel");
        std::fs::create_dir(&source).unwrap();
        std::fs::create_dir(&target).unwrap();
        std::fs::write(
            root.join(crate::TEST_SANDBOX_MARKER),
            crate::TEST_SANDBOX_MARKER_CONTENT,
        )
        .unwrap();
        std::fs::write(source.join("a.txt"), b"aaaa").unwrap();
        std::fs::write(source.join("b.txt"), b"bbbb").unwrap();
        let options = SyncOptions::default();
        let vfs = LocalVfs::new();
        let expected = crate::plan(&vfs, &source, &vfs, &target, &options).unwrap();
        let queue = OperationQueue::open(root.join("state/queue.json")).unwrap();
        queue
            .enqueue(QueueOperation::Sync {
                source: source.to_str().unwrap().to_owned(),
                target: target.to_str().unwrap().to_owned(),
                sandbox: Some(root.to_str().unwrap().to_owned()),
                options,
                expected_plan: Box::new(expected),
            })
            .unwrap();
        let mut removed = false;

        let execution = LocalQueueExecution {
            sandbox: Some(root.clone()),
            ..local_execution()
        };
        let error = execute_local_queue_entry(
            &queue,
            queue.claim_next().unwrap().unwrap(),
            &execution,
            &Cancel::new(),
            &mut |progress| {
                if !removed && progress.files_done == 1 {
                    // Nach der ersten fertigen Datei entfernen wir beide kleinen
                    // Testquellen. Die bereits kopierte Datei ist abgeschlossen;
                    // unabhängig von der Sortierreihenfolge fehlt damit die zweite
                    // Quelle sicher erst beim folgenden Öffnen.
                    for name in ["a.txt", "b.txt"] {
                        if source.join(name).exists() {
                            std::fs::remove_file(source.join(name)).unwrap();
                        }
                    }
                    removed = true;
                }
            },
        )
        .err()
        .unwrap();

        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        let entry = &queue.snapshot().entries[0];
        assert_eq!(entry.state, QueueState::Failed);
        assert_eq!(entry.progress.files_done, 1);
        assert_eq!(entry.progress.bytes_done, 4);
    }

    #[test]
    fn lokaler_sync_committet_terminalen_fortschritt_nur_mit_dem_abschluss() {
        for (cancelled, expected_state, expected_phase, expected_files) in [
            (false, QueueState::Completed, "done", 1),
            (true, QueueState::Cancelled, "cancelled", 0),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(temp.path()).unwrap();
            let source = root.join("quelle");
            let target = root.join("ziel");
            std::fs::create_dir(&source).unwrap();
            std::fs::create_dir(&target).unwrap();
            std::fs::write(source.join("datei.txt"), b"vollstaendig").unwrap();
            let options = SyncOptions::default();
            let expected_plan = crate::plan(
                &LocalVfs::new(),
                &source,
                &LocalVfs::new(),
                &target,
                &options,
            )
            .unwrap();
            let queue = OperationQueue::open(root.join("state/queue.json")).unwrap();
            queue
                .enqueue(QueueOperation::Sync {
                    source: source.to_str().unwrap().to_owned(),
                    target: target.to_str().unwrap().to_owned(),
                    sandbox: None,
                    options,
                    expected_plan: Box::new(expected_plan),
                })
                .unwrap();
            let cancel = Cancel::new();
            if cancelled {
                cancel.cancel();
            }
            queue.fail_terminal_progress_update_for_test();

            execute_local_queue_entry(
                &queue,
                queue.claim_next().unwrap().unwrap(),
                &local_execution(),
                &cancel,
                &mut |_| {},
            )
            .unwrap();

            let entry = &queue.snapshot().entries[0];
            assert_eq!(entry.state, expected_state);
            assert_eq!(entry.progress.phase, expected_phase);
            assert_eq!(entry.progress.files_done, expected_files);
            assert_eq!(queue.terminal_progress_update_attempts_for_test(), 0);
        }
    }
