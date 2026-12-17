    #[test]
    fn remote_laufphrase_wird_nach_neustart_als_interrupted_recovered() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let queue = OperationQueue::open(&path).unwrap();
        let queued = queue.enqueue(sftp_operation()).unwrap();
        let _claimed = queue.claim_next().unwrap().unwrap();
        queue
            .require_confirmation(
                &queued.operation_id,
                QueueAttention::RemoteRun {
                    reason: "bereit".into(),
                    confirmation: "REAL ziel ABC123".into(),
                },
            )
            .unwrap();
        drop(queue);

        let recovered = OperationQueue::open(path).unwrap().snapshot();
        assert_eq!(recovered.entries[0].state, QueueState::Interrupted);
        assert!(recovered.entries[0].attention.is_none());
        assert!(recovered.entries[0]
            .error
            .as_deref()
            .unwrap()
            .contains("verloren"));
    }

    #[test]
    fn smb_journal_persistiert_nur_die_schluesselbundreferenz() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let queue = OperationQueue::open(&path).unwrap();
        queue.enqueue(smb_operation()).unwrap();
        drop(queue);

        let json = std::fs::read_to_string(path).unwrap();
        assert!(json.contains("smb-test"));
        assert!(!json.contains("password\":"));
        assert!(!json.contains("session"));
        assert!(!json.contains("permit"));
    }

    #[test]
    fn provider_queue_persistiert_zwei_endpunkte_ohne_secretwerte_oder_permit() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let queue = OperationQueue::open(&path).unwrap();
        queue
            .enqueue(QueueOperation::ProviderSync {
                source: sftp_endpoint("provider-quelle", "/daten/quelle"),
                target: sftp_endpoint("provider-ziel", "/daten/ziel"),
                options: SyncOptions::default(),
                expected_plan: Box::new(SyncPlan::default()),
            })
            .unwrap();
        drop(queue);

        let json = std::fs::read_to_string(path).unwrap();
        assert!(json.contains("provider-quelle"));
        assert!(json.contains("provider-ziel"));
        assert!(!json.contains("password\":"));
        assert!(!json.contains("confirmation_phrase"));
        assert!(!json.contains("session_generation"));
        assert!(!json.contains("permit"));
    }

    #[test]
    fn sync_spaeterer_fehler_erhaelt_frueheren_stagingrest() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle");
        let target = root.join("ziel");
        std::fs::create_dir(&source).unwrap();
        std::fs::create_dir(&target).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o700)).unwrap();
        LocalVfs::new().write_acl_exact(&target, None).unwrap();
        for name in ["a", "b"] {
            std::fs::write(source.join(name), vec![7; 262_144]).unwrap();
        }
        let vfs = LocalVfs::new();
        let plan = crate::plan(&vfs, &source, &vfs, &target, &SyncOptions::default()).unwrap();
        let error = crate::execute(
            crate::ExecuteRequest {
                src: &vfs,
                src_root: &source,
                dst: &vfs,
                dst_root: &target,
                plan: &plan,
                safety: &Safety::headless_test(),
            },
            &Cancel::new(),
            &mut |progress| {
                if progress.current == "a" && progress.bytes_done > 0 {
                    for stage in crate::atomic_file::staging_fault_tests::stages(&target) {
                        std::fs::set_permissions(stage, std::fs::Permissions::from_mode(0o755))
                            .unwrap();
                    }
                }
                if progress.current == "b" && source.join("b").exists() {
                    std::fs::remove_file(source.join("b")).unwrap();
                }
            },
        )
        .unwrap_err();
        assert!(target.join("a").is_file());
        assert!(!target.join("b").exists());
        let stages = crate::atomic_file::staging_fault_tests::stages(&target);
        assert_eq!(stages.len(), 1);
        let paths = crate::error::recovery_paths(&error);
        assert!(paths.contains(&stages[0].to_string_lossy().into_owned()));
        let journal = root.join("state/queue.json");
        let queue = OperationQueue::open(&journal).unwrap();
        let entry = queue.enqueue(file_operation("fruehere-reste")).unwrap();
        queue.claim_next().unwrap().unwrap();
        queue.mark_running(&entry.operation_id).unwrap();
        queue
            .fail_coded(&entry.operation_id, Progress::default(), &error)
            .unwrap();
        drop(queue);
        assert_eq!(
            OperationQueue::open(journal).unwrap().snapshot().entries[0].temp_recovery_paths,
            paths
        );
    }

    #[test]
    fn provider_sync_erhaelt_stagingrest_terminal_und_bei_commitfehler() {
        use std::os::unix::fs::PermissionsExt;
        for mode in 0..3 {
            let temp = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(temp.path()).unwrap();
            std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
            LocalVfs::new().write_acl_exact(&root, None).unwrap();
            let source = root.join("quelle");
            let target = root.join("ziel");
            std::fs::create_dir(&source).unwrap();
            std::fs::create_dir(&target).unwrap();
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o700)).unwrap();
            LocalVfs::new().write_acl_exact(&target, None).unwrap();
            std::fs::write(source.join("datei"), vec![7; 262_144]).unwrap();
            let options = SyncOptions::default();
            let plan = crate::plan(
                &LocalVfs::new(),
                &source,
                &LocalVfs::new(),
                &target,
                &options,
            )
            .unwrap();
            let journal = root.join("state/queue.json");
            let queue = OperationQueue::open(&journal).unwrap();
            queue
                .enqueue(QueueOperation::ProviderSync {
                    source: local_bidirectional_endpoint(&source),
                    target: local_bidirectional_endpoint(&target),
                    options,
                    expected_plan: Box::new(plan),
                })
                .unwrap();
            let claimed = queue.claim_next().unwrap().unwrap();
            let SftpQueuePreparation::Ready(prepared) =
                prepare_provider_queue_entry(&queue, claimed, no_secrets()).unwrap()
            else {
                panic!("Testendpunkte müssen ausführbar sein");
            };
            let confirmation = prepared.preview().confirmation_phrase.clone();
            let cancel = Cancel::new();
            let saved = root.join("saved-queue.json");
            let mut sabotaged = false;
            let result = execute_prepared_sftp_queue_entry(
                &queue,
                *prepared,
                &confirmation,
                false,
                &root.join("audit.jsonl"),
                &cancel,
                &mut |progress| {
                    if progress.bytes_done > 0 {
                        for stage in crate::atomic_file::staging_fault_tests::stages(&target)
                            .into_iter()
                            .chain(crate::atomic_file::staging_fault_tests::stages(&root))
                            .collect::<Vec<_>>()
                        {
                            std::fs::set_permissions(stage, std::fs::Permissions::from_mode(0o755))
                                .unwrap();
                        }
                        if mode == 1 {
                            cancel.cancel();
                        }
                    }
                    if mode == 2 && progress.phase == "done" && !sabotaged {
                        std::fs::rename(&journal, &saved).unwrap();
                        std::fs::create_dir(&journal).unwrap();
                        sabotaged = true;
                    }
                },
            );
            let stages = crate::atomic_file::staging_fault_tests::stages(&target)
                .into_iter()
                .chain(crate::atomic_file::staging_fault_tests::stages(&root))
                .collect::<Vec<_>>();
            assert_eq!(stages.len(), 1);
            let paths = [stages[0].to_string_lossy().into_owned()];
            if mode == 2 {
                let error = result.expect_err("Journalabschluss muss scheitern");
                let actual = crate::error::recovery_paths(&error);
                assert!(
                    paths.iter().all(|path| actual.contains(path)),
                    "bekannte Stagewurzel muss erhalten bleiben"
                );
                assert!(
                    actual
                        .iter()
                        .all(|path| Path::new(path).starts_with(&stages[0])),
                    "zusätzliche Hinweise bleiben im konkret betroffenen Stage"
                );
                assert!(sabotaged);
                std::fs::remove_dir(&journal).unwrap();
                std::fs::rename(&saved, &journal).unwrap();
            } else {
                let QueueExecutionResult::Sync(stats) = result.unwrap() else {
                    panic!("Syncstats erwartet");
                };
                assert!(!stats.temp_recovery_paths.is_empty());
                for path in &stats.temp_recovery_paths {
                    assert!(Path::new(path).exists());
                    assert!(Path::new(path).starts_with(&stages[0]));
                }
                let paths = stats.temp_recovery_paths.clone();
                assert_eq!(stats.cancelled, mode == 1);
                drop(queue);
                let reopened = OperationQueue::open(&journal).unwrap();
                let snapshot = reopened.snapshot();
                assert!(
                    paths
                        .iter()
                        .all(|path| snapshot.entries[0].temp_recovery_paths.contains(path)),
                    "Queue-Reopen darf keinen bekannten Tempbeleg verlieren"
                );
                assert!(
                    snapshot.entries[0]
                        .temp_recovery_paths
                        .iter()
                        .all(|path| Path::new(path).starts_with(&stages[0])),
                    "zusätzlicher registrierter Stagebeleg bleibt im betroffenen privaten Stage"
                );
                assert_eq!(
                    snapshot.entries[0].state,
                    if mode == 1 {
                        QueueState::Cancelled
                    } else {
                        QueueState::Completed
                    }
                );
            }
        }
    }

    #[test]
    fn remote_sync_bleibt_nach_wirkung_trotz_abschlussaudit_terminal() {
        for (cancelled, expected_state, terminal_phase) in [
            (false, QueueState::Completed, "done"),
            (true, QueueState::Cancelled, "cancelled"),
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
            let queued = queue
                .enqueue(QueueOperation::ProviderSync {
                    source: local_bidirectional_endpoint(&source),
                    target: local_bidirectional_endpoint(&target),
                    options,
                    expected_plan: Box::new(expected_plan),
                })
                .unwrap();
            let claimed = queue.claim_next().unwrap().unwrap();
            let SftpQueuePreparation::Ready(prepared) =
                prepare_provider_queue_entry(&queue, claimed, no_secrets()).unwrap()
            else {
                panic!("lokale Testendpunkte müssen ausführbar sein");
            };
            let confirmation = prepared.preview().confirmation_phrase.clone();
            let audit = root.join("remote-audit.jsonl");
            let saved_audit = root.join("remote-audit.started.jsonl");
            let mut sabotaged = false;
            let cancel = Cancel::new();
            if cancelled {
                cancel.cancel();
            }

            let error = match execute_prepared_sftp_queue_entry(
                &queue,
                *prepared,
                &confirmation,
                false,
                &audit,
                &cancel,
                &mut |progress| {
                    if progress.phase == terminal_phase && !sabotaged {
                        std::fs::rename(&audit, &saved_audit).unwrap();
                        std::fs::create_dir(&audit).unwrap();
                        sabotaged = true;
                    }
                },
            ) {
                Ok(_) => panic!("erzwungener Abschlussauditfehler wurde verschluckt"),
                Err(error) => error,
            };

            assert!(
                sabotaged,
                "Test muss erst nach dem terminalen Fortschritt sabotieren"
            );
            assert_eq!(target.join("datei.txt").exists(), !cancelled);
            let entry = queue
                .snapshot()
                .entries
                .into_iter()
                .find(|entry| entry.operation_id == queued.operation_id)
                .unwrap();
            assert_eq!(entry.state, expected_state, "Auditfehler: {error}");
        }
    }

    #[test]
    fn remote_sync_committet_terminalen_fortschritt_nur_mit_dem_abschluss() {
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
                .enqueue(QueueOperation::ProviderSync {
                    source: local_bidirectional_endpoint(&source),
                    target: local_bidirectional_endpoint(&target),
                    options,
                    expected_plan: Box::new(expected_plan),
                })
                .unwrap();
            let claimed = queue.claim_next().unwrap().unwrap();
            let SftpQueuePreparation::Ready(prepared) =
                prepare_provider_queue_entry(&queue, claimed, no_secrets()).unwrap()
            else {
                panic!("lokale Testendpunkte müssen ausführbar sein");
            };
            let confirmation = prepared.preview().confirmation_phrase.clone();
            let cancel = Cancel::new();
            if cancelled {
                cancel.cancel();
            }
            queue.fail_terminal_progress_update_for_test();

            execute_prepared_sftp_queue_entry(
                &queue,
                *prepared,
                &confirmation,
                false,
                &root.join("audit.jsonl"),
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

    #[test]
    fn remote_fortschrittsfehler_bleibt_als_unklarer_mutationsausgang_gesperrt() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle");
        let target = root.join("ziel");
        std::fs::create_dir(&source).unwrap();
        std::fs::create_dir(&target).unwrap();
        std::fs::write(source.join("datei.bin"), vec![0x5a; 512 * 1024]).unwrap();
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
        let queued = queue
            .enqueue(QueueOperation::ProviderSync {
                source: local_bidirectional_endpoint(&source),
                target: local_bidirectional_endpoint(&target),
                options,
                expected_plan: Box::new(expected_plan),
            })
            .unwrap();
        let claimed = queue.claim_next().unwrap().unwrap();
        let SftpQueuePreparation::Ready(prepared) =
            prepare_provider_queue_entry(&queue, claimed, no_secrets()).unwrap()
        else {
            panic!("lokale Testendpunkte müssen ausführbar sein");
        };
        let confirmation = prepared.preview().confirmation_phrase.clone();
        queue.fail_nonterminal_progress_update_after_for_test(0);

        let error = execute_prepared_sftp_queue_entry(
            &queue,
            *prepared,
            &confirmation,
            false,
            &root.join("audit.jsonl"),
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap_err();

        assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
        let entry = queue
            .snapshot()
            .entries
            .into_iter()
            .find(|entry| entry.operation_id == queued.operation_id)
            .unwrap();
        assert_eq!(entry.state, QueueState::Failed);
        assert_eq!(entry.error_code, Some(crate::ErrorCode::OutcomeUnclear));
        let retry = queue.retry(&entry.operation_id).unwrap_err();
        assert_eq!(crate::error_code(&retry), crate::ErrorCode::OutcomeUnclear);
    }

    #[test]
    fn remote_sync_fehler_nach_done_persistiert_keinen_terminalen_fortschritt() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle");
        let target = root.join("ziel");
        std::fs::create_dir(&source).unwrap();
        std::fs::create_dir(&target).unwrap();
        std::fs::write(source.join("datei.txt"), b"neu").unwrap();
        std::fs::write(target.join("datei.txt"), b"alt").unwrap();
        let options = SyncOptions {
            mode: SyncMode::Update,
            compare: Compare::ContentHash,
            ..SyncOptions::default()
        };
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
            .enqueue(QueueOperation::ProviderSync {
                source: local_bidirectional_endpoint(&source),
                target: local_bidirectional_endpoint(&target),
                options,
                expected_plan: Box::new(expected_plan),
            })
            .unwrap();
        let claimed = queue.claim_next().unwrap().unwrap();
        let SftpQueuePreparation::Ready(prepared) =
            prepare_provider_queue_entry(&queue, claimed, no_secrets()).unwrap()
        else {
            panic!("lokale Testendpunkte müssen ausführbar sein");
        };
        let confirmation = prepared.preview().confirmation_phrase.clone();
        let quarantine = root.join(".doppeldecker-quarantine");
        let mut sabotaged = false;

        let error = match execute_prepared_sftp_queue_entry(
            &queue,
            *prepared,
            &confirmation,
            true,
            &root.join("audit.jsonl"),
            &Cancel::new(),
            &mut |progress| {
                if progress.phase == "done" && !sabotaged {
                    let manifest = std::fs::read_dir(&quarantine)
                        .unwrap()
                        .map(|entry| entry.unwrap().path())
                        .find(|path| {
                            path.extension()
                                .is_some_and(|extension| extension == "json")
                        })
                        .expect("aktiver Quarantänelauf braucht sein Manifest");
                    std::fs::rename(&manifest, manifest.with_extension("blockiert")).unwrap();
                    sabotaged = true;
                }
            },
        ) {
            Ok(_) => panic!("erzwungener Quarantäneabschlussfehler wurde verschluckt"),
            Err(error) => error,
        };

        assert!(sabotaged);
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert_eq!(std::fs::read(target.join("datei.txt")).unwrap(), b"neu");
        let entry = &queue.snapshot().entries[0];
        assert_eq!(entry.state, QueueState::Failed);
        assert_eq!(entry.error_code, Some(crate::ErrorCode::NotFound));
        assert_eq!(entry.progress.phase, "failed");
        assert_ne!(entry.progress.phase, "done");
        assert_ne!(entry.progress.phase, "cancelled");
    }

    #[test]
    fn provider_delete_bleibt_nach_wirkung_trotz_abschlussaudit_terminal() {
        for (cancelled, expected_state) in [
            (false, QueueState::Completed),
            (true, QueueState::Cancelled),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let state = temp.path().join("state");
            let queue = OperationQueue::open(state.join("operations-queue.json")).unwrap();
            let queued = queue.enqueue(file_operation("delete-audit")).unwrap();
            queue.claim_next().unwrap().unwrap();
            queue.mark_running(&queued.operation_id).unwrap();
            std::fs::create_dir(state.join("operations-audit.jsonl")).unwrap();
            let context = ProviderAuditContext {
                source_provider: None,
                target_provider: crate::ProviderKind::Sftp,
                execution_class: ProviderAuditExecutionClass::Assured,
                source_removal_best_effort_expected: false,
                target_copy_new_best_effort_expected: false,
                target_replace_best_effort_expected: false,
                source_removal_best_effort_actual: None,
                target_copy_new_best_effort_actual: None,
                target_replace_best_effort_actual: None,
            };

            let error = match finish_provider_delete_queue_entry(
                &queue,
                &queued.operation_id,
                "provider_quarantine",
                Progress::default(),
                &context,
                crate::RemoteDeleteStats {
                    entries: 1,
                    bytes: 7,
                    cancelled,
                    ..crate::RemoteDeleteStats::default()
                },
            ) {
                Ok(_) => panic!("erzwungener Abschlussauditfehler wurde verschluckt"),
                Err(error) => error,
            };

            let entry = queue
                .snapshot()
                .entries
                .into_iter()
                .find(|entry| entry.operation_id == queued.operation_id)
                .unwrap();
            assert_eq!(entry.state, expected_state, "Auditfehler: {error}");
            assert_eq!(entry.progress.files_done, 1);
            assert_eq!(entry.progress.bytes_done, 7);
        }
    }

    #[test]
    fn zwei_konkurrierende_starter_claimen_nur_einmal() {
        let temp = tempfile::tempdir().unwrap();
        let queue = Arc::new(OperationQueue::open(temp.path().join("queue.json")).unwrap());
        queue.enqueue(file_operation("eins")).unwrap();
        let barrier = Arc::new(Barrier::new(3));
        let mut threads = Vec::new();
        for _ in 0..2 {
            let queue = queue.clone();
            let barrier = barrier.clone();
            threads.push(std::thread::spawn(move || {
                barrier.wait();
                queue.claim_next().unwrap().is_some()
            }));
        }
        barrier.wait();
        let claimed = threads
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .filter(|claimed| *claimed)
            .count();
        assert_eq!(claimed, 1);
        assert_eq!(queue.snapshot().entries[0].attempts, 1);
    }

    #[test]
    fn zweiter_prozessbesitzer_wird_durch_dateisperre_abgewiesen() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let _owner = OperationQueue::open(&path).unwrap();
        let error = OperationQueue::open(&path).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
    }

    #[test]
    fn letzter_fensterbesitzer_gibt_lock_trotz_gehaltenem_fd_frei() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("operations-queue.json");
        let owner = Arc::new(OperationQueueProcessLock::acquire(&path).unwrap());
        // try_clone hält dieselbe offene Dateibeschreibung wie ein bei fork
        // geerbter FD, ohne fremde Test-FDs in einen Kindprozess mitzunehmen.
        let _inherited = owner.file.try_clone().unwrap();
        let first = OperationQueue::open_with_process_lock(&path, owner.clone()).unwrap();
        let second = OperationQueue::open_with_process_lock(
            temp.path().join("operations-queue-window-2.json"),
            owner.clone(),
        )
        .unwrap();
        drop(owner);
        drop(first);
        assert_eq!(
            OperationQueueProcessLock::acquire(&path)
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::WouldBlock,
        );
        drop(second);
        assert!(
            OperationQueueProcessLock::acquire(&path).is_ok(),
            "Ein geerbter FD darf den beendeten Queuebesitz nicht verlängern",
        );
    }

    #[test]
    fn geerbter_queuebesitzer_gibt_den_elternlock_nicht_frei() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("operations-queue.json");
        let mut inherited = OperationQueueProcessLock::acquire(&path).unwrap();
        let parent_descriptor = inherited.file.try_clone().unwrap();
        // Der duplizierte FD hält den Elternbesitz; die abweichende PID
        // entspricht dem im Kind geerbten Besitzerobjekt.
        inherited.lock_owner ^= 1;
        drop(inherited);
        assert_eq!(
            OperationQueueProcessLock::acquire(&path)
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::WouldBlock,
        );
        drop(parent_descriptor);
        assert!(OperationQueueProcessLock::acquire(&path).is_ok());
    }

    #[test]
    fn mehrere_fensterqueues_teilen_einen_prozessbesitzer() {
        let temp = tempfile::tempdir().unwrap();
        let first_path = temp.path().join("operations-queue.json");
        let second_path = temp.path().join("operations-queue-window-2.json");
        let process_lock = Arc::new(OperationQueueProcessLock::acquire(&first_path).unwrap());

        let first =
            OperationQueue::open_with_process_lock(&first_path, process_lock.clone()).unwrap();
        let second = OperationQueue::open_with_process_lock(&second_path, process_lock).unwrap();
        first.enqueue(file_operation("eins")).unwrap();
        second.enqueue(file_operation("zwei")).unwrap();

        assert_eq!(first.snapshot().entries.len(), 1);
        assert_eq!(second.snapshot().entries.len(), 1);
        assert_ne!(
            first.snapshot().entries[0].operation_id,
            second.snapshot().entries[0].operation_id
        );
        assert_eq!(
            OperationQueue::open(temp.path().join("third.json"))
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn prozessabbruch_wird_als_interrupted_recovered() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let queue = OperationQueue::open(&path).unwrap();
        let entry = queue.enqueue(file_operation("eins")).unwrap();
        queue.claim_next().unwrap().unwrap();
        queue.mark_running(&entry.operation_id).unwrap();
        drop(queue);

        let queue = OperationQueue::open(&path).unwrap();
        let recovered = &queue.snapshot().entries[0];
        assert_eq!(recovered.state, QueueState::Interrupted);
        assert!(recovered
            .error
            .as_deref()
            .unwrap()
            .contains("vorherige Prozess"));
        assert!(queue.claim_next().unwrap().is_none());
        queue.retry(&entry.operation_id).unwrap();
        assert!(queue.claim_next().unwrap().is_some());
    }

    #[test]
    fn plandrift_braucht_explizite_neue_bestaetigung() {
        let temp = tempfile::tempdir().unwrap();
        let queue = OperationQueue::open(temp.path().join("queue.json")).unwrap();
        let options = SyncOptions {
            mode: SyncMode::AddOnly,
            compare: Compare::SizeAndTime,
            metadata: MetadataProfile::Portable,
            mtime_tolerance: 2,
            exclude: Vec::new(),
        };
        let old = SyncPlan::default();
        let mut current = old.clone();
        current.copy_count = 1;
        let entry = queue
            .enqueue(QueueOperation::Sync {
                source: "/tmp/quelle".into(),
                target: "/tmp/ziel".into(),
                sandbox: None,
                options,
                expected_plan: Box::new(old),
            })
            .unwrap();
        queue.claim_next().unwrap().unwrap();
        queue
            .require_confirmation(
                &entry.operation_id,
                QueueAttention::PlanChanged {
                    reason: "Plan geändert".into(),
                    confirmation: "PLAN TEST".into(),
                    current_plan: Box::new(current.clone()),
                },
            )
            .unwrap();
        assert!(queue.claim_next().unwrap().is_none());
        assert!(queue
            .approve_attention(&entry.operation_id, "falsch")
            .is_err());
        queue
            .approve_attention(&entry.operation_id, "PLAN TEST")
            .unwrap();
        let approved = queue.claim_next().unwrap().unwrap();
        match approved.operation {
            QueueOperation::Sync { expected_plan, .. } => assert_eq!(*expected_plan, current),
            _ => panic!("falsche Operation"),
        }
    }

    #[test]
    fn provider_plandrift_uebernimmt_nur_exakt_bestaetigten_plan() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle");
        let target = root.join("ziel");
        std::fs::create_dir(&source).unwrap();
        std::fs::create_dir(&target).unwrap();
        let queue = OperationQueue::open(root.join("queue.json")).unwrap();
        let current = SyncPlan {
            copy_count: 1,
            ..SyncPlan::default()
        };
        let entry = queue
            .enqueue(QueueOperation::ProviderSync {
                source: local_bidirectional_endpoint(&source),
                target: local_bidirectional_endpoint(&target),
                options: SyncOptions::default(),
                expected_plan: Box::new(SyncPlan::default()),
            })
            .unwrap();
        queue.claim_next().unwrap().unwrap();
        queue
            .require_confirmation(
                &entry.operation_id,
                QueueAttention::PlanChanged {
                    reason: "Provider-Plan geändert".into(),
                    confirmation: "PLAN PROVIDER".into(),
                    current_plan: Box::new(current.clone()),
                },
            )
            .unwrap();
        assert!(queue
            .approve_attention(&entry.operation_id, "falsch")
            .is_err());
        queue
            .approve_attention(&entry.operation_id, "PLAN PROVIDER")
            .unwrap();
        let approved = queue.claim_next().unwrap().unwrap();
        let QueueOperation::ProviderSync { expected_plan, .. } = approved.operation else {
            panic!("falsche Operation");
        };
        assert_eq!(*expected_plan, current);
    }

    #[test]
    fn abbruch_und_fehler_stoppen_nur_nach_konfiguration() {
        let temp = tempfile::tempdir().unwrap();
        let queue = OperationQueue::open(temp.path().join("queue.json")).unwrap();
        let first = queue.enqueue(file_operation("eins")).unwrap();
        queue.enqueue(file_operation("zwei")).unwrap();
        queue.claim_next().unwrap().unwrap();
        queue.mark_running(&first.operation_id).unwrap();
        queue
            .cancel(&first.operation_id, Progress::default())
            .unwrap();
        let second = queue.claim_next().unwrap().unwrap();
        queue.set_stop_on_error(true).unwrap();
        queue.mark_running(&second.operation_id).unwrap();
        queue
            .fail(&second.operation_id, Progress::default(), "Testfehler")
            .unwrap();
        assert!(queue.snapshot().paused);
        assert_eq!(queue.snapshot().entries[1].state, QueueState::Failed);
    }

    #[test]
    fn attention_wirkung_verweigert_veralteten_plan_trotz_gleicher_phrase() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let queue = OperationQueue::open(&path).unwrap();
        let entry = queue
            .enqueue(QueueOperation::Sync {
                source: "/tmp/quelle".into(),
                target: "/tmp/ziel".into(),
                sandbox: None,
                options: SyncOptions::default(),
                expected_plan: Box::default(),
            })
            .unwrap();
        queue.claim_next().unwrap().unwrap();
        let expected = QueueAttention::PlanChanged {
            reason: "Neuer Plan".into(),
            confirmation: "gleiche-backendphrase".into(),
            current_plan: Box::default(),
        };
        queue
            .require_confirmation(&entry.operation_id, expected.clone())
            .unwrap();
        let mut fresh = expected.clone();
        if let QueueAttention::PlanChanged { current_plan, .. } = &mut fresh {
            current_plan.comparison.categories.additions = 7;
        }
        queue
            .update(&entry.operation_id, |entry| {
                entry.attention = Some(fresh.clone());
                Ok(())
            })
            .unwrap();
        let before = queue.snapshot();
        assert_eq!(
            crate::error_code(
                &queue
                    .approve_attention_effects(&entry.operation_id, &expected, true)
                    .unwrap_err()
            ),
            crate::ErrorCode::PlanDrift
        );
        assert_eq!(queue.snapshot(), before);
        assert_eq!(
            crate::error_code(
                &queue
                    .approve_attention_effects(&entry.operation_id, &fresh, false)
                    .unwrap_err()
            ),
            crate::ErrorCode::ConfirmationMismatch
        );
        assert_eq!(queue.snapshot(), before);
        queue
            .approve_attention_effects(&entry.operation_id, &fresh, true)
            .unwrap();
        let approved = queue.snapshot();
        assert_eq!(approved.entries[0].state, QueueState::Pending);
        let QueueOperation::Sync { expected_plan, .. } = &approved.entries[0].operation else {
            panic!("Sync fehlt");
        };
        assert_eq!(expected_plan.comparison.categories.additions, 7);
        drop(queue);
        assert_eq!(OperationQueue::open(path).unwrap().snapshot(), approved);
    }

    #[test]
    fn attention_wirkung_verlangt_den_angezeigten_konfliktinhalt() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let target = root.join("ziel");
        std::fs::create_dir(&target).unwrap();
        let file = target.join("datei");
        std::fs::write(&file, b"urspruenglicher Inhalt").unwrap();
        let conflicts = vec![file.to_string_lossy().into_owned()];
        let proofs = capture_file_conflict_proofs(&LocalVfs::new(), &conflicts).unwrap();
        let queue = OperationQueue::open(root.join("queue.json")).unwrap();
        let entry = queue
            .enqueue(QueueOperation::File {
                kind: FileQueueKind::Copy,
                items: vec![root.join("datei").to_string_lossy().into_owned()],
                destination: target.to_string_lossy().into_owned(),
                overwrite: true,
                expected_conflicts: Vec::new(),
                expected_conflict_proofs: Vec::new(),
                keep_both_targets: Vec::new(),
                local_replace_best_effort_expected: Some(false),
                local_copy_new_best_effort_expected: None,
            })
            .unwrap();
        queue.claim_next().unwrap().unwrap();
        let actual = QueueAttention::ConflictsChanged {
            reason: "Ein Ziel wird ersetzt".into(),
            confirmation: "opaque".into(),
            current_conflicts: conflicts.clone(),
            current_conflict_proofs: proofs.clone(),
        };
        queue
            .require_confirmation(&entry.operation_id, actual.clone())
            .unwrap();
        let mut stale = actual.clone();
        if let QueueAttention::ConflictsChanged {
            current_conflict_proofs,
            ..
        } = &mut stale
        {
            current_conflict_proofs[0].content_hash = Some([9; 32]);
        }
        assert!(queue
            .approve_attention_effects(&entry.operation_id, &stale, true)
            .is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"urspruenglicher Inhalt");
        queue
            .approve_attention_effects(&entry.operation_id, &actual, true)
            .unwrap();
        let QueueOperation::File {
            expected_conflicts,
            expected_conflict_proofs,
            ..
        } = &queue.snapshot().entries[0].operation
        else {
            panic!("Dateiauftrag fehlt");
        };
        assert_eq!(expected_conflicts, &conflicts);
        assert_eq!(expected_conflict_proofs, &proofs);
    }

    #[test]
    fn smb_namensgruppen_queue_beleg_bleibt_nach_neustart_gebunden() {
        let area = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(area.path()).unwrap();
        let source_root = root.join("quelle");
        let target_root = root.join("zielattrappe");
        std::fs::create_dir(&source_root).unwrap();
        std::fs::create_dir(&target_root).unwrap();
        for name in ["a", "A", "good"] {
            std::fs::write(source_root.join(name), name).unwrap();
        }
        let items = ["a", "A", "good"].map(|name| source_root.join(name));
        let source = ProviderEndpoint::local(&source_root).unwrap();
        let target =
            ProviderEndpoint::test_remote_local(crate::ProviderKind::Smb, &target_root).unwrap();
        let tree = source
            .interactive_file_contexts(&target, &items, false, false, &Cancel::new())
            .unwrap()
            .source_vfs
            .interactive_source_tree()
            .unwrap()
            .unwrap();
        assert_eq!((tree.files, tree.omitted.len()), (1, 2));
        let QueueOperation::SmbSync { connection, .. } = smb_operation() else {
            panic!("SMB-Testkonfiguration fehlt");
        };
        let operation = QueueOperation::ProviderFile {
            kind: FileQueueKind::Copy,
            source: local_bidirectional_endpoint(&source_root),
            target: Box::new(BidirectionalQueueEndpoint::Smb {
                connection,
                root: "/ziel".into(),
            }),
            items: items
                .iter()
                .map(|path| path.to_str().unwrap().into())
                .collect(),
            destination: "/ziel".into(),
            overwrite: false,
            expected_conflicts: Vec::new(),
            expected_conflict_proofs: Vec::new(),
            keep_both_targets: Vec::new(),
            source_tree_expected: Some(Box::new(tree.clone())),
            best_effort_commit_expected: None,
            local_copy_new_best_effort_expected: None,
            copy_new_best_effort_expected: Some(false),
            replace_best_effort_expected: Some(false),
            remove_source_best_effort_expected: Some(false),
        };
        let journal = root.join("queue.json");
        let queue = OperationQueue::open(&journal).unwrap();
        let entry = queue.enqueue(operation.clone()).unwrap();
        drop(queue);
        let queue = OperationQueue::open(&journal).unwrap();
        let restored = queue.claim_next().unwrap().unwrap();
        assert_eq!(restored.operation_id, entry.operation_id);
        let QueueOperation::ProviderFile {
            source_tree_expected,
            ..
        } = restored.operation
        else {
            panic!("Providerauftrag fehlt");
        };
        assert_eq!(source_tree_expected.as_deref(), Some(&tree));
        for (kind, overwrite) in [(FileQueueKind::Move, false), (FileQueueKind::Copy, true)] {
            let mut invalid = operation.clone();
            let QueueOperation::ProviderFile {
                kind: actual_kind,
                overwrite: actual_overwrite,
                ..
            } = &mut invalid
            else {
                unreachable!();
            };
            *actual_kind = kind;
            *actual_overwrite = overwrite;
            assert!(validate_operation(&invalid).is_err());
        }
    }

    #[test]
    fn attention_wirkung_bindet_vollstaendigen_baum_und_best_effort_erwartungen() {
        let temp = tempfile::tempdir().unwrap();
        let queue = OperationQueue::open(temp.path().join("queue.json")).unwrap();
        let QueueOperation::SftpSync { connection, .. } = sftp_operation() else {
            panic!("SFTP-Konfiguration fehlt");
        };
        let entry = queue
            .enqueue(QueueOperation::ProviderFile {
                kind: FileQueueKind::Copy,
                source: Box::new(BidirectionalQueueEndpoint::Sftp {
                    connection,
                    root: "/daten".into(),
                }),
                target: Box::new(BidirectionalQueueEndpoint::Local {
                    root: "/tmp/ziel".into(),
                }),
                items: vec!["/daten/ordner".into()],
                destination: "/tmp/ziel".into(),
                overwrite: false,
                expected_conflicts: Vec::new(),
                expected_conflict_proofs: Vec::new(),
                keep_both_targets: Vec::new(),
                source_tree_expected: None,
                best_effort_commit_expected: None,
                local_copy_new_best_effort_expected: None,
                copy_new_best_effort_expected: Some(false),
                replace_best_effort_expected: Some(false),
                remove_source_best_effort_expected: Some(false),
            })
            .unwrap();
        queue.claim_next().unwrap().unwrap();
        let tree = crate::vfs::InteractiveSourceTree {
            digest: "ab".repeat(32),
            entries: 3,
            files: 1,
            directories: 1,
            bytes: 12,
            omitted: vec![crate::vfs::SourceReadOmission {
                path: "/daten/ordner/ausgelassen".into(),
                reason: "Symlink".into(),
            }],
        };
        let actual = QueueAttention::SourceTreeChanged {
            reason: "Auswahl geändert".into(),
            confirmation: "gleiche-phrase".into(),
            current_tree: Some(Box::new(tree.clone())),
        };
        queue
            .require_confirmation(&entry.operation_id, actual.clone())
            .unwrap();
        let mut stale = actual.clone();
        if let QueueAttention::SourceTreeChanged {
            current_tree: Some(tree),
            ..
        } = &mut stale
        {
            tree.omitted[0].reason = "andere Auslassung".into();
        }
        assert!(queue
            .approve_attention_effects(&entry.operation_id, &stale, true)
            .is_err());
        queue
            .approve_attention_effects(&entry.operation_id, &actual, true)
            .unwrap();
        let claimed = queue.claim_next().unwrap().unwrap();
        let QueueOperation::ProviderFile {
            source_tree_expected,
            ..
        } = claimed.operation
        else {
            panic!("Providerauftrag fehlt");
        };
        assert_eq!(source_tree_expected.as_deref(), Some(&tree));
        let downgrade = QueueAttention::BestEffortCommitDowngrade {
            reason: "Schwächere Wirkung".into(),
            confirmation: "opaque".into(),
            copy_new_best_effort: true,
            replace_best_effort: false,
            remove_source_best_effort: true,
        };
        queue
            .require_confirmation(&entry.operation_id, downgrade.clone())
            .unwrap();
        queue
            .approve_attention_effects(&entry.operation_id, &downgrade, true)
            .unwrap();
        let QueueOperation::ProviderFile {
            copy_new_best_effort_expected,
            remove_source_best_effort_expected,
            ..
        } = &queue.snapshot().entries[0].operation
        else {
            panic!("Providerauftrag fehlt");
        };
        assert_eq!(*copy_new_best_effort_expected, Some(true));
        assert_eq!(*remove_source_best_effort_expected, Some(true));
    }

    #[test]
    fn attention_wirkung_bindet_lokalen_root_und_umgeht_keinen_ram_oder_recoverystatus() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let queue = OperationQueue::open(root.join("queue.json")).unwrap();
        let entry = queue.enqueue(file_operation("datei")).unwrap();
        queue.claim_next().unwrap().unwrap();
        let identity = LocalVfs::new().local_root_identity(&root).unwrap();
        let actual = QueueAttention::LocalFileCommit {
            reason: "Best Effort".into(),
            confirmation: "opaque".into(),
            target_identity: identity.clone(),
        };
        queue
            .require_confirmation(&entry.operation_id, actual.clone())
            .unwrap();
        let mut stale = actual.clone();
        if let QueueAttention::LocalFileCommit {
            target_identity, ..
        } = &mut stale
        {
            target_identity.inode += 1;
        }
        assert!(queue
            .approve_attention_effects(&entry.operation_id, &stale, true)
            .is_err());
        queue
            .approve_attention_effects(&entry.operation_id, &actual, true)
            .unwrap();
        let claimed = queue.claim_next().unwrap().unwrap();
        let QueueOperation::File {
            local_copy_new_best_effort_expected,
            ..
        } = claimed.operation
        else {
            panic!("Dateiauftrag fehlt");
        };
        assert_eq!(
            local_copy_new_best_effort_expected.as_deref(),
            Some(&identity)
        );
        let remote = QueueAttention::RemoteRun {
            reason: "RAM-Permit nötig".into(),
            confirmation: "opaque".into(),
        };
        queue
            .require_confirmation(&entry.operation_id, remote.clone())
            .unwrap();
        let before = queue.snapshot();
        assert!(queue
            .approve_attention_effects(&entry.operation_id, &remote, true)
            .is_err());
        assert_eq!(queue.snapshot(), before);
        queue
            .update(&entry.operation_id, |entry| {
                entry.attention = Some(QueueAttention::Manual {
                    reason: "Recovery nötig".into(),
                    confirmation: "opaque".into(),
                });
                entry.error_code = Some(crate::ErrorCode::OutcomeUnclear);
                Ok(())
            })
            .unwrap();
        let before = queue.snapshot();
        assert!(queue
            .approve_attention_effects(
                &entry.operation_id,
                before.entries[0].attention.as_ref().unwrap(),
                true
            )
            .is_err());
        assert_eq!(queue.snapshot(), before);
    }

    #[test]
    fn neue_kollision_braucht_laufbezogene_phrase() {
        let temp = tempfile::tempdir().unwrap();
        let queue = OperationQueue::open(temp.path().join("queue.json")).unwrap();
        let entry = queue
            .enqueue(QueueOperation::File {
                kind: FileQueueKind::Copy,
                items: vec!["/tmp/neu".into()],
                destination: "/tmp/ziel".into(),
                overwrite: true,
                expected_conflicts: Vec::new(),
                keep_both_targets: Vec::new(),
                expected_conflict_proofs: Vec::new(),
                local_replace_best_effort_expected: Some(false),
                local_copy_new_best_effort_expected: None,
            })
            .unwrap();
        queue.claim_next().unwrap().unwrap();
        queue
            .require_confirmation(
                &entry.operation_id,
                QueueAttention::ConflictsChanged {
                    reason: "Neue Kollision".into(),
                    confirmation: "KONFLIKTE TEST 1".into(),
                    current_conflicts: vec!["/tmp/ziel/neu".into()],
                    current_conflict_proofs: Vec::new(),
                },
            )
            .unwrap();
        assert!(queue.approve_attention(&entry.operation_id, "ja").is_err());
        queue
            .approve_attention(&entry.operation_id, "KONFLIKTE TEST 1")
            .unwrap();
        let approved = queue.claim_next().unwrap().unwrap();
        match approved.operation {
            QueueOperation::File {
                expected_conflicts, ..
            } => assert_eq!(expected_conflicts, vec!["/tmp/ziel/neu"]),
            _ => panic!("falsche Operation"),
        }
    }

    #[test]
    fn verschwundene_kollision_setzt_lokale_best_effort_erwartung_zurueck() {
        let temp = tempfile::tempdir().unwrap();
        let queue = OperationQueue::open(temp.path().join("queue.json")).unwrap();
        let entry = queue
            .enqueue(QueueOperation::File {
                kind: FileQueueKind::Copy,
                items: vec!["/tmp/quelle.txt".into()],
                destination: "/tmp/ziel".into(),
                overwrite: true,
                expected_conflicts: vec!["/tmp/ziel/quelle.txt".into()],
                keep_both_targets: Vec::new(),
                expected_conflict_proofs: Vec::new(),
                local_replace_best_effort_expected: Some(true),
                local_copy_new_best_effort_expected: None,
            })
            .unwrap();
        queue.claim_next().unwrap().unwrap();
        queue
            .require_confirmation(
                &entry.operation_id,
                QueueAttention::ConflictsChanged {
                    reason: "Konflikt ist verschwunden".into(),
                    confirmation: "KONFLIKTE LEER".into(),
                    current_conflicts: Vec::new(),
                    current_conflict_proofs: Vec::new(),
                },
            )
            .unwrap();
        queue
            .approve_attention(&entry.operation_id, "KONFLIKTE LEER")
            .unwrap();

        let approved = queue.claim_next().unwrap().unwrap();
        assert!(matches!(
            approved.operation,
            QueueOperation::File {
                expected_conflicts,
                local_replace_best_effort_expected: Some(false),
                local_copy_new_best_effort_expected: None,
                ..
            } if expected_conflicts.is_empty()
        ));
    }

    #[test]
    fn tempdatei_ohne_persistierten_besitzbeleg_bleibt_unangetastet() {
        let temp = tempfile::tempdir().unwrap();
        let stale = temp.path().join(".operations-queue-alt.tmp");
        std::fs::write(&stale, b"abgebrochen").unwrap();
        let _queue = OperationQueue::open(temp.path().join("queue.json")).unwrap();
        assert_eq!(std::fs::read(stale).unwrap(), b"abgebrochen");
    }

    /// Alle Fensterqueues teilen Ordner und Temppräfix. Eine zweite Queue darf
    /// deshalb keine Temp-Datei mehr anfassen: Sie kann die gerade geschriebene
    /// Datei eines aktiven Fensters sein, und deren Rename schlüge dann fehl.
    #[test]
    fn zweite_fensterqueue_entfernt_keine_aktive_tempdatei() {
        let temp = tempfile::tempdir().unwrap();
        let first_path = temp.path().join("operations-queue.json");
        let process_lock = Arc::new(OperationQueueProcessLock::acquire(&first_path).unwrap());
        let _first =
            OperationQueue::open_with_process_lock(first_path, process_lock.clone()).unwrap();

        // Steht für die halbfertige Journaldatei, die das erste Fenster gerade
        // schreibt — sie entsteht nach dem Erwerb der Prozesssperre.
        let active = temp.path().join(".operations-queue-aktiv.tmp");
        std::fs::write(&active, b"wird-gerade-geschrieben").unwrap();

        let second_path = temp.path().join("operations-queue-window-2.json");
        let _second = OperationQueue::open_with_process_lock(second_path, process_lock).unwrap();

        assert!(
            active.exists(),
            "Das Öffnen einer weiteren Fensterqueue hat eine aktive Temp-Datei entfernt"
        );
    }

    /// Eine Ordnerkopie muss ALLE tatsächlich zu ersetzenden Ziele als Nachweis
    /// mitbringen — auch die tiefer liegenden. Lokal läuft die bestätigte einzelne
    /// Dateiersetzung sichtbar als Best Effort und darf den übrigen Ordnerbestand
    /// nicht beeinträchtigen.
    #[test]
    fn ordnerkopie_bindet_auch_tiefere_zielkonflikte() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle");
        let target = root.join("ziel");
        std::fs::create_dir_all(source.join("ordner")).unwrap();
        std::fs::write(source.join("ordner/tief.txt"), b"neu").unwrap();
        std::fs::write(source.join("ordner/frisch.txt"), b"frisch").unwrap();
        std::fs::create_dir_all(target.join("ordner")).unwrap();
        std::fs::write(target.join("ordner/tief.txt"), b"alt").unwrap();

        let vfs = LocalVfs::new();
        let items = vec![source.join("ordner")];
        let conflicts = find_recursive_conflicts(&vfs, &vfs, &target, &items).unwrap();
        assert_eq!(
            conflicts,
            vec![target
                .join("ordner/tief.txt")
                .to_string_lossy()
                .into_owned()],
            "Zwei gleichnamige Ordner sind kein Konflikt; nur das kollidierende Kind"
        );
        let proofs = capture_file_conflict_proofs(&vfs, &conflicts).unwrap();

        let queue = OperationQueue::open(root.join("state/queue.json")).unwrap();
        queue
            .enqueue(QueueOperation::File {
                kind: FileQueueKind::Copy,
                items: items
                    .iter()
                    .map(|path| path.to_string_lossy().into_owned())
                    .collect(),
                destination: target.to_string_lossy().into_owned(),
                overwrite: true,
                expected_conflicts: conflicts,
                keep_both_targets: Vec::new(),
                expected_conflict_proofs: proofs,
                local_replace_best_effort_expected: Some(true),
                local_copy_new_best_effort_expected: None,
            })
            .unwrap();
        let claimed = queue.claim_next().unwrap().unwrap();
        let result = execute_local_queue_entry(
            &queue,
            claimed,
            &local_execution(),
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap();

        let recovery = std::fs::read_dir(target.join("ordner"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().contains("doppeldecker-fileop-tmp"))
            });
        let snapshot = queue.snapshot();
        let entry = &snapshot.entries[0];
        let QueueExecutionResult::File(stats) = result else {
            panic!("Ordnerkopie lieferte keinen Dateiergebnis-Typ");
        };
        assert!(stats.target_replace_best_effort);
        assert_eq!(entry.state, QueueState::Completed);
        assert!(entry.error.is_none());
        assert!(
            recovery.is_none(),
            "eigene Tempdatei muss nach dem Commit fort sein"
        );
        assert_eq!(
            std::fs::read(target.join("ordner/tief.txt")).unwrap(),
            b"neu",
            "Die bereits sichtbar gewordene neue Datei bleibt unverändert"
        );
        assert_eq!(
            std::fs::read(target.join("ordner/frisch.txt")).unwrap(),
            b"frisch",
            "neue Geschwister werden vollständig ergänzt"
        );
        let records = std::fs::read_to_string(root.join("state/queue-audit.jsonl")).unwrap();
        let completed: serde_json::Value = records
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .find(|record: &serde_json::Value| record["status"] == "completed")
            .expect("lokaler Abschlussaudit fehlt");
        assert_eq!(completed["execution_class"], "best_effort");
        assert_eq!(completed["target_replace_best_effort_expected"], true);
        assert_eq!(completed["target_replace_best_effort_actual"], true);
    }

    /// Die Wartemeldungen sind das Einzige, was der Nutzer von der
    /// Ausführungsklasse sieht. Sie nennen deshalb zuerst die Wirkung, dann den
    /// Grund und die konkrete Providerwirkung. Eine fehlende frische Zustimmung
    /// ist dabei kein Beleg für einen tatsächlich geänderten Server.
    #[test]
    fn wartemeldung_nennt_wirkung_grund_und_providergrenzen() {
        let grenzen = vec![
            "kein exklusives Anlegen".to_owned(),
            "kein atomarer Commit".to_owned(),
        ];

        let beides = best_effort_target_reason(true, true, false, &grenzen);
        assert!(beides.starts_with("Nichts übertragen:"), "{beides}");
        assert!(
            beides.contains("das Anlegen neuer Dateien und das Ersetzen vorhandener"),
            "{beides}"
        );
        assert!(beides.contains("Ausführungsklasse Best Effort"), "{beides}");
        // Die Providergrenzen sagen als Einzige, woran es konkret liegt.
        assert!(
            beides.contains("kein exklusives Anlegen; kein atomarer Commit"),
            "{beides}"
        );

        // Ist nur eine Wirkung betroffen, nennt der Text auch nur diese.
        // Die angehängten Providergrenzen bleiben außen vor: Sie sind Servertext und
        // können jedes Wort enthalten, auch das der anderen Wirkung.
        let wirkungssatz = |text: &str| {
            text.split("Grenzen des Ziels:")
                .next()
                .unwrap_or_default()
                .to_owned()
        };
        let nur_anlegen = wirkungssatz(&best_effort_target_reason(true, false, false, &grenzen));
        assert!(
            nur_anlegen.contains("das Anlegen neuer Dateien"),
            "{nur_anlegen}"
        );
        assert!(!nur_anlegen.contains("Ersetzen"), "{nur_anlegen}");

        let nur_ersetzen = wirkungssatz(&best_effort_target_reason(false, true, false, &grenzen));
        assert!(
            nur_ersetzen.contains("das Ersetzen vorhandener Dateien"),
            "{nur_ersetzen}"
        );
        assert!(!nur_ersetzen.contains("Anlegen"), "{nur_ersetzen}");
        let frisch = best_effort_target_reason(true, false, true, &grenzen);
        assert!(
            frisch.contains("fehlt eine aktuelle Bestätigung"),
            "{frisch}"
        );
        assert!(!frisch.contains("nicht mehr so"), "{frisch}");
    }

    #[test]
    fn lokale_best_effort_ersetzung_braucht_persistierte_bestaetigung() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle.txt");
        let target = root.join("ziel");
        let conflict = target.join("quelle.txt");
        std::fs::write(&source, b"neu").unwrap();
        std::fs::create_dir(&target).unwrap();
        std::fs::write(&conflict, b"alt").unwrap();
        let proofs = capture_file_conflict_proofs(
            &LocalVfs::new(),
            &[conflict.to_string_lossy().into_owned()],
        )
        .unwrap();
        let queue = OperationQueue::open(root.join("state/queue.json")).unwrap();
        let entry = queue
            .enqueue(QueueOperation::File {
                kind: FileQueueKind::Copy,
                items: vec![source.to_string_lossy().into_owned()],
                destination: target.to_string_lossy().into_owned(),
                overwrite: true,
                expected_conflicts: vec![conflict.to_string_lossy().into_owned()],
                keep_both_targets: Vec::new(),
                expected_conflict_proofs: proofs,
                local_replace_best_effort_expected: None,
                local_copy_new_best_effort_expected: None,
            })
            .unwrap();

        let first = execute_local_queue_entry(
            &queue,
            queue.claim_next().unwrap().unwrap(),
            &local_execution(),
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap();
        assert!(matches!(
            first,
            QueueExecutionResult::AwaitingConfirmation { .. }
        ));
        assert_eq!(std::fs::read(&conflict).unwrap(), b"alt");
        let phrase = match queue.snapshot().entries[0].attention.as_ref().unwrap() {
            QueueAttention::BestEffortCommitDowngrade {
                confirmation,
                reason,
                ..
            } => {
                // Der Text steht so im Fehlerbalken und im Queue-Eintrag: Wirkung
                // zuerst, Fachwort nur als Zusatz in Klammern.
                assert!(reason.starts_with("Nichts überschrieben:"), "{reason}");
                assert!(reason.contains("Ausführungsklasse Best Effort"), "{reason}");
                confirmation.clone()
            }
            _ => panic!("falscher Attention-Typ"),
        };
        queue
            .approve_attention(&entry.operation_id, &phrase)
            .unwrap();
        let approved = queue.claim_next().unwrap().unwrap();
        assert!(matches!(
            approved.operation,
            QueueOperation::File {
                local_replace_best_effort_expected: Some(true),
                local_copy_new_best_effort_expected: None,
                ..
            }
        ));
    }
