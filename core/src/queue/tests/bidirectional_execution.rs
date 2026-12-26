    #[test]
    fn bidirektionale_queue_persistiert_nur_digests_und_frische_entscheidungen() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let left = root.join("links");
        let right = root.join("rechts");
        std::fs::create_dir(&left).unwrap();
        std::fs::create_dir(&right).unwrap();
        let baseline_path = root.join("state/paar.json");
        let pair_id = PairId([77; 16]);
        let draft =
            crate::bidirectional::prepare_local_bidirectional_with_decisions_bound_for_queue(
                &crate::bidirectional::strict_test_queue(&baseline_path),
                pair_id,
                "Queuepaar",
                &left,
                &right,
                &baseline_path,
                &[],
                None,
            )
            .unwrap();
        let baseline_digest = draft.preview().plan.baseline_digest;
        let plan_digest = draft.preview().plan.plan_digest;
        draft.discard().unwrap();
        drop(draft);

        let queue_path = root.join("state/queue.json");
        let queue = OperationQueue::open(&queue_path).unwrap();
        queue
            .enqueue(QueueOperation::Bidirectional {
                pair_id,
                pair_name: "Queuepaar".into(),
                left: local_bidirectional_endpoint(&left),
                right: local_bidirectional_endpoint(&right),
                baseline_path: baseline_path.to_string_lossy().into_owned(),
                resolutions: Vec::new(),
                expected_baseline_digest: baseline_digest,
                expected_plan_digest: plan_digest,
            })
            .unwrap();
        let persisted = std::fs::read_to_string(&queue_path).unwrap();
        assert!(!persisted.contains("BEIDE Queuepaar"));
        assert!(!persisted.contains("confirmation_phrase"));

        let claimed = queue.claim_next().unwrap().unwrap();
        let BidirectionalQueuePreparation::Ready(prepared) =
            prepare_bidirectional_queue_entry(&queue, claimed, no_secrets()).unwrap()
        else {
            panic!("identischer Queue-Plan wartet unerwartet auf Driftbestätigung");
        };
        let phrase = prepared.preview().confirmation_phrase.clone();
        let result = execute_prepared_bidirectional_queue_entry(
            &queue,
            *prepared,
            &phrase,
            false,
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap();
        let QueueExecutionResult::Bidirectional(stats) = result else {
            panic!("bidirektionaler Queue-Lauf lieferte falschen Ergebnistyp");
        };
        assert_eq!(stats.baseline_generation, 1);
        assert_eq!(queue.snapshot().entries[0].state, QueueState::Completed);
    }

    #[test]
    fn bidirektionaler_lauf_committet_terminalen_fortschritt_nur_mit_dem_abschluss() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let left = root.join("links");
        let right = root.join("rechts");
        std::fs::create_dir(&left).unwrap();
        std::fs::create_dir(&right).unwrap();
        std::fs::write(left.join("datei.txt"), b"vollstaendig").unwrap();
        let baseline_path = root.join("state/paar.json");
        let pair_id = PairId([78; 16]);
        let resolutions = vec![ConflictResolution {
            path: crate::BinaryRelativePath(vec![b"datei.txt".to_vec()]),
            decision: crate::ConflictDecision::KeepLeft,
        }];
        let draft =
            crate::bidirectional::prepare_local_bidirectional_with_decisions_bound_for_queue(
                &crate::bidirectional::strict_test_queue(&baseline_path),
                pair_id,
                "Queuepaar",
                &left,
                &right,
                &baseline_path,
                &resolutions,
                None,
            )
            .unwrap();
        let baseline_digest = draft.preview().plan.baseline_digest;
        let plan_digest = draft.preview().plan.plan_digest;
        draft.discard().unwrap();
        drop(draft);

        let queue = OperationQueue::open(root.join("state/queue.json")).unwrap();
        queue
            .enqueue(QueueOperation::Bidirectional {
                pair_id,
                pair_name: "Queuepaar".into(),
                left: local_bidirectional_endpoint(&left),
                right: local_bidirectional_endpoint(&right),
                baseline_path: baseline_path.to_string_lossy().into_owned(),
                resolutions,
                expected_baseline_digest: baseline_digest,
                expected_plan_digest: plan_digest,
            })
            .unwrap();
        let claimed = queue.claim_next().unwrap().unwrap();
        let BidirectionalQueuePreparation::Ready(prepared) =
            prepare_bidirectional_queue_entry(&queue, claimed, no_secrets()).unwrap()
        else {
            panic!("identischer Queue-Plan wartet unerwartet auf Driftbestätigung");
        };
        let phrase = prepared.preview().confirmation_phrase.clone();
        queue.fail_terminal_progress_update_for_test();

        execute_prepared_bidirectional_queue_entry(
            &queue,
            *prepared,
            &phrase,
            false,
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap();

        let entry = &queue.snapshot().entries[0];
        assert_eq!(entry.state, QueueState::Completed);
        assert_eq!(entry.progress.phase, "done");
        assert_eq!(entry.progress.files_done, 1);
        assert_eq!(queue.terminal_progress_update_attempts_for_test(), 0);
        assert_eq!(
            std::fs::read(right.join("datei.txt")).unwrap(),
            b"vollstaendig"
        );
    }

    #[test]
    fn bidirektionale_queue_erhaelt_reste_bei_erfolg_und_abschlussfehler() {
        use std::collections::BTreeSet;
        use std::os::unix::fs::PermissionsExt;
        for sabotage in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(temp.path()).unwrap();
            std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
            LocalVfs::new().write_acl_exact(&root, None).unwrap();
            let left = root.join("links");
            let right = root.join("rechts");
            std::fs::create_dir(&left).unwrap();
            std::fs::create_dir(&right).unwrap();
            std::fs::write(left.join("a"), vec![7; 262_144]).unwrap();
            std::fs::write(right.join("b"), vec![8; 262_144]).unwrap();
            let baseline_path = root.join("state/paar.json");
            let pair_id = PairId([98; 16]);
            let resolutions = vec![
                ConflictResolution {
                    path: crate::BinaryRelativePath(vec![b"a".to_vec()]),
                    decision: crate::ConflictDecision::KeepLeft,
                },
                ConflictResolution {
                    path: crate::BinaryRelativePath(vec![b"b".to_vec()]),
                    decision: crate::ConflictDecision::KeepRight,
                },
            ];
            let draft =
                crate::bidirectional::prepare_local_bidirectional_with_decisions_bound_for_queue(
                    &crate::bidirectional::strict_test_queue(&baseline_path),
                    pair_id,
                    "Recoverytest",
                    &left,
                    &right,
                    &baseline_path,
                    &resolutions,
                    None,
                )
                .unwrap();
            let baseline_digest = draft.preview().plan.baseline_digest;
            let plan_digest = draft.preview().plan.plan_digest;
            draft.discard().unwrap();
            drop(draft);
            let journal = root.join("state/queue.json");
            let saved = root.join("saved-queue.json");
            let queue = OperationQueue::open(&journal).unwrap();
            queue
                .enqueue(QueueOperation::Bidirectional {
                    pair_id,
                    pair_name: "Recoverytest".into(),
                    left: local_bidirectional_endpoint(&left),
                    right: local_bidirectional_endpoint(&right),
                    baseline_path: baseline_path.to_string_lossy().into_owned(),
                    resolutions,
                    expected_baseline_digest: baseline_digest,
                    expected_plan_digest: plan_digest,
                })
                .unwrap();
            let claimed = queue.claim_next().unwrap().unwrap();
            let BidirectionalQueuePreparation::Ready(prepared) =
                prepare_bidirectional_queue_entry(&queue, claimed, no_secrets()).unwrap()
            else {
                panic!("Testplan muss ausführbar sein");
            };
            let phrase = prepared.preview().confirmation_phrase.clone();
            let mut finished = 0;
            let result = execute_prepared_bidirectional_queue_entry(
                &queue,
                *prepared,
                &phrase,
                false,
                &Cancel::new(),
                &mut |progress| {
                    if progress.bytes_done > 0 {
                        for stage in crate::atomic_file::staging_fault_tests::stages(&root) {
                            std::fs::set_permissions(stage, std::fs::Permissions::from_mode(0o755))
                                .unwrap();
                        }
                    }
                    if progress.phase == "done" {
                        finished += 1;
                        if sabotage && finished == 2 {
                            std::fs::rename(&journal, &saved).unwrap();
                            std::fs::create_dir(&journal).unwrap();
                        }
                    }
                },
            );
            assert_eq!(finished, 2);
            let stages = crate::atomic_file::staging_fault_tests::stages(&root);
            assert_eq!(stages.len(), 2);
            let expected: BTreeSet<_> = stages
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect();
            if sabotage {
                let error = result.expect_err("Queueabschluss muss scheitern");
                assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
                assert_eq!(
                    crate::error::recovery_paths(&error)
                        .into_iter()
                        .collect::<BTreeSet<_>>(),
                    expected
                );
                std::fs::remove_dir(&journal).unwrap();
                std::fs::rename(&saved, &journal).unwrap();
            } else {
                let QueueExecutionResult::Bidirectional(stats) = result.unwrap() else {
                    panic!("Bidirektionale Stats erwartet");
                };
                assert_eq!(
                    stats
                        .runs
                        .iter()
                        .flat_map(|run| run.temp_recovery_paths.iter().cloned())
                        .collect::<BTreeSet<_>>(),
                    expected
                );
                drop(queue);
                let reopened = OperationQueue::open(&journal).unwrap();
                let entry = &reopened.snapshot().entries[0];
                assert_eq!(entry.state, QueueState::Completed);
                assert_eq!(
                    entry
                        .temp_recovery_paths
                        .iter()
                        .cloned()
                        .collect::<BTreeSet<_>>(),
                    expected
                );
            }
            assert_eq!(std::fs::read(right.join("a")).unwrap(), vec![7; 262_144]);
            assert_eq!(std::fs::read(left.join("b")).unwrap(), vec![8; 262_144]);
        }
    }

    #[test]
    fn bidirektionaler_mehrprojektionsfehler_markiert_offenen_recoveryfortschritt() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let left = root.join("links");
        let right = root.join("rechts");
        std::fs::create_dir(&left).unwrap();
        std::fs::create_dir(&right).unwrap();
        std::fs::write(left.join("von-links.txt"), b"links").unwrap();
        std::fs::write(right.join("von-rechts.txt"), b"rechts").unwrap();
        let baseline_path = root.join("state/paar.json");
        let pair_id = PairId([79; 16]);
        let resolutions = vec![
            ConflictResolution {
                path: crate::BinaryRelativePath(vec![b"von-links.txt".to_vec()]),
                decision: crate::ConflictDecision::KeepLeft,
            },
            ConflictResolution {
                path: crate::BinaryRelativePath(vec![b"von-rechts.txt".to_vec()]),
                decision: crate::ConflictDecision::KeepRight,
            },
        ];
        let draft =
            crate::bidirectional::prepare_local_bidirectional_with_decisions_bound_for_queue(
                &crate::bidirectional::strict_test_queue(&baseline_path),
                pair_id,
                "Mehrprojektion",
                &left,
                &right,
                &baseline_path,
                &resolutions,
                None,
            )
            .unwrap();
        let baseline_digest = draft.preview().plan.baseline_digest;
        let plan_digest = draft.preview().plan.plan_digest;
        draft.discard().unwrap();
        drop(draft);
        let queue = OperationQueue::open(root.join("state/queue.json")).unwrap();
        queue
            .enqueue(QueueOperation::Bidirectional {
                pair_id,
                pair_name: "Mehrprojektion".into(),
                left: local_bidirectional_endpoint(&left),
                right: local_bidirectional_endpoint(&right),
                baseline_path: baseline_path.to_string_lossy().into_owned(),
                resolutions,
                expected_baseline_digest: baseline_digest,
                expected_plan_digest: plan_digest,
            })
            .unwrap();
        let claimed = queue.claim_next().unwrap().unwrap();
        let BidirectionalQueuePreparation::Ready(prepared) =
            prepare_bidirectional_queue_entry(&queue, claimed, no_secrets()).unwrap()
        else {
            panic!("identischer Mehrprojektionsplan muss ausführbar sein");
        };
        let phrase = prepared.preview().confirmation_phrase.clone();
        let mut completed_projections = 0_u64;
        let run_journal = baseline_path.with_extension("run.json");

        let error = match execute_prepared_bidirectional_queue_entry(
            &queue,
            *prepared,
            &phrase,
            false,
            &Cancel::new(),
            &mut |progress| {
                if progress.phase == "done" {
                    completed_projections += 1;
                    if completed_projections == 1 {
                        // Die erste Projektion ist vollständig. Der beschädigte
                        // Laufdatensatz erzwingt den späteren Fehler noch vor dem
                        // ersten Progress-Event der zweiten Projektion.
                        std::fs::write(&run_journal, b"{").unwrap();
                    }
                }
            },
        ) {
            Ok(_) => panic!("Mehrprojektionsdrift wurde verschluckt"),
            Err(error) => error,
        };

        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(completed_projections, 1);
        let entry = &queue.snapshot().entries[0];
        assert_eq!(entry.state, QueueState::Interrupted);
        assert!(entry.recovery_available);
        assert_eq!(entry.progress.phase, "recovery");
        assert_ne!(entry.progress.phase, "done");
    }

    #[test]
    fn oeffnen_normalisiert_bidirektionalen_done_fortschritt_nach_recoveryklasse() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let left = root.join("links");
        let right = root.join("rechts");
        std::fs::create_dir(&left).unwrap();
        std::fs::create_dir(&right).unwrap();

        let resume_baseline = root.join("state/resume.json");
        let prepared =
            crate::bidirectional::prepare_local_bidirectional_with_decisions_bound_for_queue(
                &crate::bidirectional::strict_test_queue(&resume_baseline),
                PairId([80; 16]),
                "Recovery beim Oeffnen",
                &left,
                &right,
                &resume_baseline,
                &[],
                None,
            )
            .unwrap();
        let resume_operation = QueueOperation::Bidirectional {
            pair_id: PairId([80; 16]),
            pair_name: "Recovery beim Oeffnen".into(),
            left: local_bidirectional_endpoint(&left),
            right: local_bidirectional_endpoint(&right),
            baseline_path: resume_baseline.to_string_lossy().into_owned(),
            resolutions: Vec::new(),
            expected_baseline_digest: prepared.preview().plan.baseline_digest,
            expected_plan_digest: prepared.preview().plan.plan_digest,
        };
        let resume_path = root.join("resume/queue.json");
        let resume_queue = OperationQueue::open(&resume_path).unwrap();
        let resume_entry = resume_queue.enqueue_claimed(resume_operation).unwrap();
        resume_queue
            .mark_running(&resume_entry.operation_id)
            .unwrap();
        // Dieser Test bildet einen bereits persistierten Altstand ab. Die
        // öffentliche Fehler-API darf einen bidirektionalen Lauf dagegen nie
        // ohne Prüfung seines Core-Journals terminalisieren.
        resume_queue
            .transact(|journal| {
                let entry = find_mut(journal, &resume_entry.operation_id)?;
                entry.state = QueueState::Failed;
                entry.progress = Progress {
                    phase: "done".into(),
                    current: "alte-datei.txt".into(),
                    ..Progress::default()
                };
                entry.error = Some("alter Ausfuehrungsfehler".into());
                Ok(())
            })
            .unwrap();
        drop(resume_queue);

        let recovered = OperationQueue::open(resume_path).unwrap().snapshot();
        assert_eq!(recovered.entries[0].state, QueueState::Interrupted);
        assert_eq!(recovered.entries[0].progress.phase, "recovery");
        assert!(recovered.entries[0].progress.current.is_empty());
        assert!(recovered.entries[0].recovery_available);
        drop(prepared);

        let absent_operation = QueueOperation::Bidirectional {
            pair_id: PairId([81; 16]),
            pair_name: "Abbruch ohne Laufjournal".into(),
            left: local_bidirectional_endpoint(&left),
            right: local_bidirectional_endpoint(&right),
            baseline_path: root
                .join("state/ohne-laufjournal.json")
                .to_string_lossy()
                .into_owned(),
            resolutions: Vec::new(),
            expected_baseline_digest: None,
            expected_plan_digest: [9; 32],
        };
        let absent_path = root.join("absent/queue.json");
        let absent_queue = OperationQueue::open(&absent_path).unwrap();
        let absent_entry = absent_queue.enqueue_claimed(absent_operation).unwrap();
        absent_queue
            .mark_running(&absent_entry.operation_id)
            .unwrap();
        absent_queue
            .update_progress(
                &absent_entry.operation_id,
                &Progress {
                    phase: "done".into(),
                    current: "letzte-datei.txt".into(),
                    ..Progress::default()
                },
            )
            .unwrap();
        drop(absent_queue);

        let recovered = OperationQueue::open(absent_path).unwrap().snapshot();
        assert_eq!(recovered.entries[0].state, QueueState::Interrupted);
        assert_eq!(recovered.entries[0].progress.phase, "interrupted");
        assert!(recovered.entries[0].progress.current.is_empty());
        assert!(!recovered.entries[0].recovery_available);
    }

    #[test]
    fn retry_bewahrt_bidirektionales_resume_oder_rollback_recovery() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let left = root.join("links");
        let right = root.join("rechts");
        std::fs::create_dir(&left).unwrap();
        std::fs::create_dir(&right).unwrap();
        let baseline_path = root.join("state/paar.json");
        let prepared =
            crate::bidirectional::prepare_local_bidirectional_with_decisions_bound_for_queue(
                &crate::bidirectional::strict_test_queue(&baseline_path),
                PairId([82; 16]),
                "Retry-Recovery",
                &left,
                &right,
                &baseline_path,
                &[],
                None,
            )
            .unwrap();
        let queue_path = root.join("queue/queue.json");
        let queue = OperationQueue::open(&queue_path).unwrap();
        let entry = queue
            .enqueue_claimed(QueueOperation::Bidirectional {
                pair_id: PairId([82; 16]),
                pair_name: "Retry-Recovery".into(),
                left: local_bidirectional_endpoint(&left),
                right: local_bidirectional_endpoint(&right),
                baseline_path: baseline_path.to_string_lossy().into_owned(),
                resolutions: Vec::new(),
                expected_baseline_digest: prepared.preview().plan.baseline_digest,
                expected_plan_digest: prepared.preview().plan.plan_digest,
            })
            .unwrap();
        queue.mark_running(&entry.operation_id).unwrap();
        // Der private Schreibweg simuliert gezielt ein altes Journal. Ein
        // neuer Produktionsaufrufer darf diesen Zustand nicht mehr über die
        // generische Fehler-API erzeugen.
        queue
            .transact(|journal| {
                let queued = find_mut(journal, &entry.operation_id)?;
                queued.state = QueueState::Failed;
                queued.progress = Progress {
                    phase: "done".into(),
                    current: "teilwirkung.txt".into(),
                    ..Progress::default()
                };
                queued.error = Some("simulierter alter Fehler".into());
                Ok(())
            })
            .unwrap();
        drop(queue);

        let queue = OperationQueue::open(queue_path).unwrap();
        let before = queue.snapshot().entries[0].clone();
        let error = queue.retry(&entry.operation_id).unwrap_err();
        assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
        let after = queue.snapshot().entries[0].clone();
        assert_eq!(after, before);
        assert_eq!(after.state, QueueState::Interrupted);
        assert!(after.recovery_available);
        assert_eq!(after.progress.phase, "recovery");
        drop(prepared);
    }

    #[test]
    fn bidirektionaler_remote_eintrag_persistiert_nur_secret_referenz() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let local = root.join("lokal");
        std::fs::create_dir(&local).unwrap();
        let reference = KeychainSecretReference::new("Doppeldecker-Test", "bidi-sftp").unwrap();
        let operation = QueueOperation::Bidirectional {
            pair_id: PairId([93; 16]),
            pair_name: "Remote-Queuepaar".into(),
            left: local_bidirectional_endpoint(&local),
            right: Box::new(BidirectionalQueueEndpoint::Sftp {
                connection: Box::new(SftpConnectionConfig {
                    host: "sftp.example.test".into(),
                    alternate_hosts: Vec::new(),
                    port: 22,
                    username: "tester".into(),
                    requested_root: "/daten".into(),
                    host_key: SftpHostKeyPin {
                        algorithm: "ssh-ed25519".into(),
                        sha256: [7; 32],
                    },
                    authentication: SftpAuthenticationReference::Password { secret: reference },
                }),
                root: "/daten/paar".into(),
            }),
            baseline_path: root.join("state/paar.json").to_string_lossy().into_owned(),
            resolutions: Vec::new(),
            expected_baseline_digest: None,
            expected_plan_digest: [8; 32],
        };
        let path = root.join("state/queue.json");
        OperationQueue::open(&path)
            .unwrap()
            .enqueue(operation)
            .unwrap();

        let persisted = std::fs::read_to_string(path).unwrap();
        assert!(persisted.contains("Doppeldecker-Test"));
        assert!(persisted.contains("bidi-sftp"));
        assert!(!persisted.contains("nicht-persistierbarer-wert"));
        assert!(!persisted.contains("confirmation_phrase"));
        assert!(!persisted.contains("session_generation"));
    }

    #[test]
    fn offenes_resume_oder_rollback_journal_kann_nicht_terminalisiert_werden() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let left = root.join("links");
        let right = root.join("rechts");
        std::fs::create_dir(&left).unwrap();
        std::fs::create_dir(&right).unwrap();
        let baseline_path = root.join("state/paar.json");
        let prepared =
            crate::bidirectional::prepare_local_bidirectional_with_decisions_bound_for_queue(
                &crate::bidirectional::strict_test_queue(&baseline_path),
                PairId([79; 16]),
                "Recovery-Paar",
                &left,
                &right,
                &baseline_path,
                &[],
                None,
            )
            .unwrap();
        let operation = QueueOperation::Bidirectional {
            pair_id: PairId([79; 16]),
            pair_name: "Recovery-Paar".into(),
            left: local_bidirectional_endpoint(&left),
            right: local_bidirectional_endpoint(&right),
            baseline_path: baseline_path.to_string_lossy().into_owned(),
            resolutions: Vec::new(),
            expected_baseline_digest: prepared.preview().plan.baseline_digest,
            expected_plan_digest: prepared.preview().plan.plan_digest,
        };
        let queue = OperationQueue::open(root.join("state/queue.json")).unwrap();
        let first = queue.enqueue(operation.clone()).unwrap();
        queue.enqueue(operation).unwrap();
        queue.claim_next().unwrap().unwrap();
        let recovery_path = root.join("stage/rest").to_string_lossy().into_owned();
        let failure = crate::error::with_recovery_paths(
            io::Error::new(io::ErrorKind::Interrupted, "Abbruch"),
            std::slice::from_ref(&recovery_path),
        );
        queue
            .interrupt_bidirectional_coded(&first.operation_id, Progress::default(), &failure)
            .unwrap();
        drop(queue);
        let queue = OperationQueue::open(root.join("state/queue.json")).unwrap();
        assert_eq!(
            queue.snapshot().entries[0].temp_recovery_paths,
            vec![recovery_path]
        );

        assert_eq!(queue.snapshot().entries[0].state, QueueState::Interrupted);
        assert!(queue.snapshot().entries[0].recovery_available);
        assert!(!queue.has_runnable());
        assert!(queue.claim_next().unwrap().is_none());

        let before = queue.snapshot();
        for rolled_back in [false, true] {
            let error = queue
                .finish_bidirectional_after_effect(
                    &first.operation_id,
                    rolled_back,
                    Progress::default(),
                )
                .unwrap_err();
            assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
            assert_eq!(queue.snapshot(), before);
        }

        // Sicherheitsgrenze: Der einzige öffentliche Abschlussweg verlangt einen
        // persistierten Completion-Marker. Ein normales Resume-/Rollback-Journal
        // darf ihn weder erraten noch als terminalen Zustand überspringen.
        let error = queue
            .finish_bidirectional_completion_recovery(&first.operation_id)
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        let snapshot = queue.snapshot();
        assert_eq!(snapshot.entries[0].state, QueueState::Interrupted);
        assert_eq!(snapshot.entries[0].progress.phase, "recovery");
        assert!(snapshot.entries[0].recovery_available);
        assert!(!queue.has_runnable());
        assert!(queue.claim_next().unwrap().is_none());
        drop(prepared);
    }

    #[test]
    fn generische_abschlusswege_verbergen_keinen_bidirektionalen_recoverylauf() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let left = root.join("links");
        let right = root.join("rechts");
        std::fs::create_dir(&left).unwrap();
        std::fs::create_dir(&right).unwrap();
        let baseline_path = root.join("state/paar.json");
        let prepared =
            crate::bidirectional::prepare_local_bidirectional_with_decisions_bound_for_queue(
                &crate::bidirectional::strict_test_queue(&baseline_path),
                PairId([83; 16]),
                "Generischer Abschluss",
                &left,
                &right,
                &baseline_path,
                &[],
                None,
            )
            .unwrap();
        let queue = OperationQueue::open(root.join("queue/queue.json")).unwrap();
        let entry = queue
            .enqueue_claimed(QueueOperation::Bidirectional {
                pair_id: PairId([83; 16]),
                pair_name: "Generischer Abschluss".into(),
                left: local_bidirectional_endpoint(&left),
                right: local_bidirectional_endpoint(&right),
                baseline_path: baseline_path.to_string_lossy().into_owned(),
                resolutions: Vec::new(),
                expected_baseline_digest: prepared.preview().plan.baseline_digest,
                expected_plan_digest: prepared.preview().plan.plan_digest,
            })
            .unwrap();
        queue.mark_running(&entry.operation_id).unwrap();
        let before = queue.snapshot();

        let complete = queue
            .complete(&entry.operation_id, Progress::default())
            .unwrap_err();
        assert_eq!(
            crate::error_code(&complete),
            crate::ErrorCode::OutcomeUnclear
        );
        assert_eq!(queue.snapshot(), before);

        let cancel = queue
            .cancel(&entry.operation_id, Progress::default())
            .unwrap_err();
        assert_eq!(crate::error_code(&cancel), crate::ErrorCode::OutcomeUnclear);
        assert_eq!(queue.snapshot(), before);

        let fail = queue
            .fail(
                &entry.operation_id,
                Progress::default(),
                "darf Recovery nicht verbergen",
            )
            .unwrap_err();
        assert_eq!(crate::error_code(&fail), crate::ErrorCode::OutcomeUnclear);
        assert_eq!(queue.snapshot(), before);
        drop(prepared);
    }

    #[test]
    fn direkter_bidirektionaler_eigentuemer_meldet_nur_ein_echtes_laufjournal_als_recovery() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let left = root.join("links");
        let right = root.join("rechts");
        std::fs::create_dir(&left).unwrap();
        std::fs::create_dir(&right).unwrap();
        let baseline_path = root.join("state/paar.json");
        let pair_id = PairId([81; 16]);
        let prepared =
            crate::bidirectional::prepare_local_bidirectional_with_decisions_bound_for_queue(
                &crate::bidirectional::strict_test_queue(&baseline_path),
                pair_id,
                "Direktpaar",
                &left,
                &right,
                &baseline_path,
                &[],
                None,
            )
            .unwrap();
        let preview = prepared.preview().clone();
        let queue = OperationQueue::open(root.join("state/queue.json")).unwrap();
        let entry = queue
            .enqueue_claimed(QueueOperation::Bidirectional {
                pair_id,
                pair_name: "Direktpaar".into(),
                left: local_bidirectional_endpoint(&left),
                right: local_bidirectional_endpoint(&right),
                baseline_path: baseline_path.to_string_lossy().into_owned(),
                resolutions: Vec::new(),
                expected_baseline_digest: preview.plan.baseline_digest,
                expected_plan_digest: preview.plan.plan_digest,
            })
            .unwrap();
        queue.mark_running(&entry.operation_id).unwrap();
        queue
            .interrupt_bidirectional(
                &entry.operation_id,
                Progress::default(),
                "simulierter Abbruch nach persistenter Eigentümeranlage",
            )
            .unwrap();

        let interrupted = &queue.snapshot().entries[0];
        assert_eq!(interrupted.state, QueueState::Interrupted);
        assert!(interrupted.recovery_available);
        assert!(
            serde_json::to_value(interrupted).unwrap()["recovery_available"]
                .as_bool()
                .unwrap()
        );
        drop(prepared);
    }

    /// Scheitert die Vorbereitung, bevor überhaupt ein Laufjournal entsteht, gab es
    /// keine Mutation. Der Eintrag muss deshalb ganz normal wiederholbar bleiben —
    /// sonst hält er als erster nicht-terminaler Eintrag die ganze Fensterqueue an,
    /// ohne dass die Anwendung noch einen Ausweg anbietet.
    #[test]
    fn bidirektionaler_abbruch_ohne_laufjournal_bleibt_wiederholbar() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let left = root.join("links");
        let right = root.join("rechts");
        std::fs::create_dir(&left).unwrap();
        std::fs::create_dir(&right).unwrap();
        // Bewusst ein Pfad ohne jede Baseline: genau der Zustand nach einer
        // Vorbereitung, die schon an der Wurzelprüfung gescheitert ist.
        let baseline_path = root.join("state/nie-angelegt.json");
        let queue = OperationQueue::open(root.join("state/queue.json")).unwrap();
        let entry = queue
            .enqueue_claimed(QueueOperation::Bidirectional {
                pair_id: PairId([91; 16]),
                pair_name: "Ohne Laufjournal".into(),
                left: local_bidirectional_endpoint(&left),
                right: local_bidirectional_endpoint(&right),
                baseline_path: baseline_path.to_string_lossy().into_owned(),
                resolutions: Vec::new(),
                expected_baseline_digest: None,
                expected_plan_digest: [7; 32],
            })
            .unwrap();
        assert_eq!(
            bidirectional_recovery_kind(&entry.operation),
            crate::bidirectional::BidirectionalRunRecovery::Absent
        );
        queue
            .interrupt_bidirectional(
                &entry.operation_id,
                Progress::default(),
                "Wurzelprüfung scheiterte vor jeder Wirkung",
            )
            .unwrap();

        let interrupted = &queue.snapshot().entries[0];
        assert_eq!(interrupted.state, QueueState::Interrupted);
        assert!(!interrupted.recovery_available);
        assert!(interrupted.bidirectional_completion_recovery.is_none());
        assert_eq!(
            interrupted.error_code,
            Some(crate::ErrorCode::Interrupted),
            "ohne Laufjournal gibt es keine mögliche Teilwirkung"
        );

        queue.retry(&entry.operation_id).unwrap();
        assert_eq!(queue.snapshot().entries[0].state, QueueState::Pending);
        let claimed = queue.claim_next().unwrap().expect("Queue bleibt bedienbar");
        assert_eq!(claimed.operation_id, entry.operation_id);
    }

    /// Ein vor der Korrektur geschriebenes Journal trägt an genau dieser Stelle
    /// `OutcomeUnclear`. Das Öffnen muss den Eintrag reparieren, sonst bliebe er
    /// über jeden Neustart hinweg unwiederholbar.
    #[test]
    fn altes_unklares_bidirektionales_journal_ohne_laufjournal_wird_beim_oeffnen_wiederholbar() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let left = root.join("links");
        let right = root.join("rechts");
        std::fs::create_dir(&left).unwrap();
        std::fs::create_dir(&right).unwrap();
        let baseline_path = root.join("state/nie-angelegt.json");
        let queue_path = root.join("state/queue.json");
        let operation_id = {
            let queue = OperationQueue::open(&queue_path).unwrap();
            let entry = queue
                .enqueue_claimed(QueueOperation::Bidirectional {
                    pair_id: PairId([92; 16]),
                    pair_name: "Altstand".into(),
                    left: local_bidirectional_endpoint(&left),
                    right: local_bidirectional_endpoint(&right),
                    baseline_path: baseline_path.to_string_lossy().into_owned(),
                    resolutions: Vec::new(),
                    expected_baseline_digest: None,
                    expected_plan_digest: [8; 32],
                })
                .unwrap();
            entry.operation_id
        };

        // Den alten Stand direkt im Journal nachbauen.
        let raw = std::fs::read_to_string(&queue_path).unwrap();
        let mut snapshot: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let entry = &mut snapshot["entries"][0];
        entry["state"] = serde_json::json!("Interrupted");
        entry["error"] = serde_json::json!("Wurzelprüfung scheiterte vor jeder Wirkung");
        entry["error_code"] = serde_json::json!("outcome_unclear");
        entry["recovery_available"] = serde_json::json!(false);
        std::fs::write(&queue_path, serde_json::to_string(&snapshot).unwrap()).unwrap();

        let queue = OperationQueue::open(&queue_path).unwrap();
        let repariert = &queue.snapshot().entries[0];
        assert_eq!(repariert.state, QueueState::Interrupted);
        assert_eq!(repariert.error_code, Some(crate::ErrorCode::Interrupted));
        queue.retry(&operation_id).unwrap();
        assert_eq!(queue.snapshot().entries[0].state, QueueState::Pending);
    }

    #[test]
    fn bidirektionaler_terminalcommit_ohne_core_beleg_bleibt_unveraendert() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let left = root.join("links");
        let right = root.join("rechts");
        std::fs::create_dir(&left).unwrap();
        std::fs::create_dir(&right).unwrap();
        let operation = || QueueOperation::Bidirectional {
            pair_id: PairId([82; 16]),
            pair_name: "Terminalpaar".into(),
            left: local_bidirectional_endpoint(&left),
            right: local_bidirectional_endpoint(&right),
            baseline_path: root.join("state/paar.json").to_string_lossy().into_owned(),
            resolutions: Vec::new(),
            expected_baseline_digest: None,
            expected_plan_digest: [7; 32],
        };

        let queue = OperationQueue::open(root.join("queue/queue.json")).unwrap();
        let entry = queue.enqueue_claimed(operation()).unwrap();
        queue.mark_running(&entry.operation_id).unwrap();
        let before = queue.snapshot();
        for rolled_back in [false, true] {
            let error = queue
                .finish_bidirectional_after_effect(
                    &entry.operation_id,
                    rolled_back,
                    Progress::default(),
                )
                .unwrap_err();
            assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
            assert_eq!(queue.snapshot(), before);
        }
    }

    #[test]
    fn persistierter_bidirektionaler_eintrag_mit_unsicherer_baseline_wird_abgelehnt() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let snapshot = QueueSnapshot {
            version: QUEUE_JOURNAL_VERSION,
            revision: 0,
            paused: false,
            stop_on_error: false,
            entries: vec![QueueEntry {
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
                operation_id: "ungueltig".into(),
                operation: QueueOperation::Bidirectional {
                    pair_id: PairId([80; 16]),
                    pair_name: "Unsicher".into(),
                    left: local_bidirectional_endpoint(Path::new("/tmp/links")),
                    right: local_bidirectional_endpoint(Path::new("/tmp/rechts")),
                    baseline_path: "relative-baseline.json".into(),
                    resolutions: Vec::new(),
                    expected_baseline_digest: None,
                    expected_plan_digest: [1; 32],
                },
                profile_bindings: Vec::new(),
                created_unix_ms: 0,
                state: QueueState::Pending,
                attempts: 0,
                progress: Progress::default(),
                attention: None,
                error: None,
                error_code: None,
                temp_recovery_paths: Vec::new(),
                retained_backup_paths: Vec::new(),
                recovery_available: false,
                bidirectional_completion_recovery: None,
            }],
        };
        std::fs::write(&path, serde_json::to_vec(&snapshot).unwrap()).unwrap();

        assert_eq!(
            OperationQueue::open(path).err().unwrap().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn persistiertes_journal_mit_doppelter_operations_id_wird_abgelehnt() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let queue = OperationQueue::open(&path).unwrap();
        queue.enqueue(file_operation("erste")).unwrap();
        queue.enqueue(file_operation("zweite")).unwrap();
        drop(queue);

        let mut snapshot: QueueSnapshot =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        snapshot.entries[1].operation_id = snapshot.entries[0].operation_id.clone();
        std::fs::write(&path, serde_json::to_vec(&snapshot).unwrap()).unwrap();

        let error = OperationQueue::open(path)
            .err()
            .expect("doppelte IDs dürfen keinen mehrdeutigen Queuezustand öffnen");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn persistiertes_journal_mit_unaufloesbarer_bestaetigung_wird_abgelehnt() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let queue = OperationQueue::open(&path).unwrap();
        queue.enqueue(file_operation("bestaetigung")).unwrap();
        drop(queue);

        let mut snapshot: QueueSnapshot =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        snapshot.entries[0].state = QueueState::AwaitingConfirmation;
        snapshot.entries[0].attention = None;
        std::fs::write(&path, serde_json::to_vec(&snapshot).unwrap()).unwrap();

        let error = OperationQueue::open(path)
            .err()
            .expect("Bestätigungszustand ohne Daten würde die gesamte Queue blockieren");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn bidirektionale_queue_drift_aktualisiert_nur_bestaetigte_digests() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let left = root.join("links");
        let right = root.join("rechts");
        std::fs::create_dir(&left).unwrap();
        std::fs::create_dir(&right).unwrap();
        let baseline_path = root.join("state/paar.json");
        let pair_id = PairId([78; 16]);
        let draft =
            crate::bidirectional::prepare_local_bidirectional_with_decisions_bound_for_queue(
                &crate::bidirectional::strict_test_queue(&baseline_path),
                pair_id,
                "Driftpaar",
                &left,
                &right,
                &baseline_path,
                &[],
                None,
            )
            .unwrap();
        let plan_digest = draft.preview().plan.plan_digest;
        draft.discard().unwrap();
        drop(draft);
        let queue = OperationQueue::open(root.join("state/queue.json")).unwrap();
        queue
            .enqueue(QueueOperation::Bidirectional {
                pair_id,
                pair_name: "Driftpaar".into(),
                left: local_bidirectional_endpoint(&left),
                right: local_bidirectional_endpoint(&right),
                baseline_path: baseline_path.to_string_lossy().into_owned(),
                resolutions: Vec::new(),
                expected_baseline_digest: None,
                expected_plan_digest: plan_digest,
            })
            .unwrap();
        std::fs::write(left.join("neu"), b"drift").unwrap();
        let claimed = queue.claim_next().unwrap().unwrap();
        let BidirectionalQueuePreparation::AwaitingConfirmation { .. } =
            prepare_bidirectional_queue_entry(&queue, claimed, no_secrets()).unwrap()
        else {
            panic!("gedrifteter Queue-Plan wurde unerwartet vorbereitet");
        };
        let snapshot = queue.snapshot();
        let QueueAttention::BidirectionalPlanChanged {
            confirmation,
            current_plan_digest,
            ..
        } = snapshot.entries[0].attention.as_ref().unwrap()
        else {
            panic!("bidirektionale Drift besitzt falschen Aufmerksamkeitstyp");
        };
        let confirmation = confirmation.clone();
        let current_plan_digest = *current_plan_digest;
        queue
            .approve_attention(&snapshot.entries[0].operation_id, &confirmation)
            .unwrap();
        let QueueOperation::Bidirectional {
            expected_plan_digest,
            ..
        } = &queue.snapshot().entries[0].operation
        else {
            panic!("Queue-Eintrag verlor seinen Typ");
        };
        assert_eq!(*expected_plan_digest, current_plan_digest);
        assert!(crate::load_bidirectional_run_journal(&baseline_path)
            .unwrap()
            .is_none());
    }

    #[test]
    fn beschaedigtes_oder_falsches_journal_wird_fail_closed_abgelehnt() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        std::fs::write(&path, b"{kaputt").unwrap();
        assert_eq!(
            OperationQueue::open(&path).err().unwrap().kind(),
            io::ErrorKind::InvalidData
        );
        std::fs::write(
            &path,
            br#"{"version":999,"paused":false,"stop_on_error":false,"entries":[]}"#,
        )
        .unwrap();
        assert_eq!(
            OperationQueue::open(&path).err().unwrap().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[cfg(unix)]
    #[test]
    fn baumelnder_queue_symlink_wird_nicht_als_fehlendes_journal_ersetzt() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let path = root.join("queue.json");
        symlink(root.join("nicht-vorhanden.json"), &path).unwrap();

        let _error = OperationQueue::open(&path)
            .err()
            .expect("ein unsicherer Journalname darf nicht durch eine leere Queue ersetzt werden");

        assert!(std::fs::symlink_metadata(&path)
            .unwrap()
            .file_type()
            .is_symlink());
    }

    #[test]
    fn provider_ersetzen_parkt_genau_bestaetigte_kollision_im_manifest() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle");
        let target = root.join("ziel");
        std::fs::create_dir(&source).unwrap();
        std::fs::create_dir(&target).unwrap();
        std::fs::write(source.join("datei.txt"), b"neu").unwrap();
        std::fs::write(target.join("datei.txt"), b"alt").unwrap();
        let vfs = QueueConflictRaceVfs::new(false);
        let conflict = target.join("datei.txt").to_string_lossy().into_owned();
        let proofs = capture_file_conflict_proofs(&vfs, std::slice::from_ref(&conflict)).unwrap();

        let mut recovery = None;
        let run = quarantine_provider_file_conflicts(
            &vfs,
            &target,
            &[conflict],
            &proofs,
            &Cancel::new(),
            &mut recovery,
        )
        .unwrap();
        assert_eq!(recovery.as_ref().unwrap().parked_entries, 1);
        assert!(!target.join("datei.txt").exists());
        assert_eq!(std::fs::read(run.join("datei.txt")).unwrap(), b"alt");

        let selected = vec![source.join("datei.txt")];
        copy_items(
            FileOperationRequest {
                src: &vfs,
                dst: &vfs,
                items: &selected,
                dst_dir: &target,
                policy: OverwritePolicy::Skip,
                sandbox: &None,
            },
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap();
        complete_quarantine_run_if_matches(&vfs, &run, run.manifest_digest).unwrap();
        assert_eq!(std::fs::read(target.join("datei.txt")).unwrap(), b"neu");
        let runs =
            crate::list_quarantine_runs(&vfs, &target.join(".doppeldecker-quarantine"), &None)
                .unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].items_total, 1);
        assert_eq!(runs[0].state, crate::QuarantineState::Complete);
    }

    #[test]
    fn review_quarantaene_eltern_binden_case_alias_nur_nach_anlageprobe() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let run = root.join(".doppeldecker-quarantine/lauf");
        std::fs::create_dir_all(&run).unwrap();
        let vfs = QueueConflictRaceVfs::new(false);
        let run_proof = vfs.listed_proof(&run).unwrap();
        // Auf case-sensitiven Zielen entstehen zwei Ordner. APFS mit
        // zusammenfassender Schreibweise bindet nach EEXIST denselben Ordner.
        for name in ["docs", "Docs", "Docs", "docs"] {
            let (parent, proof) =
                ensure_bound_park_parent(&vfs, &run, &run_proof, Path::new(name), None).unwrap();
            let actual = vfs.stat(&parent).unwrap();
            assert!(actual.is_dir);
            assert_eq!(proof.entry.device, actual.device);
            assert_eq!(proof.entry.inode, actual.inode);
        }
        assert!(run.join("docs").is_dir());
        assert!(run.join("Docs").is_dir());
        let parent = root.join("basis");
        std::fs::create_dir(&parent).unwrap();
        std::fs::create_dir(parent.join(".Doppeldecker-Quarantine")).unwrap();
        let base = parent.join(".doppeldecker-quarantine");
        let mut recovery = None;
        let proof = ensure_provider_quarantine_base(&vfs, &parent, &base, &mut recovery).unwrap();
        let actual = vfs.stat(&base).unwrap();
        assert_eq!(proof.entry.inode, actual.inode);
    }

    #[test]
    fn provider_quarantaene_verlangt_beide_gebundenen_eltern_vor_erster_mutation() {
        let temp = tempfile::tempdir().unwrap();
        let target = std::fs::canonicalize(temp.path()).unwrap().join("ziel");
        std::fs::create_dir(&target).unwrap();
        let conflict_path = target.join("datei.txt");
        std::fs::write(&conflict_path, b"bestaetigtes-altziel").unwrap();
        let vfs = QueueConflictRaceVfs::new(false);
        vfs.disable_two_parent_contract();
        let conflict = conflict_path.to_str().unwrap().to_owned();
        let proofs = capture_file_conflict_proofs(&vfs, std::slice::from_ref(&conflict)).unwrap();
        let mut recovery = None;

        let error = quarantine_provider_file_conflicts(
            &vfs,
            &target,
            std::slice::from_ref(&conflict),
            &proofs,
            &Cancel::new(),
            &mut recovery,
        )
        .unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
        assert_eq!(
            std::fs::read(&conflict_path).unwrap(),
            b"bestaetigtes-altziel"
        );
        assert!(!target.join(".doppeldecker-quarantine").exists());
        assert!(recovery.is_none());
        assert_eq!(vfs.conditional_calls.load(Ordering::SeqCst), 0);
    }
