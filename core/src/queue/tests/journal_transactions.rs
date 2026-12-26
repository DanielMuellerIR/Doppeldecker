    #[test]
    fn queue_transaktionen_klaeren_spaete_commits_und_sperren_unklare_readbacks() {
        #[derive(Clone, Copy, Debug)]
        enum Mutation {
            MarkRunning,
            Progress,
            Complete,
            Cancel,
            Fail,
            Pause,
        }

        let temp = tempfile::tempdir().unwrap();
        for (index, mutation) in [
            Mutation::MarkRunning,
            Mutation::Progress,
            Mutation::Complete,
            Mutation::Cancel,
            Mutation::Fail,
            Mutation::Pause,
        ]
        .into_iter()
        .enumerate()
        {
            let path = temp.path().join(format!("late/queue-{index}.json"));
            let queue = OperationQueue::open(&path).unwrap();
            let queued = queue.enqueue(file_operation("late")).unwrap();
            queue.claim_next().unwrap().unwrap();
            if matches!(
                mutation,
                Mutation::Progress | Mutation::Complete | Mutation::Cancel | Mutation::Fail
            ) {
                queue.mark_running(&queued.operation_id).unwrap();
            }

            queue
                .transact_using(
                    |journal| {
                        if matches!(mutation, Mutation::Pause) {
                            journal.paused = true;
                            return Ok(());
                        }
                        let entry = find_mut(journal, &queued.operation_id)?;
                        match mutation {
                            Mutation::MarkRunning => entry.state = QueueState::Running,
                            Mutation::Progress => entry.progress.files_done = 7,
                            Mutation::Complete => entry.state = QueueState::Completed,
                            Mutation::Cancel => entry.state = QueueState::Cancelled,
                            Mutation::Fail => entry.state = QueueState::Failed,
                            Mutation::Pause => unreachable!(),
                        }
                        Ok(())
                    },
                    |path, snapshot| {
                        write_snapshot(path, snapshot)?;
                        Err(io::Error::other(
                            "Rename wirkte, Eltern-fsync meldet einen Fehler",
                        ))
                    },
                )
                .unwrap_or_else(|error| {
                    panic!("{mutation:?}: sichtbarer neuer Stand blieb Fehler: {error}")
                });

            assert_eq!(
                read_snapshot(&path).unwrap(),
                queue.snapshot(),
                "{mutation:?}"
            );
            if matches!(mutation, Mutation::Complete) {
                let error = queue
                    .fail(
                        &queued.operation_id,
                        Progress::default(),
                        "später Finalizer",
                    )
                    .unwrap_err();
                assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
                assert_eq!(
                    read_snapshot(&path).unwrap().entries[0].state,
                    QueueState::Completed
                );
            }
        }

        let retry_path = temp.path().join("retry/queue.json");
        let retry_queue = OperationQueue::open(&retry_path).unwrap();
        let original = retry_queue
            .transact_using(
                |journal| {
                    journal.paused = true;
                    Ok(())
                },
                |_, _| Err(io::Error::new(io::ErrorKind::WouldBlock, "vor Rename")),
            )
            .unwrap_err();
        assert_eq!(original.kind(), io::ErrorKind::WouldBlock);
        retry_queue.set_paused(true).unwrap();

        let foreign_path = temp.path().join("foreign/queue.json");
        let foreign_queue = OperationQueue::open(&foreign_path).unwrap();
        let foreign = foreign_queue
            .transact_using(
                |journal| {
                    journal.paused = true;
                    Ok(())
                },
                |path, snapshot| {
                    let mut foreign = snapshot.clone();
                    foreign.stop_on_error = !foreign.stop_on_error;
                    write_snapshot(path, &foreign)?;
                    Err(io::Error::other("fremder Stand nach Schreibfehler"))
                },
            )
            .unwrap_err();
        assert_eq!(
            crate::error_code(&foreign),
            crate::ErrorCode::OutcomeUnclear
        );
        assert_eq!(
            crate::error_code(&foreign_queue.set_paused(false).unwrap_err()),
            crate::ErrorCode::OutcomeUnclear
        );

        let unreadable_path = temp.path().join("unreadable/queue.json");
        let unreadable_queue = OperationQueue::open(&unreadable_path).unwrap();
        let unreadable = unreadable_queue
            .transact_using(
                |journal| {
                    journal.paused = true;
                    Ok(())
                },
                |path, _| {
                    std::fs::remove_file(path)?;
                    std::fs::create_dir(path)?;
                    Err(io::Error::other("Journalname wurde unlesbar"))
                },
            )
            .unwrap_err();
        assert_eq!(
            crate::error_code(&unreadable),
            crate::ErrorCode::OutcomeUnclear
        );
        assert_eq!(
            crate::error_code(&unreadable_queue.set_paused(false).unwrap_err()),
            crate::ErrorCode::OutcomeUnclear
        );
    }

    fn local_execution() -> LocalQueueExecution {
        LocalQueueExecution {
            sandbox: None,
            sync_quarantine: None,
            max_delete_entries: 100,
            max_delete_fraction: 0.25,
        }
    }

    #[test]
    fn move_rename_wird_nur_bei_freien_top_level_zielen_geprueft() {
        assert!(crate::remote_real_mode::file_move_rename_candidate(
            FileQueueKind::Move,
            true,
            true
        ));
        assert!(!crate::remote_real_mode::file_move_rename_candidate(
            FileQueueKind::Move,
            true,
            false
        ));
        assert!(!crate::remote_real_mode::file_move_rename_candidate(
            FileQueueKind::Copy,
            true,
            true
        ));
    }

    #[test]
    fn provider_audit_bindet_remote_arten_und_bestaetigte_klasse() {
        let replacement_capabilities = crate::ProviderFileCapabilities {
            provider: crate::ProviderKind::WebDav,
            copy_new: true,
            copy_new_best_effort: false,
            replace: false,
            replace_best_effort: true,
            remove_source: true,
            remove_source_best_effort: false,
            rename_noreplace: true,
            limitations: vec!["Altversion ist nicht wiederherstellbar".into()],
            blockers: Vec::new(),
        };
        // Nur eine tatsächlich erlaubte Ersetzung zieht die Gesamtwirkung auf Best
        // Effort. Dieselbe Zielverbindung bleibt für reine neue Namen abgesichert.
        assert_eq!(
            provider_file_audit_class(Some(&replacement_capabilities), false, false),
            ProviderAuditExecutionClass::Assured
        );
        assert_eq!(
            provider_file_audit_class(Some(&replacement_capabilities), true, false),
            ProviderAuditExecutionClass::BestEffort
        );
        assert_eq!(
            provider_delete_audit_class(RemoteDeleteMode::Quarantine),
            ProviderAuditExecutionClass::Assured
        );
        assert_eq!(
            provider_delete_audit_class(RemoteDeleteMode::Permanent),
            ProviderAuditExecutionClass::BestEffort
        );

        let temp = tempfile::tempdir().unwrap();
        let queue = OperationQueue::open(temp.path().join("queue.json")).unwrap();
        queue
            .append_file_audit(
                "audit-test",
                "provider_copy",
                "completed",
                &Progress::default(),
                &ProviderAuditContext {
                    source_provider: Some(crate::ProviderKind::Sftp),
                    target_provider: crate::ProviderKind::WebDav,
                    execution_class: ProviderAuditExecutionClass::BestEffort,
                    source_removal_best_effort_expected: true,
                    target_copy_new_best_effort_expected: false,
                    target_replace_best_effort_expected: true,
                    source_removal_best_effort_actual: Some(true),
                    target_copy_new_best_effort_actual: Some(false),
                    target_replace_best_effort_actual: Some(true),
                },
                None,
            )
            .unwrap();
        let record: serde_json::Value = serde_json::from_slice(
            std::fs::read(temp.path().join("queue-audit.jsonl"))
                .unwrap()
                .as_slice(),
        )
        .unwrap();
        assert_eq!(record["version"], 4);
        assert_eq!(record["source_provider"], "sftp");
        assert_eq!(record["target_provider"], "webdav");
        assert_eq!(record["execution_class"], "best_effort");
        assert_eq!(record["source_removal_best_effort_expected"], true);
        assert_eq!(record["source_removal_best_effort_actual"], true);
        assert_eq!(record["target_replace_best_effort_actual"], true);
        assert_eq!(record["temp_recovery_paths"], serde_json::json!([]));
    }

    #[test]
    fn native_copy_incomplete_completion_survives_reopen_and_legacy_defaults_false() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let queue = OperationQueue::open(&path).unwrap();
        let entry = queue
            .enqueue(file_operation("partial-native-copy"))
            .unwrap();
        queue.claim_next().unwrap().unwrap();
        queue.mark_running(&entry.operation_id).unwrap();
        queue
            .finish_file(
                &entry.operation_id,
                false,
                Progress::default(),
                &[],
                &[],
                true,
            )
            .unwrap();
        drop(queue);
        let reopened = OperationQueue::open(path).unwrap();
        let entry = reopened.snapshot().entries[0].clone();
        assert_eq!(entry.state, QueueState::Completed);
        assert!(entry.file_incomplete);
        assert!(reopened.claim_next().unwrap().is_none());
        let mut legacy = serde_json::to_value(&entry).unwrap();
        legacy.as_object_mut().unwrap().remove("file_incomplete");
        let legacy: QueueEntry = serde_json::from_value(legacy).unwrap();
        assert!(!legacy.file_incomplete);
    }

    #[test]
    fn temp_recoverypfade_sind_terminal_in_queue_und_audit_gebunden() {
        let temp = tempfile::tempdir().unwrap();
        let journal = temp.path().join("queue.json");
        let queue = OperationQueue::open(&journal).unwrap();
        let queued = queue.enqueue(file_operation("temp-recovery")).unwrap();
        queue.claim_next().unwrap().unwrap();
        queue.mark_running(&queued.operation_id).unwrap();
        let paths = vec!["/sandbox/.doppeldecker-fileop-tmp-pruefen".to_owned()];
        let progress = Progress {
            phase: "cancelled".into(),
            ..Progress::default()
        };
        queue
            .finish_file(
                &queued.operation_id,
                true,
                progress.clone(),
                &paths,
                &[],
                false,
            )
            .unwrap();
        queue
            .append_file_audit_with_temp_paths(
                &queued.operation_id,
                "local_copy",
                "cancelled",
                &progress,
                &ProviderAuditContext {
                    source_provider: Some(crate::ProviderKind::Local),
                    target_provider: crate::ProviderKind::Local,
                    execution_class: ProviderAuditExecutionClass::Assured,
                    source_removal_best_effort_expected: false,
                    target_copy_new_best_effort_expected: false,
                    target_replace_best_effort_expected: false,
                    source_removal_best_effort_actual: Some(false),
                    target_copy_new_best_effort_actual: Some(false),
                    target_replace_best_effort_actual: Some(false),
                },
                FileAuditRecovery {
                    provider: None,
                    temp_paths: &paths,
                    retained_backups: &[],
                },
            )
            .unwrap();

        assert_eq!(queue.snapshot().entries[0].temp_recovery_paths, paths);
        drop(queue);
        let reopened = OperationQueue::open(&journal).unwrap();
        assert_eq!(reopened.snapshot().entries[0].temp_recovery_paths, paths);
        let record: serde_json::Value = serde_json::from_slice(
            std::fs::read(temp.path().join("queue-audit.jsonl"))
                .unwrap()
                .as_slice(),
        )
        .unwrap();
        assert_eq!(record["temp_recovery_paths"], serde_json::json!(paths));
    }

    #[test]
    fn fehlgeschlagene_dateioperation_behaelt_temp_recoverypfade_beim_retry() {
        let temp = tempfile::tempdir().unwrap();
        let journal = temp.path().join("queue.json");
        let queue = OperationQueue::open(&journal).unwrap();
        let queued = queue.enqueue(file_operation("temp-fehler")).unwrap();
        queue.claim_next().unwrap().unwrap();
        queue.mark_running(&queued.operation_id).unwrap();
        let paths = vec!["/sandbox/.doppeldecker-fileop-tmp-fehler".to_owned()];
        queue.fail_next_file_failure_commit_for_test();
        queue
            .fail_file(
                &queued.operation_id,
                Progress::default(),
                "erster Abschlussfehler",
                &paths,
            )
            .expect_err("der erste terminale Commit muss sicher retrybar scheitern");
        assert_eq!(queue.snapshot().entries[0].state, QueueState::Running);
        queue
            .fail_file(
                &queued.operation_id,
                Progress {
                    phase: "copy".into(),
                    bytes_done: 17,
                    ..Progress::default()
                },
                "Kopierfehler",
                &paths,
            )
            .unwrap();

        let failed = queue.snapshot().entries[0].clone();
        assert_eq!(failed.state, QueueState::Failed);
        assert_eq!(failed.temp_recovery_paths, paths);
        drop(queue);
        let reopened = OperationQueue::open(&journal).unwrap();
        assert_eq!(reopened.snapshot().entries[0].temp_recovery_paths, paths);

        reopened.retry(&queued.operation_id).unwrap();
        let retried = reopened.snapshot().entries[0].clone();
        assert_eq!(retried.state, QueueState::Pending);
        assert!(retried.error.is_none());
        assert_eq!(retried.temp_recovery_paths, paths);
    }

    #[test]
    fn failed_audit_behaelt_fruehere_wirkung_bei_unklarer_folgephase() {
        let temp = tempfile::tempdir().unwrap();
        let queue = OperationQueue::open(temp.path().join("queue.json")).unwrap();
        let initial = ProviderAuditContext {
            source_provider: Some(crate::ProviderKind::Sftp),
            target_provider: crate::ProviderKind::Local,
            execution_class: ProviderAuditExecutionClass::BestEffort,
            source_removal_best_effort_expected: true,
            target_copy_new_best_effort_expected: true,
            target_replace_best_effort_expected: false,
            source_removal_best_effort_actual: None,
            target_copy_new_best_effort_actual: None,
            target_replace_best_effort_actual: None,
        };
        let actuals = FileOperationActuals {
            target_write_limitations: Vec::new(),
            source_removal_best_effort: None,
            target_copy_new_best_effort: Some(true),
            target_replace_best_effort: Some(false),
            temp_recovery_paths: Vec::new(),
            retained_backup_paths: Box::default(),
        };
        let failed = audit_context_with_actuals(initial, &actuals);
        let recovery = ProviderFileRecovery {
            quarantine_run: "/ziel/.doppeldecker-quarantine/lauf".into(),
            parked_entries: 2,
        };
        queue
            .append_file_audit(
                "partial-test",
                "provider_move",
                "failed",
                &Progress::default(),
                &failed,
                Some(&recovery),
            )
            .unwrap();

        let record: serde_json::Value = serde_json::from_slice(
            std::fs::read(temp.path().join("queue-audit.jsonl"))
                .unwrap()
                .as_slice(),
        )
        .unwrap();
        assert_eq!(record["target_copy_new_best_effort_actual"], true);
        assert!(record["source_removal_best_effort_actual"].is_null());
        assert_eq!(record["status"], "failed");
        assert_eq!(
            record["recovery"]["quarantine_run"],
            recovery.quarantine_run
        );
        assert_eq!(record["recovery"]["parked_entries"], 2);
    }

    #[test]
    fn oeffentlicher_dateiexecutor_behaelt_errorcode_und_actuals() {
        let error = public_file_execution_error(ProviderFileExecutionFailure {
            error: crate::error::with_recovery_paths(
                crate::error::coded_error(
                    io::ErrorKind::Other,
                    crate::ErrorCode::OutcomeUnclear,
                    "Antwort nach der Zielwirkung ging verloren",
                ),
                &["/ziel/fehlerrest".into()],
            ),
            journal_errors: vec![crate::error::with_recovery_paths(
                io::Error::other("Journalfehler"),
                &["/queue/journalrest".into()],
            )],
            actuals: Box::new(FileOperationActuals {
                target_write_limitations: Vec::new(),
                source_removal_best_effort: Some(false),
                target_copy_new_best_effort: Some(true),
                target_replace_best_effort: None,
                temp_recovery_paths: vec!["/ziel/staging".into()],
                retained_backup_paths: Box::new(vec!["/ziel/sicherung".into()]),
            }),
            progress: Box::new(Progress {
                phase: "copy".into(),
                files_done: 2,
                bytes_done: 8,
                ..Progress::default()
            }),
            pending_completion: None,
            recovery: Some(ProviderFileRecovery {
                quarantine_run: "/ziel/.doppeldecker-quarantine/lauf".into(),
                parked_entries: 2,
            }),
        });

        assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
        let message = error.to_string();
        assert!(message.contains("\"files_done\":2"));
        assert!(message.contains("bekannte Dateioperationswirkungen"));
        assert!(message.contains("\"target_copy_new_best_effort\":true"));
        assert!(message.contains("\"target_replace_best_effort\":null"));
        assert!(message.contains("/ziel/.doppeldecker-quarantine/lauf"));
        assert_eq!(
            crate::error::recovery_paths(&error),
            vec![
                "/ziel/fehlerrest",
                "/queue/journalrest",
                "/ziel/staging",
                "/ziel/sicherung",
                "/ziel/.doppeldecker-quarantine/lauf",
            ]
        );
    }

    #[test]
    fn unklarer_journalfehler_bleibt_an_der_oeffentlichen_dateigrenze_fuehrend() {
        let error = public_file_execution_error(ProviderFileExecutionFailure {
            error: crate::error::coded_error(
                io::ErrorKind::Interrupted,
                crate::ErrorCode::Interrupted,
                "Ausführung wurde kontrolliert abgebrochen",
            ),
            journal_errors: vec![crate::error::coded_error(
                io::ErrorKind::Other,
                crate::ErrorCode::OutcomeUnclear,
                "Fortschrittscommit hat möglicherweise gewirkt",
            )],
            actuals: Box::default(),
            progress: Box::new(Progress::default()),
            pending_completion: None,
            recovery: None,
        });

        assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
        assert!(error
            .to_string()
            .contains("Fortschrittscommit hat möglicherweise gewirkt"));
    }

    #[test]
    fn gescheiterter_terminaler_wiederholungscommit_ist_outcome_unclear() {
        let audit_context = ProviderAuditContext {
            source_provider: None,
            target_provider: crate::ProviderKind::Local,
            execution_class: ProviderAuditExecutionClass::Assured,
            source_removal_best_effort_expected: false,
            target_copy_new_best_effort_expected: false,
            target_replace_best_effort_expected: false,
            source_removal_best_effort_actual: None,
            target_copy_new_best_effort_actual: Some(false),
            target_replace_best_effort_actual: None,
        };
        let error = public_file_execution_error(ProviderFileExecutionFailure {
            error: io::Error::other("Dateiwirkung war bereits vollständig"),
            journal_errors: vec![crate::error::coded_error(
                io::ErrorKind::StorageFull,
                crate::ErrorCode::StorageFull,
                "Queue-Journal ist voll",
            )],
            actuals: Box::default(),
            progress: Box::new(Progress::default()),
            pending_completion: Some(Box::new(PendingFileCompletion {
                cancelled: false,
                progress: Progress::default(),
                temp_recovery_paths: Vec::new(),
                audit_operation: "copy",
                audit_context,
                stats: OpStats::default(),
            })),
            recovery: None,
        });

        assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
        assert!(error.to_string().contains("storage_full"));
        assert!(error
            .to_string()
            .contains("terminale Dateiwirkung ohne dauerhaften Queueabschluss: true"));
    }

    #[test]
    fn provider_fehler_behaelt_fortschritt_bei_gescheitertem_queue_commit() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle");
        let target = root.join("ziel");
        std::fs::create_dir(&source).unwrap();
        std::fs::create_dir(&target).unwrap();
        let source_file = source.join("datei.bin");
        std::fs::write(&source_file, vec![0x5a; 128 * 1024]).unwrap();
        let queue = OperationQueue::open(root.join("state/queue.json")).unwrap();
        queue
            .enqueue(QueueOperation::ProviderFile {
                kind: FileQueueKind::Copy,
                source: local_bidirectional_endpoint(&source),
                target: local_bidirectional_endpoint(&target),
                items: vec![source_file.to_string_lossy().into_owned()],
                destination: target.to_string_lossy().into_owned(),
                overwrite: false,
                expected_conflicts: Vec::new(),
                source_tree_expected: None,
                keep_both_targets: Vec::new(),
                expected_conflict_proofs: Vec::new(),
                best_effort_commit_expected: None,
                local_copy_new_best_effort_expected: None,
                copy_new_best_effort_expected: Some(false),
                replace_best_effort_expected: Some(false),
                remove_source_best_effort_expected: None,
            })
            .unwrap();
        let claimed = queue.claim_next().unwrap().unwrap();
        let operation_id = claimed.operation_id.clone();
        // Der erste Callback wird persistiert. Der nächste enthält bereits mehr
        // kopierte Bytes, scheitert aber genau an seinem nichtterminalen Queue-
        // Commit. Die anschließende atomare Fehlerfinalisierung muss dennoch den
        // aktuellen Stand zusammen mit dem Fachfehler festhalten.
        queue.fail_nonterminal_progress_update_after_for_test(1);

        let mut callbacks = 0;
        let failure = execute_provider_file_queue_entry_detailed(
            &queue,
            claimed,
            &local_execution(),
            no_secrets(),
            &Cancel::new(),
            &mut |_| {
                callbacks += 1;
                if callbacks == 1 {
                    std::thread::sleep(Duration::from_millis(300));
                }
            },
        )
        .expect_err("der injizierte Fortschrittsfehler muss den Lauf stoppen");
        let persisted = queue
            .snapshot()
            .entries
            .into_iter()
            .find(|entry| entry.operation_id == operation_id)
            .unwrap()
            .progress;

        assert_eq!(failure.progress.bytes_done, persisted.bytes_done);
        assert!(failure.progress.bytes_done > 0);
        assert!(failure.error.to_string().contains("Queue-Fortschritt"));
    }

    #[test]
    fn move_quellklasse_drift_stoppt_vor_mutation_und_wird_gebunden() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle");
        let target = root.join("ziel");
        std::fs::create_dir(&source).unwrap();
        std::fs::create_dir(&target).unwrap();
        let source_file = source.join("datei.txt");
        let target_file = target.join("datei.txt");
        std::fs::write(&source_file, b"inhalt").unwrap();
        let queue = OperationQueue::open(root.join("queue.json")).unwrap();
        let queued = queue
            .enqueue(QueueOperation::ProviderFile {
                kind: FileQueueKind::Move,
                source: local_bidirectional_endpoint(&source),
                target: local_bidirectional_endpoint(&target),
                items: vec![source_file.to_string_lossy().into_owned()],
                destination: target.to_string_lossy().into_owned(),
                overwrite: false,
                expected_conflicts: Vec::new(),
                source_tree_expected: None,
                keep_both_targets: Vec::new(),
                expected_conflict_proofs: Vec::new(),
                best_effort_commit_expected: None,
                local_copy_new_best_effort_expected: None,
                copy_new_best_effort_expected: Some(false),
                replace_best_effort_expected: Some(false),
                // Die Vorschau behauptet absichtlich noch die starke Klasse. Der
                // frische Executor muss die schwächere Wirkung vor jedem Schreiben
                // sichtbar neu bestätigen lassen.
                remove_source_best_effort_expected: Some(false),
            })
            .unwrap();

        let result = execute_provider_file_queue_entry(
            &queue,
            queue.claim_next().unwrap().unwrap(),
            &local_execution(),
            no_secrets(),
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap();
        assert!(matches!(
            result,
            QueueExecutionResult::AwaitingConfirmation { .. }
        ));
        assert_eq!(std::fs::read(&source_file).unwrap(), b"inhalt");
        assert!(!target_file.exists());

        let attention = queue
            .snapshot()
            .entries
            .into_iter()
            .find(|entry| entry.operation_id == queued.operation_id)
            .and_then(|entry| entry.attention)
            .unwrap();
        let phrase = attention_confirmation(&attention).to_owned();
        queue
            .approve_attention(&queued.operation_id, &phrase)
            .unwrap();
        let rebound = queue.claim_next().unwrap().unwrap();
        assert!(matches!(
            &rebound.operation,
            QueueOperation::ProviderFile {
                remove_source_best_effort_expected: Some(true),
                ..
            }
        ));
        let result = execute_provider_file_queue_entry(
            &queue,
            rebound,
            &local_execution(),
            no_secrets(),
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap();
        assert!(matches!(
            result,
            QueueExecutionResult::File(OpStats {
                source_removal_best_effort: true,
                ..
            })
        ));
        assert!(!source_file.exists());
        assert_eq!(std::fs::read(target_file).unwrap(), b"inhalt");
        let records = std::fs::read_to_string(root.join("queue-audit.jsonl")).unwrap();
        let records = records
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .collect::<Vec<_>>();
        let started = records
            .iter()
            .find(|record| record["status"] == "started")
            .unwrap();
        let completed = records
            .iter()
            .find(|record| record["status"] == "completed")
            .unwrap();
        assert_eq!(started["execution_class"], "best_effort");
        assert_eq!(started["source_removal_best_effort_expected"], true);
        assert!(started["source_removal_best_effort_actual"].is_null());
        assert_eq!(completed["source_removal_best_effort_actual"], true);
        assert_eq!(completed["target_copy_new_best_effort_actual"], false);
        assert_eq!(completed["target_replace_best_effort_actual"], false);
    }

    #[test]
    fn provider_move_folgt_dem_finalen_lokalen_symlink_nicht() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle");
        let target = root.join("ziel");
        std::fs::create_dir(&source).unwrap();
        std::fs::create_dir(&target).unwrap();
        let real_source = source.join("bestand.txt");
        let selected_link = source.join("auswahl.txt");
        std::fs::write(&real_source, b"darf-nicht-verschoben-werden").unwrap();
        std::os::unix::fs::symlink("bestand.txt", &selected_link).unwrap();
        let queue = OperationQueue::open(root.join("state/queue.json")).unwrap();
        queue
            .enqueue(QueueOperation::ProviderFile {
                kind: FileQueueKind::Move,
                source: local_bidirectional_endpoint(&source),
                target: local_bidirectional_endpoint(&target),
                items: vec![selected_link.to_str().unwrap().to_owned()],
                destination: target.to_str().unwrap().to_owned(),
                overwrite: false,
                expected_conflicts: Vec::new(),
                source_tree_expected: None,
                keep_both_targets: Vec::new(),
                expected_conflict_proofs: Vec::new(),
                best_effort_commit_expected: None,
                local_copy_new_best_effort_expected: None,
                copy_new_best_effort_expected: Some(false),
                replace_best_effort_expected: Some(false),
                remove_source_best_effort_expected: Some(true),
            })
            .unwrap();

        let result = execute_provider_file_queue_entry(
            &queue,
            queue.claim_next().unwrap().unwrap(),
            &local_execution(),
            no_secrets(),
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap();

        let QueueExecutionResult::File(stats) = result else {
            panic!("Provider-Move lieferte kein Dateiergebnis");
        };
        assert_eq!(stats.symlinks_skipped, 1);
        assert_eq!(
            std::fs::read(&real_source).unwrap(),
            b"darf-nicht-verschoben-werden"
        );
        assert!(std::fs::symlink_metadata(&selected_link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(!target.join("bestand.txt").exists());
        assert!(!target.join("auswahl.txt").exists());

        let real_parent = source.join("echter-ordner");
        let linked_parent = source.join("verknuepfter-ordner");
        std::fs::create_dir(&real_parent).unwrap();
        std::fs::write(real_parent.join("kind.txt"), b"bleibt").unwrap();
        std::os::unix::fs::symlink("echter-ordner", &linked_parent).unwrap();
        crate::fileops::bind_local_file_operation_scope(&source, &[linked_parent.join("kind.txt")])
            .expect_err("auch eine Elternkomponente darf kein Symlink sein");
        assert_eq!(
            std::fs::read(real_parent.join("kind.txt")).unwrap(),
            b"bleibt"
        );
    }

    fn sftp_operation() -> QueueOperation {
        QueueOperation::SftpSync {
            direction: SftpQueueDirection::Upload,
            connection: Box::new(SftpConnectionConfig {
                host: "sftp.example.test".into(),
                alternate_hosts: Vec::new(),
                port: 22,
                username: "test".into(),
                requested_root: "/daten".into(),
                host_key: SftpHostKeyPin {
                    algorithm: "ssh-ed25519".into(),
                    sha256: [1; 32],
                },
                authentication: SftpAuthenticationReference::Password {
                    secret: KeychainSecretReference::new("Doppeldecker", "test").unwrap(),
                },
            }),
            local_root: "/tmp/quelle".into(),
            remote_root: "/ziel".into(),
            options: SyncOptions::default(),
            expected_plan: Box::new(SyncPlan::default()),
        }
    }

    fn sftp_endpoint(account: &str, root: &str) -> Box<BidirectionalQueueEndpoint> {
        Box::new(BidirectionalQueueEndpoint::Sftp {
            connection: Box::new(SftpConnectionConfig {
                host: "sftp.example.test".into(),
                alternate_hosts: Vec::new(),
                port: 22,
                username: "test".into(),
                requested_root: "/daten".into(),
                host_key: SftpHostKeyPin {
                    algorithm: "ssh-ed25519".into(),
                    sha256: [1; 32],
                },
                authentication: SftpAuthenticationReference::Password {
                    secret: KeychainSecretReference::new("Doppeldecker", account).unwrap(),
                },
            }),
            root: root.into(),
        })
    }

    fn smb_operation() -> QueueOperation {
        QueueOperation::SmbSync {
            direction: SftpQueueDirection::Upload,
            connection: Box::new(SmbConnectionConfig {
                host: "smb.example.test".into(),
                port: 445,
                server_guid: [7; 16],
                share: "Daten".into(),
                username: "test".into(),
                domain: "WORKGROUP".into(),
                requested_root: "/daten".into(),
                password_reference: KeychainSecretReference::new("Doppeldecker", "smb-test")
                    .unwrap(),
            }),
            local_root: "/tmp/quelle".into(),
            remote_root: "/ziel".into(),
            options: SyncOptions::default(),
            expected_plan: Box::new(SyncPlan::default()),
        }
    }

    #[test]
    fn reihenfolge_und_pending_umordnung_bleiben_persistent() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let queue = OperationQueue::open(&path).unwrap();
        let first = queue.enqueue(file_operation("eins")).unwrap();
        let second = queue.enqueue(file_operation("zwei")).unwrap();
        queue.move_pending(&second.operation_id, -1).unwrap();
        drop(queue);

        let queue = OperationQueue::open(&path).unwrap();
        assert_eq!(
            queue.claim_next().unwrap().unwrap().operation_id,
            second.operation_id
        );
        assert_eq!(queue.snapshot().entries[1].operation_id, first.operation_id);
    }

    #[test]
    fn review_umordnung_ueberholt_keinen_offenen_recoveryeintrag() {
        for barrier in [QueueState::Interrupted, QueueState::AwaitingConfirmation] {
            for delta in [-1, 1] {
                let temp = tempfile::tempdir().unwrap();
                let path = temp.path().join("queue.json");
                let queue = OperationQueue::open(&path).unwrap();
                let first = queue.enqueue(file_operation("eins")).unwrap();
                let middle = queue.enqueue(file_operation("recovery")).unwrap();
                let last = queue.enqueue(file_operation("drei")).unwrap();
                queue
                    .transact(|journal| {
                        let entry = find_mut(journal, &middle.operation_id)?;
                        entry.state = barrier;
                        entry.attention =
                            (barrier == QueueState::AwaitingConfirmation).then(|| {
                                QueueAttention::Manual {
                                    reason: "Prüfung erforderlich".into(),
                                    confirmation: "PRUEFEN".into(),
                                }
                            });
                        Ok(())
                    })
                    .unwrap();
                let expected = queue.snapshot().entries;
                let selected = if delta < 0 { &last } else { &first };
                queue.move_pending(&selected.operation_id, delta).unwrap();
                assert_eq!(queue.snapshot().entries, expected, "{barrier:?}, {delta}");
                drop(queue);
                let reopened = OperationQueue::open(&path).unwrap();
                assert_eq!(reopened.snapshot().entries, expected);
                assert_eq!(
                    reopened.claim_next().unwrap().unwrap().operation_id,
                    first.operation_id
                );
            }
        }
    }

    #[test]
    fn review_sichtbarer_journalcommit_braucht_erfolgreichen_durability_retry() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let queue = OperationQueue::open(&path).unwrap();
        let queued = queue.enqueue_claimed(file_operation("durability")).unwrap();
        let before = queue.snapshot();
        queue.fail_reconcile_sync.store(true, Ordering::SeqCst);
        let error = queue
            .transact_using(
                |journal| {
                    find_mut(journal, &queued.operation_id)?.state = QueueState::Running;
                    Ok(())
                },
                |path, snapshot| {
                    write_snapshot(path, snapshot)?;
                    Err(io::Error::other("erster Parent-fsync meldet Fehler"))
                },
            )
            .expect_err("Readback allein darf Running nicht freigeben");
        assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
        assert_eq!(queue.snapshot(), before);
        assert_eq!(
            crate::error_code(&queue.set_paused(true).unwrap_err()),
            crate::ErrorCode::OutcomeUnclear
        );
        drop(queue);
        let reopened = OperationQueue::open(path).unwrap();
        assert_eq!(
            reopened.snapshot().entries[0].state,
            QueueState::Interrupted
        );
        assert!(reopened.claim_next().unwrap().is_none());
    }

    #[test]
    fn review_webdav_altplan_mit_frueherem_versuch_verlangt_manuelle_pruefung() {
        for (version, state) in [
            (15, QueueState::Pending),
            (15, QueueState::AwaitingConfirmation),
            (17, QueueState::Pending),
            (17, QueueState::AwaitingConfirmation),
            (QUEUE_JOURNAL_VERSION, QueueState::Failed),
        ] {
            for reported_progress in [false, true] {
                let temp = tempfile::tempdir().unwrap();
                let path = temp.path().join("queue.json");
                let queue = OperationQueue::open(&path).unwrap();
                let queued = queue.enqueue(webdav_delete_operation()).unwrap();
                let mut snapshot = queue.snapshot();
                drop(queue);
                snapshot.version = version;
                let entry = &mut snapshot.entries[0];
                entry.state = state;
                entry.attempts = 1;
                entry.progress.files_done = u64::from(reported_progress);
                entry.progress.bytes_done = if reported_progress { 7 } else { 0 };
                entry.attention =
                    (state == QueueState::AwaitingConfirmation).then(|| QueueAttention::Manual {
                        reason: "Neuer Versuch".into(),
                        confirmation: "PRUEFEN".into(),
                    });
                let QueueOperation::ProviderDelete { expected_plan, .. } = &mut entry.operation
                else {
                    unreachable!()
                };
                let crate::RootIdentity::WebDav(identity) = &mut expected_plan.root_identity else {
                    unreachable!()
                };
                if version == QUEUE_JOURNAL_VERSION {
                    identity.root_etag = LEGACY_UNBOUND_WEBDAV_ETAG.into();
                    entry.error = Some(LEGACY_WEBDAV_REPLAN_ERROR.into());
                    entry.error_code = Some(crate::ErrorCode::PlanDrift);
                } else if version == 15 {
                    identity.root_etag.clear();
                } else {
                    identity.server.server_header_digest = *blake3::hash(&[]).as_bytes();
                }
                std::fs::write(&path, serde_json::to_vec(&snapshot).unwrap()).unwrap();
                let migrated = OperationQueue::open(&path).unwrap();
                let entry = migrated.snapshot().entries.remove(0);
                assert_eq!(
                    entry.state,
                    QueueState::Interrupted,
                    "v{version}, {state:?}"
                );
                assert_eq!(entry.error_code, Some(crate::ErrorCode::OutcomeUnclear));
                assert_eq!(entry.progress.files_done, u64::from(reported_progress));
                assert_eq!(
                    entry.progress.bytes_done,
                    if reported_progress { 7 } else { 0 }
                );
                assert_eq!(
                    crate::error_code(
                        &migrated
                            .acknowledge_legacy_webdav_delete(&queued.operation_id, false)
                            .unwrap_err()
                    ),
                    crate::ErrorCode::ConfirmationMismatch
                );
                migrated
                    .acknowledge_legacy_webdav_delete(&queued.operation_id, true)
                    .unwrap();
                assert_eq!(migrated.snapshot().entries[0].state, QueueState::Cancelled);
            }
        }
    }

    #[test]
    fn unmittelbares_cli_enqueue_persistiert_nur_geclaimt_oder_gar_nicht() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let queue = OperationQueue::open(&path).unwrap();

        queue.set_paused(true).unwrap();
        let paused = queue
            .enqueue_claimed(file_operation("pausiert"))
            .unwrap_err();
        assert_eq!(paused.kind(), io::ErrorKind::WouldBlock);
        assert!(queue.snapshot().entries.is_empty());

        queue.set_paused(false).unwrap();
        let claimed = queue.enqueue_claimed(file_operation("direkt")).unwrap();
        assert_eq!(claimed.state, QueueState::Validating);
        assert_eq!(claimed.attempts, 1);
        assert_eq!(queue.snapshot().entries, vec![claimed.clone()]);
        drop(queue);

        // `Validating` ist die absichtliche Crash-Grenze: Nach einem Prozessende wird
        // der Eintrag sichtbar unterbrochen und kann nie still als Pending anlaufen.
        let recovered = OperationQueue::open(path).unwrap().snapshot();
        assert_eq!(recovered.entries[0].state, QueueState::Interrupted);
    }

    #[test]
    fn unmittelbares_cli_enqueue_ueberholt_keinen_offenen_eintrag() {
        let temp = tempfile::tempdir().unwrap();
        let queue = OperationQueue::open(temp.path().join("queue.json")).unwrap();
        let first = queue.enqueue(file_operation("zuerst")).unwrap();

        let blocked = queue
            .enqueue_claimed(file_operation("spaeter"))
            .unwrap_err();
        assert_eq!(blocked.kind(), io::ErrorKind::WouldBlock);
        let snapshot = queue.snapshot();
        assert_eq!(snapshot.entries.len(), 1);
        assert_eq!(snapshot.entries[0].operation_id, first.operation_id);
        assert_eq!(snapshot.entries[0].state, QueueState::Pending);
    }

    #[test]
    fn remote_queueeintrag_persistiert_exakte_profilrevision() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let queue = OperationQueue::open(&path).unwrap();
        let binding =
            crate::RemoteProfileBinding::new(crate::RemoteProfileProtocol::Sftp, "profil-eins", 17)
                .unwrap();

        let entry = queue
            .enqueue_reconciled_with_profile_bindings(
                file_operation("gebunden"),
                vec![binding.clone()],
            )
            .unwrap();
        assert_eq!(entry.profile_bindings, vec![binding.clone()]);
        drop(queue);

        let reopened = OperationQueue::open(path).unwrap();
        assert_eq!(
            reopened.snapshot().entries[0].profile_bindings,
            vec![binding]
        );
    }

    #[test]
    fn profilinvalidierung_setzt_remote_bestaetigung_auf_pending_zurueck() {
        let temp = tempfile::tempdir().unwrap();
        let queue = OperationQueue::open(temp.path().join("queue.json")).unwrap();
        let binding =
            crate::RemoteProfileBinding::new(crate::RemoteProfileProtocol::Sftp, "profil-eins", 17)
                .unwrap();
        let entry = queue
            .enqueue_claimed_with_profile_bindings(
                file_operation("gebunden"),
                vec![binding.clone()],
            )
            .unwrap();
        queue
            .require_confirmation(
                &entry.operation_id,
                QueueAttention::RemoteRun {
                    reason: "Vorbereitung wartet".into(),
                    confirmation: "WEITER".into(),
                },
            )
            .unwrap();

        queue
            .discard_remote_preparation(&entry.operation_id)
            .unwrap();
        let current = &queue.snapshot().entries[0];
        assert_eq!(current.state, QueueState::Pending);
        assert_eq!(current.profile_bindings, vec![binding]);
        assert!(current.attention.is_none());
    }

    fn directory_dacl_queue_fixture() -> (
        tempfile::TempDir,
        OperationQueue,
        QueueEntry,
        crate::local_staging::RemoteDirectoryDaclIntent,
    ) {
        use crate::metadata::{Acl, MetadataManifest, WindowsSecurityObservation};
        use crate::windows_security::{WindowsAce, WindowsDacl, WindowsDaclState, WindowsSid};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        // Die künstliche Queuewurzel braucht private Rechte ohne geerbte Schreib-ACLs.
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        LocalVfs::new().write_acl_exact(&root, None).unwrap();
        let queue = OperationQueue::open(root.join("queue.json")).unwrap();
        let owner_sid = WindowsSid {
            revision: 1,
            authority: 5,
            sub_authorities: vec![21, 42],
        };
        let dacl = |mask| WindowsDacl {
            namespace: [1; 16],
            control: 0x1004,
            state: WindowsDaclState::Acl {
                revision: 2,
                aces: vec![WindowsAce::Allow {
                    flags: 0,
                    mask,
                    sid: owner_sid.clone(),
                }],
            },
        };
        let before = dacl(0x0016_00a1);
        let after = dacl(0x0016_00a3);
        let context = crate::windows_dacl::WindowsDaclWriteContext {
            namespace: [1; 16],
            owner: owner_sid.clone(),
            group: None,
        };
        let plan = crate::directory_dacl::DirectoryDaclPlan {
            before: before.clone(),
            after: after.clone(),
            context: context.clone(),
            target_proof: Some(Default::default()),
        };
        plan.validate().unwrap();
        let manifest = |acl| {
            MetadataManifest::new(
                None,
                0,
                Some(Acl::WindowsDacl(acl)),
                vec![],
                None,
                None,
                None,
            )
            .unwrap()
            .with_windows_security(Some(WindowsSecurityObservation {
                namespace: context.namespace,
                owner: Some(context.owner.clone()),
                group: None,
                issue: None,
                invalid_descriptor_digest: None,
            }))
            .unwrap()
        };
        let metadata = crate::sync::MetadataTransfer {
            source: manifest(after),
            target: Some(manifest(before)),
            owner: false,
            acl: false,
            incompatible_acl_model: false,
            windows_dacl: Some(crate::windows_dacl::WindowsDaclTransfer::DirectoryExact(
                Box::new(plan.clone()),
            )),
            normal_mode: false,
            special_mode_bits: false,
            xattrs: false,
            resource_fork: false,
            named_streams: false,
            directory_streams: None,
            sparse_extents: false,
            hardlinks: false,
        };
        let connection = SmbConnectionConfig {
            host: "server".into(),
            port: 445,
            server_guid: [1; 16],
            share: "share".into(),
            username: "test".into(),
            domain: String::new(),
            requested_root: "/".into(),
            password_reference: KeychainSecretReference::new(
                "Doppeldecker-Test",
                "directory-queue",
            )
            .unwrap(),
        };
        let endpoint = |root: &str| {
            Box::new(BidirectionalQueueEndpoint::Smb {
                connection: Box::new(connection.clone()),
                root: root.into(),
            })
        };
        let operation = QueueOperation::ContentSync {
            source: endpoint("/source"),
            target: endpoint("/pane"),
            options: SyncOptions {
                mode: crate::SyncMode::Update,
                compare: crate::Compare::ContentHash,
                metadata: crate::MetadataProfile::NativeBestEffort,
                ..Default::default()
            },
            expected_plan: Box::new(SyncPlan {
                actions: vec![crate::Action::SetDirectoryMetadata {
                    path: "folder".into(),
                    source_mtime: None,
                    target_mtime: None,
                    metadata,
                }],
                metadata_count: 1,
                source_count: 1,
                target_count: 1,
                ..Default::default()
            }),
            binding_digest: [4; 32],
            skip_local_backup: false,
        };
        let entry = queue.enqueue_claimed(operation).unwrap();
        queue.mark_running(&entry.operation_id).unwrap();
        let identity = crate::RootIdentity::Smb(crate::remote::SmbRootIdentity {
            server: crate::remote::SmbServerIdentity {
                host: "server".into(),
                port: 445,
                server_guid: [1; 16],
                share: "share".into(),
                account_digest: [2; 32],
                canonical_root: "/vault".into(),
                dialect: 0x0311,
                signing_active: true,
                encryption_active: true,
                signing_algorithm: "AES-GMAC".into(),
                encryption_cipher: "AES-128-GCM".into(),
            },
            virtual_root: "/pane".into(),
            root_file_id: 1,
            tree_id: 1,
            session_generation: 1,
        });
        let intent = crate::local_staging::RemoteDirectoryDaclIntent::create_with_root(
            &crate::local_staging::StagingOwner {
                queue: queue.path.clone(),
                operation: entry.operation_id.clone(),
            },
            crate::local_staging::DirectoryDaclIntentBinding {
                directory: "/pane/folder".into(),
                base_id: 42,
                namespace: context.namespace,
                before_digest: crate::directory_dacl::dacl_digest(&plan.before).unwrap(),
                after_digest: crate::directory_dacl::dacl_digest(&plan.after).unwrap(),
                owner: context.owner,
                group: context.group,
                phase: crate::local_staging::DirectoryDaclIntentPhase::Prepared,
            },
            &identity,
            [2; 32],
        )
        .unwrap();
        (temp, queue, entry, intent)
    }

    #[test]
    fn fensterqueue_schliesst_nur_die_angezeigten_fehler_atomar() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let queue = OperationQueue::open(&path).unwrap();
        let fail = |name| {
            let id = queue.enqueue_claimed(file_operation(name)).unwrap().operation_id;
            queue.fail(&id, Progress::default(), "Nicht verfügbar").unwrap();
            id
        };
        let first = fail("eins");
        let second = fail("zwei");
        let third = fail("drei");
        let pending = queue.enqueue(file_operation("wartet")).unwrap().operation_id;
        let before = queue.snapshot();
        assert!(queue.dismiss_failures(&[first.clone(), pending.clone()], before.revision).is_err());
        assert_eq!(queue.snapshot(), before);
        queue.dismiss_failures(std::slice::from_ref(&first), before.revision).unwrap();
        assert!(queue.dismiss_failures(std::slice::from_ref(&second), before.revision).is_err());
        assert_eq!(queue.snapshot().entries, before.entries[1..]);
        queue.dismiss_failures(&[second, third], queue.snapshot().revision).unwrap();
        drop(queue);
        let reopened = OperationQueue::open(&path).unwrap();
        assert_eq!(reopened.snapshot().entries, before.entries[3..]);
        assert_eq!(reopened.snapshot().entries[0].operation_id, pending);
    }

    #[test]
    fn fensterqueue_neustart_erhaelt_pruefauftraege_und_sicherungen() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let queue = OperationQueue::open(&path).unwrap();
        for name in ["fertig", "abgebrochen", "fehler", "sicherung", "unklar"] {
            let id = queue.enqueue_claimed(file_operation(name)).unwrap().operation_id;
            queue.mark_running(&id).unwrap();
            let progress = Progress::default();
            match name {
                "fertig" => queue.complete(&id, progress),
                "abgebrochen" => queue.cancel(&id, progress),
                "fehler" => queue.fail(&id, progress, "Nicht verfügbar"),
                "sicherung" => queue.finish_file(&id, false, progress, &[], &["/sandbox/sicherung".into()], false),
                _ => queue.fail_coded(&id, progress, &crate::coded_error(io::ErrorKind::Other, crate::ErrorCode::OutcomeUnclear, "Ausgang prüfen")),
            }.unwrap();
        }
        let before = queue.snapshot();
        let unclear = before.entries.last().unwrap().operation_id.clone();
        assert!(queue.dismiss_failures(&[unclear], before.revision).is_err());
        drop(queue);
        let lock = Arc::new(OperationQueueProcessLock::acquire(&path).unwrap());
        let reopened = OperationQueue::open_for_window(&path, lock).unwrap();
        assert_eq!(reopened.snapshot().entries, before.entries[3..]);
        drop(reopened);
        assert_eq!(OperationQueue::open(path).unwrap().snapshot().entries, before.entries[3..]);
    }

    #[test]
    fn fensterqueue_neustart_erhaelt_fehler_nach_phasenwirkung_und_altstand() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let queue = OperationQueue::open(&path).unwrap();

        // Fall 1: Ordneranlage bzw. frühere Kopierphase meldete Wirkung, letzte Phase fiel auf 0/0.
        let with_effect = queue.enqueue_claimed(file_operation("ordner-wirkung")).unwrap().operation_id;
        queue.mark_running(&with_effect).unwrap();
        queue
            .update_progress(
                &with_effect,
                &Progress {
                    phase: "copy".into(),
                    had_effect: true,
                    ..Progress::default()
                },
            )
            .unwrap();
        // Phase-2-Fortschritt mit 0/0 darf die bestätigte Teilwirkung nicht löschen.
        queue
            .fail(
                &with_effect,
                Progress {
                    phase: "quarantine".into(),
                    ..Progress::default()
                },
                "Quarantäne fehlgeschlagen",
            )
            .unwrap();

        // Fall 2: Altjournal-Eintrag ohne `effect_free`-Nachweis (`None`) bleibt konservativ erhalten.
        let legacy_failed = queue.enqueue_claimed(file_operation("alt-fehler")).unwrap().operation_id;
        queue.mark_running(&legacy_failed).unwrap();
        queue
            .fail(&legacy_failed, Progress::default(), "Altstand")
            .unwrap();
        queue
            .transact(|journal| {
                let entry = journal
                    .entries
                    .iter_mut()
                    .find(|item| item.operation_id == legacy_failed)
                    .unwrap();
                entry.effect_free = None;
                Ok(())
            })
            .unwrap();

        // Fall 3: Nachweislich wirkungsloser Fehler (`effect_free == Some(true)`) wird abgeräumt.
        let clean_failed = queue.enqueue_claimed(file_operation("wirkungslos")).unwrap().operation_id;
        queue.mark_running(&clean_failed).unwrap();
        queue
            .fail(&clean_failed, Progress::default(), "Vor Start abgelehnt")
            .unwrap();

        drop(queue);
        let lock = Arc::new(OperationQueueProcessLock::acquire(&path).unwrap());
        let reopened = OperationQueue::open_for_window(&path, lock).unwrap();
        let remaining: Vec<_> = reopened
            .snapshot()
            .entries
            .into_iter()
            .map(|entry| entry.operation_id)
            .collect();
        assert!(remaining.contains(&with_effect));
        assert!(remaining.contains(&legacy_failed));
        assert!(!remaining.contains(&clean_failed));
    }

    #[test]
    fn fensterqueue_oeffnet_trotz_unveraendertem_schreibfehler_beim_aufraeumen() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let queue = OperationQueue::open(&path).unwrap();
        let done_id = queue.enqueue_claimed(file_operation("fertig")).unwrap().operation_id;
        queue.mark_running(&done_id).unwrap();
        queue.complete(&done_id, Progress::default()).unwrap();
        let pending_id = queue.enqueue_claimed(file_operation("offen")).unwrap().operation_id;
        // Prüft direkt, dass `transact_outcome_using` einen Schreibfehler mit
        // belegtem unverändertem Readback als `UnchangedWrite` klassifiziert.
        let outcome = queue.transact_outcome_using(
            |journal| {
                journal.entries.retain(|entry| entry.operation_id != done_id);
                Ok(())
            },
            |_path, _snapshot| Err(io::Error::other("Datenträger voll")),
        );
        assert!(matches!(outcome, Err(TransactFailure::UnchangedWrite(_))));
        assert!(!queue.journal_outcome_unclear.load(Ordering::Acquire));
        let ids: Vec<_> = queue
            .snapshot()
            .entries
            .into_iter()
            .map(|entry| entry.operation_id)
            .collect();
        assert!(ids.contains(&done_id));
        assert!(ids.contains(&pending_id));
    }
