    #[test]
    fn verzeichnisstream_bilanz_bleibt_atomar_mit_terminalzustand_und_nach_reload() {
        for cancelled in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let path = temp.path().join("queue.json");
            let queue = OperationQueue::open(&path).unwrap();
            let entry = queue.enqueue_claimed(file_operation("stream")).unwrap();
            queue.mark_running(&entry.operation_id).unwrap();
            let report = directory_stream_test_report();
            queue
                .finish_with_directory_stream_report(
                    &entry.operation_id,
                    if cancelled {
                        QueueState::Cancelled
                    } else {
                        QueueState::Completed
                    },
                    Progress::default(),
                    None,
                    &[],
                    &report,
                    &Default::default(),
                )
                .unwrap();
            drop(queue);
            let queue = OperationQueue::open(&path).unwrap();
            assert_eq!(queue.snapshot().entries[0].directory_stream_report, report);
            assert_eq!(
                queue.snapshot().entries[0].state,
                if cancelled {
                    QueueState::Cancelled
                } else {
                    QueueState::Completed
                }
            );
        }
    }

    #[test]
    fn verzeichnisstream_fehlerbilanz_sperrt_retry_und_ueberlebt_journalfehler() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let queue = OperationQueue::open(&path).unwrap();
        let entry = queue.enqueue_claimed(file_operation("stream")).unwrap();
        let report = directory_stream_test_report();
        let error =
            crate::error::with_directory_stream_report(io::Error::other("Folgefehler"), &report);
        let failure =
            possible_mutation_progress_error(io::Error::other("Fortschritt"), &Err::<(), _>(error));
        let combined =
            failed_queue_error_commit(&failure, &io::Error::other("Abschluss"), "Commit");
        assert_eq!(crate::error::directory_stream_report(&combined), report);
        queue
            .fail_coded(&entry.operation_id, Progress::default(), &combined)
            .unwrap();
        drop(queue);
        let queue = OperationQueue::open(&path).unwrap();
        assert_eq!(queue.snapshot().entries[0].directory_stream_report, report);
        let retry = queue.retry(&entry.operation_id).unwrap_err();
        assert_eq!(crate::error::directory_stream_report(&retry), report);
    }

    #[test]
    fn verzeichnisstream_fortschritt_persistiert_sofort_und_stoppt_bei_fehler() {
        for fail in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let queue = OperationQueue::open(temp.path().join("queue.json")).unwrap();
            let entry = queue.enqueue_claimed(file_operation("stream")).unwrap();
            queue.mark_running(&entry.operation_id).unwrap();
            let cancel = Cancel::new();
            let report = directory_stream_test_report();
            let mut on_progress = |_: &Progress| {};
            let mut tracker =
                QueueProgress::new(&queue, &entry.operation_id, &cancel, &mut on_progress);
            tracker.last_persist = Instant::now();
            if fail {
                queue.fail_nonterminal_progress_update_after_for_test(0);
            }
            tracker.report(&Progress {
                phase: "metadata".into(),
                directory_stream_report: report.clone(),
                directory_dacl_report: Default::default(),
                file_dacl_report: Default::default(),
                created_directory_dacl_report: Default::default(),
                ..Default::default()
            });
            let (latest, failure) = tracker.finish();
            assert_eq!(latest.directory_stream_report, report);
            assert_eq!(cancel.is_cancelled(), fail);
            if fail {
                assert_eq!(
                    crate::error::directory_stream_report(&failure.unwrap()),
                    report
                );
            } else {
                assert!(failure.is_none());
                assert_eq!(queue.snapshot().entries[0].directory_stream_report, report);
                let disk: QueueSnapshot =
                    serde_json::from_slice(&std::fs::read(&queue.path).unwrap()).unwrap();
                assert_eq!(disk.entries[0].directory_stream_report, report);
            }
        }
    }

    #[test]
    fn verzeichnisstream_terminalfehler_verliert_dauerhaften_fortschrittsbeleg_nicht() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let queue = OperationQueue::open(&path).unwrap();
        let entry = queue.enqueue_claimed(file_operation("stream")).unwrap();
        queue.mark_running(&entry.operation_id).unwrap();
        let report = directory_stream_test_report();
        let progress = Progress {
            directory_stream_report: report.clone(),
            directory_dacl_report: Default::default(),
            file_dacl_report: Default::default(),
            created_directory_dacl_report: Default::default(),
            ..Default::default()
        };
        queue
            .update_progress(&entry.operation_id, &progress)
            .unwrap();
        // Ein zuvor unklar gewordener Journalwrite sperrt auch den Abschluss.
        queue.journal_outcome_unclear.store(true, Ordering::Release);
        let error = queue
            .finish_with_directory_stream_report(
                &entry.operation_id,
                QueueState::Completed,
                progress,
                None,
                &[],
                &report,
                &Default::default(),
            )
            .unwrap_err();
        assert_eq!(crate::error::directory_stream_report(&error), report);
        drop(queue);
        let queue = OperationQueue::open(&path).unwrap();
        assert_eq!(queue.snapshot().entries[0].state, QueueState::Interrupted);
        assert_eq!(queue.snapshot().entries[0].directory_stream_report, report);
        assert!(queue.retry(&entry.operation_id).is_err());
    }

    #[test]
    fn verzeichnisstream_legacy_eintrag_bleibt_json_identisch() {
        let temp = tempfile::tempdir().unwrap();
        let queue = OperationQueue::open(temp.path().join("queue.json")).unwrap();
        let entry = queue.enqueue(file_operation("legacy")).unwrap();
        let value = serde_json::to_value(entry).unwrap();
        assert!(value.get("directory_stream_report").is_none());
        let decoded: QueueEntry = serde_json::from_value(value.clone()).unwrap();
        assert!(decoded.directory_stream_report.is_empty());
        assert_eq!(serde_json::to_value(decoded).unwrap(), value);
    }

    #[test]
    fn unklarer_mutationsausgang_bleibt_nach_neustart_nicht_wiederholbar() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let queue = OperationQueue::open(&path).unwrap();
        let entry = queue.enqueue_claimed(file_operation("unklar")).unwrap();
        let failure = crate::coded_error(
            io::ErrorKind::Other,
            crate::ErrorCode::OutcomeUnclear,
            "Antwort ging nach der Mutation verloren",
        );
        queue
            .fail_coded(&entry.operation_id, Progress::default(), &failure)
            .unwrap();
        drop(queue);

        let queue = OperationQueue::open(&path).unwrap();
        let persisted = &queue.snapshot().entries[0];
        assert_eq!(persisted.error_code, Some(crate::ErrorCode::OutcomeUnclear));
        let retry = queue.retry(&entry.operation_id).unwrap_err();
        assert_eq!(crate::error_code(&retry), crate::ErrorCode::OutcomeUnclear);
        let missing_review = queue
            .acknowledge_unclear_outcome(&entry.operation_id, false)
            .unwrap_err();
        assert_eq!(
            crate::error_code(&missing_review),
            crate::ErrorCode::ConfirmationMismatch
        );
        queue
            .acknowledge_unclear_outcome(&entry.operation_id, true)
            .unwrap();
        let closed = &queue.snapshot().entries[0];
        assert_eq!(closed.state, QueueState::Cancelled);
        assert_eq!(closed.progress.phase, "recovery_acknowledged");
        assert_eq!(closed.error_code, Some(crate::ErrorCode::OutcomeUnclear));
    }

    #[test]
    fn v17_fehler_ohne_code_bleiben_nach_migration_nicht_wiederholbar() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let entries = [QueueState::Failed, QueueState::Interrupted]
            .into_iter()
            .enumerate()
            .map(|(index, state)| QueueEntry {
                effect_free: None,
                file_incomplete: false,
                generated_source: None,
                directory_stream_report: Default::default(),
                directory_dacl_report: Default::default(),
                file_dacl_report: Default::default(),
                created_directory_dacl_report: Default::default(),
                archive_extract_report: None,
                directory_dacl_recovery: false,
                file_dacl_recovery: false,
                created_directory_dacl_recovery: false,
                operation_id: format!("alt-fehler-{index}"),
                operation: file_operation(&format!("alt-{index}")),
                profile_bindings: Vec::new(),
                created_unix_ms: index as u128,
                state,
                attempts: 1,
                progress: Progress::default(),
                attention: None,
                error: Some("Alter Executorfehler ohne stabilen Code".into()),
                error_code: None,
                temp_recovery_paths: Vec::new(),
                retained_backup_paths: Vec::new(),
                recovery_available: false,
                bidirectional_completion_recovery: None,
            })
            .collect();
        let snapshot = QueueSnapshot {
            version: 17,
            entries,
            ..QueueSnapshot::default()
        };
        std::fs::write(&path, serde_json::to_vec(&snapshot).unwrap()).unwrap();

        let queue = OperationQueue::open(&path).unwrap();
        for entry in &queue.snapshot().entries {
            assert_eq!(entry.error_code, Some(crate::ErrorCode::OutcomeUnclear));
            let retry = queue.retry(&entry.operation_id).unwrap_err();
            assert_eq!(crate::error_code(&retry), crate::ErrorCode::OutcomeUnclear);
        }
    }
