    fn normal_sync_fixture() -> (
        tempfile::TempDir,
        OperationQueue,
        QueueEntry,
        crate::PreparedLocalSyncRun,
    ) {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("quelle");
        let target = temp.path().join("ziel");
        std::fs::create_dir(&source).unwrap();
        std::fs::create_dir(&target).unwrap();
        for name in ["a.txt", "b.txt", "c.txt"] {
            std::fs::write(source.join(name), name).unwrap();
        }
        let source = std::fs::canonicalize(source).unwrap();
        let target = std::fs::canonicalize(target).unwrap();
        let options = SyncOptions {
            compare: Compare::ContentHash,
            ..Default::default()
        };
        let queue = OperationQueue::open(temp.path().join("state/queue.json")).unwrap();
        let prepared = crate::prepare_local_sync_run_for_queue(
            &queue,
            &source,
            &target,
            options.clone(),
            None,
        )
        .unwrap();
        let entry = queue
            .enqueue(QueueOperation::LocalSync {
                execution_hint: prepared.preview().local_execution.clone(),
                source: source.to_str().unwrap().into(),
                target: target.to_str().unwrap().into(),
                sandbox: None,
                options,
                expected_plan: Box::new(prepared.preview().plan.clone()),
            })
            .unwrap();
        (temp, queue, entry, prepared)
    }

    #[test]
    fn unterbrochener_journalzugriff_verhindert_neue_wirkungen() {
        let area = tempfile::tempdir().unwrap();
        let queue = OperationQueue::open(area.path().join("queue.json")).unwrap();
        let entry = queue.enqueue(file_operation("probe")).unwrap();
        assert!(queue.has_runnable());
        let before = queue.snapshot();
        let persisted = std::fs::read(&queue.path).unwrap();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _: io::Result<()> =
                queue.transact_using(|_| panic!("unterbrochener Journalzugriff"), |_, _| Ok(()));
        }));
        assert!(result.is_err());
        let owner_error = queue.ftps_owner(None).err().unwrap();
        assert_eq!(
            crate::error_code(&owner_error),
            crate::ErrorCode::OutcomeUnclear
        );
        let checkpoint_error = queue
            .checkpoint_file_dacl(&entry.operation_id, &[], false)
            .unwrap_err();
        assert_eq!(
            crate::error_code(&checkpoint_error),
            crate::ErrorCode::OutcomeUnclear
        );
        assert_eq!(queue.snapshot().revision, before.revision);
        assert_eq!(queue.snapshot().entries[0].operation_id, entry.operation_id);
        assert!(!queue.has_runnable());
        assert_eq!(
            crate::error_code(&queue.set_paused(true).unwrap_err()),
            crate::ErrorCode::OutcomeUnclear
        );
        assert_eq!(std::fs::read(&queue.path).unwrap(), persisted);
    }

    #[test]
    fn queue_schreibt_nach_ordnertausch_nicht_in_den_fremden_configbaum() {
        let area = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(area.path()).unwrap();
        let config = root.join("config");
        std::fs::create_dir(&config).unwrap();
        let queue = OperationQueue::open(config.join("queue.json")).unwrap();
        let original = std::fs::read(config.join("queue.json")).unwrap();
        std::fs::rename(&config, root.join("old-config")).unwrap();
        std::fs::create_dir(&config).unwrap();
        std::fs::write(config.join("foreign.txt"), b"behalten").unwrap();
        let result = queue.enqueue(file_operation("root-swap"));
        assert!(
            result.is_err(),
            "Queue schrieb ohne ihre ursprüngliche Ordnerbindung"
        );
        assert_eq!(
            std::fs::read(config.join("foreign.txt")).unwrap(),
            b"behalten"
        );
        assert_eq!(std::fs::read_dir(&config).unwrap().count(), 1);
        assert_eq!(
            std::fs::read(root.join("old-config/queue.json")).unwrap(),
            original
        );
        assert!(queue.snapshot().entries.is_empty());
    }

    #[test]
    fn neuer_queueordner_ist_auch_bei_offener_umask_privat() {
        use std::os::unix::fs::PermissionsExt;
        const MARKER: &str = "DOPPELDECKER_PRIVATE_QUEUE_CHILD";
        if let Some(area) = std::env::var_os(MARKER) {
            let area = PathBuf::from(area);
            assert_eq!(
                std::fs::read(area.join("marker")).unwrap(),
                b"AP16 private queue"
            );
            // SAFETY: umask nimmt eine gültige Maske. Nur dieses Testkind ändert seine Prozessmaske.
            unsafe {
                libc::umask(0);
            }
            let root = area.join("new/config");
            let queue = OperationQueue::open(root.join("queue.json")).unwrap();
            assert_eq!(
                std::fs::metadata(&root).unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert!(queue._process_lock.root.has_exclusive_namespace().unwrap());
            return;
        }
        let fixture = tempfile::tempdir().unwrap();
        std::fs::write(fixture.path().join("marker"), b"AP16 private queue").unwrap();
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "queue::tests::neuer_queueordner_ist_auch_bei_offener_umask_privat",
                "--test-threads=1",
            ])
            .env(MARKER, fixture.path())
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stdout)
        );
    }

    #[test]
    fn normal_sync_crash_child() {
        let Ok(root) = std::env::var("DOPPELDECKER_NORMAL_SYNC_CRASH_ROOT") else {
            return;
        };
        let root = PathBuf::from(root);
        assert_eq!(std::fs::read(root.join("crash-marker")).unwrap(), b"AP03");
        let queue = OperationQueue::open(root.join("state/queue.json")).unwrap();
        let entry = queue.claim_next().unwrap().unwrap();
        let prepared = prepare_local_sync_queue_entry(&queue, &entry, None).unwrap();
        queue
            .approve_local_sync_preparation(&entry.operation_id, &prepared)
            .unwrap();
        let entry = queue.claim_next().unwrap().unwrap();
        execute_prepared_local_sync_queue_entry(
            &queue,
            &entry,
            prepared,
            false,
            &root.join("audit.jsonl"),
            &Cancel::new(),
            &mut |progress| {
                if progress.bytes_done > 0 {
                    // Ohne Destruktoren abbrechen, solange die erste Datei noch im
                    // privaten Staging liegt und kein Zielcommit stattgefunden hat.
                    std::process::exit(91);
                }
            },
        )
        .unwrap();
        panic!("Der Crashpunkt wurde nicht erreicht");
    }

    #[test]
    fn normaler_sync_prozessabbruch_ordnet_staging_der_fensterqueue_zu() {
        use std::os::unix::fs::PermissionsExt;

        let (temp, queue, entry, prepared) = normal_sync_fixture();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        std::fs::write(temp.path().join("crash-marker"), b"AP03").unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        crate::local_fs::write_acl_exact(&root, None).unwrap();
        crate::local_fs::write_acl_exact(&root.join("state"), None).unwrap();
        std::fs::set_permissions(root.join("state"), std::fs::Permissions::from_mode(0o700))
            .unwrap();
        assert!(crate::local_fs::RootHandle::open_nofollow(&root)
            .unwrap()
            .is_private()
            .unwrap());
        assert!(
            crate::local_fs::RootHandle::open_nofollow(&root.join("state"))
                .unwrap()
                .has_exclusive_namespace()
                .unwrap()
        );
        std::fs::set_permissions(
            temp.path().join("ziel"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        drop(prepared);
        let path = queue.path.clone();
        drop(queue);
        let executable = std::env::current_exe().unwrap();
        let child = "queue::tests::normal_sync_crash_child";
        let listed = std::process::Command::new(&executable)
            .args(["--list", "--exact", child])
            .output()
            .unwrap();
        assert!(listed.status.success());
        assert_eq!(
            String::from_utf8(listed.stdout)
                .unwrap()
                .lines()
                .filter(|line| *line == format!("{child}: test"))
                .count(),
            1
        );
        let status = std::process::Command::new(executable)
            .args(["--exact", child, "--nocapture"])
            .env("DOPPELDECKER_NORMAL_SYNC_CRASH_ROOT", &root)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(91));
        let reopened = OperationQueue::open(path).unwrap();
        let snapshot = reopened.snapshot();
        let recovered = &snapshot.entries[0];
        assert_eq!(recovered.operation_id, entry.operation_id);
        assert_eq!(recovered.state, QueueState::Interrupted);
        assert_eq!(recovered.error_code, Some(crate::ErrorCode::OutcomeUnclear));
        assert_eq!(recovered.temp_recovery_paths.len(), 1);
        assert!(Path::new(&recovered.temp_recovery_paths[0]).is_file());
        assert_eq!(
            std::fs::read_dir(temp.path().join("ziel")).unwrap().count(),
            0
        );
        assert_eq!(
            std::fs::read_dir(temp.path().join("quelle"))
                .unwrap()
                .count(),
            3
        );
        assert!(reopened.claim_next().unwrap().is_none());
    }

    #[test]
    fn normaler_sync_queue_abbruch_bilanziert_teilwirkung_und_reopen() {
        let (temp, queue, entry, prepared) = normal_sync_fixture();
        let claimed = queue.claim_next().unwrap().unwrap();
        let cancel = Cancel::new();
        let callback_cancel = cancel.clone();
        let result = execute_prepared_local_sync_queue_entry(
            &queue,
            &claimed,
            prepared,
            false,
            &temp.path().join("audit.jsonl"),
            &cancel,
            &mut |progress| {
                if progress.files_done >= 1 {
                    callback_cancel.cancel();
                }
            },
        )
        .unwrap();
        let QueueExecutionResult::Sync(stats) = result else {
            panic!("Falscher Abschluss")
        };
        assert!(stats.cancelled);
        assert!(!stats.dry_run);
        assert!(stats.files_copied >= 1 && stats.files_copied < 3);
        assert_eq!(
            std::fs::read_dir(temp.path().join("quelle"))
                .unwrap()
                .count(),
            3
        );
        assert_eq!(queue.snapshot().entries[0].state, QueueState::Cancelled);
        let path = queue.path.clone();
        drop(queue);
        let reopened = OperationQueue::open(path).unwrap();
        assert_eq!(
            reopened.snapshot().entries[0].operation_id,
            entry.operation_id
        );
        assert_eq!(reopened.snapshot().entries[0].state, QueueState::Cancelled);
        assert_eq!(
            reopened.snapshot().entries[0].progress.files_done,
            stats.files_copied
        );
        assert!(reopened.claim_next().unwrap().is_none());
    }

    #[test]
    fn normaler_sync_queue_abbruch_vor_wirkung_laesst_alle_dateien_unberuehrt() {
        let (temp, queue, entry, prepared) = normal_sync_fixture();
        let claimed = queue.claim_next().unwrap().unwrap();
        let cancel = Cancel::new();
        cancel.cancel();
        let result = execute_prepared_local_sync_queue_entry(
            &queue,
            &claimed,
            prepared,
            false,
            &temp.path().join("audit.jsonl"),
            &cancel,
            &mut |_| {},
        )
        .unwrap();
        let QueueExecutionResult::Sync(stats) = result else {
            panic!("Falscher Abschluss")
        };
        assert!(stats.cancelled);
        assert_eq!(stats.files_copied, 0);
        assert_eq!(
            std::fs::read_dir(temp.path().join("ziel")).unwrap().count(),
            0
        );
        for name in ["a.txt", "b.txt", "c.txt"] {
            assert_eq!(
                std::fs::read(temp.path().join("quelle").join(name)).unwrap(),
                name.as_bytes()
            );
        }
        assert_eq!(queue.snapshot().entries[0].operation_id, entry.operation_id);
        assert_eq!(queue.snapshot().entries[0].state, QueueState::Cancelled);
    }

    #[test]
    fn normaler_sync_queue_neustart_verlangt_frische_wirkungsbestaetigung() {
        let (temp, queue, entry, prepared) = normal_sync_fixture();
        drop(prepared);
        let path = queue.path.clone();
        drop(queue);
        let queue = OperationQueue::open(path).unwrap();
        let claimed = queue.claim_next().unwrap().unwrap();
        let prepared = prepare_local_sync_queue_entry(&queue, &claimed, None).unwrap();
        assert_eq!(
            queue.snapshot().entries[0].state,
            QueueState::AwaitingConfirmation
        );
        assert_eq!(
            std::fs::read_dir(temp.path().join("ziel")).unwrap().count(),
            0
        );
        let phrase = prepared.preview().confirmation_phrase.clone();
        assert!(queue
            .approve_attention(&entry.operation_id, &phrase)
            .is_err());
        queue
            .approve_local_sync_preparation(&entry.operation_id, &prepared)
            .unwrap();
        let claimed = queue.claim_next().unwrap().unwrap();
        execute_prepared_local_sync_queue_entry(
            &queue,
            &claimed,
            prepared,
            false,
            &temp.path().join("audit.jsonl"),
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(queue.snapshot().entries[0].state, QueueState::Completed);
        assert_eq!(
            std::fs::read_dir(temp.path().join("ziel")).unwrap().count(),
            3
        );
    }

    #[test]
    fn normaler_sync_wartende_zustimmung_wird_nach_neustart_lokal_erklaert() {
        let (temp, queue, entry, prepared) = normal_sync_fixture();
        drop(prepared);
        let claimed = queue.claim_next().unwrap().unwrap();
        let prepared = prepare_local_sync_queue_entry(&queue, &claimed, None).unwrap();
        assert_eq!(
            queue.snapshot().entries[0].state,
            QueueState::AwaitingConfirmation
        );
        drop(prepared);
        let path = queue.path.clone();
        drop(queue);
        let reopened = OperationQueue::open(path).unwrap();
        let snapshot = reopened.snapshot();
        let interrupted = &snapshot.entries[0];
        assert_eq!(interrupted.state, QueueState::Interrupted);
        assert_eq!(interrupted.error_code, Some(crate::ErrorCode::Interrupted));
        assert!(interrupted
            .error
            .as_deref()
            .unwrap()
            .starts_with("Lokale Sync-Vorbereitung"));
        assert!(interrupted.attention.is_none());
        assert!(reopened.claim_next().unwrap().is_none());
        assert_eq!(
            std::fs::read_dir(temp.path().join("ziel")).unwrap().count(),
            0
        );
        reopened.retry(&entry.operation_id).unwrap();
        let claimed = reopened.claim_next().unwrap().unwrap();
        let _prepared = prepare_local_sync_queue_entry(&reopened, &claimed, None).unwrap();
        assert_eq!(
            reopened.snapshot().entries[0].state,
            QueueState::AwaitingConfirmation
        );
        assert_eq!(
            std::fs::read_dir(temp.path().join("ziel")).unwrap().count(),
            0
        );
    }

    #[test]
    fn normaler_sync_queue_spaete_kollision_und_verwerfen_lassen_originale_intakt() {
        let (temp, queue, entry, prepared) = normal_sync_fixture();
        let claimed = queue.claim_next().unwrap().unwrap();
        std::fs::write(temp.path().join("ziel/a.txt"), b"fremd").unwrap();
        let error = execute_prepared_local_sync_queue_entry(
            &queue,
            &claimed,
            prepared,
            false,
            &temp.path().join("audit.jsonl"),
            &Cancel::new(),
            &mut |_| {},
        )
        .err()
        .unwrap();
        assert_eq!(crate::error_code(&error), crate::ErrorCode::PlanDrift);
        assert_eq!(
            std::fs::read(temp.path().join("ziel/a.txt")).unwrap(),
            b"fremd"
        );
        queue
            .fail_coded(&entry.operation_id, Progress::default(), &error)
            .unwrap();
        queue.set_paused(false).unwrap();
        queue.retry(&entry.operation_id).unwrap();
        let claimed = queue.claim_next().unwrap().unwrap();
        let _prepared = prepare_local_sync_queue_entry(&queue, &claimed, None).unwrap();
        queue.discard_attention(&entry.operation_id).unwrap();
        assert_eq!(queue.snapshot().entries[0].state, QueueState::Cancelled);
        assert_eq!(
            std::fs::read_dir(temp.path().join("ziel")).unwrap().count(),
            1
        );
    }

    #[test]
    fn normaler_sync_kollision_nach_teilcommit_erhaelt_fremde_datei_und_bilanz() {
        let (temp, queue, entry, prepared) = normal_sync_fixture();
        let claimed = queue.claim_next().unwrap().unwrap();
        let mut injected = false;
        let error = execute_prepared_local_sync_queue_entry(
            &queue,
            &claimed,
            prepared,
            false,
            &temp.path().join("audit.jsonl"),
            &Cancel::new(),
            &mut |progress| {
                if !injected && progress.files_done == 1 {
                    std::fs::write(temp.path().join("ziel/b.txt"), b"Fremde spate Datei").unwrap();
                    injected = true;
                }
            },
        )
        .err()
        .unwrap();
        assert!(injected);
        assert_eq!(crate::error_code(&error), crate::ErrorCode::PlanDrift);
        assert_eq!(
            std::fs::read(temp.path().join("ziel/a.txt")).unwrap(),
            b"a.txt"
        );
        assert_eq!(
            std::fs::read(temp.path().join("ziel/b.txt")).unwrap(),
            b"Fremde spate Datei"
        );
        assert!(!temp.path().join("ziel/c.txt").exists());
        for name in ["a.txt", "b.txt", "c.txt"] {
            assert_eq!(
                std::fs::read(temp.path().join("quelle").join(name)).unwrap(),
                name.as_bytes()
            );
        }
        let path = queue.path.clone();
        let paths = crate::error::recovery_paths(&error);
        drop(queue);
        let reopened = OperationQueue::open(path).unwrap();
        let snapshot = reopened.snapshot();
        let failed = &snapshot.entries[0];
        assert_eq!(failed.operation_id, entry.operation_id);
        assert_eq!(failed.state, QueueState::Failed);
        assert_eq!(failed.error_code, Some(crate::ErrorCode::PlanDrift));
        assert_eq!(failed.progress.files_done, 1);
        assert_eq!(failed.temp_recovery_paths, paths);
        assert!(reopened.claim_next().unwrap().is_none());
    }

    #[test]
    fn terminaler_fortschritt_wird_nur_im_queueabschluss_persistiert() {
        for phase in ["done", "cancelled"] {
            let progress = Progress {
                phase: phase.into(),
                files_done: 7,
                bytes_done: 11,
                ..Progress::default()
            };
            assert!(
                !should_persist_file_progress(&progress, Duration::from_secs(1)),
                "{phase} darf keinen getrennten, fehleranfälligen Progress-Commit vor complete/cancel auslösen"
            );
        }
    }

    #[derive(Clone, Copy)]
    enum QuarantineRunCreateFailure {
        Unchanged,
        OutcomeUnclear,
    }

    #[derive(Clone, Copy)]
    enum QuarantineParentAttack {
        Base,
        Run,
        BoundParent,
        SourceParent,
    }
