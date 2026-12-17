    #[test]
    fn strict_queue_midfile_sigkill_ordnet_stage_nur_dem_echten_fenstereintrag_zu() {
        use std::os::unix::fs::PermissionsExt;
        use std::os::unix::process::ExitStatusExt;
        for direct in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(temp.path()).unwrap();
            std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
            crate::local_fs::write_acl_exact(&root, None).unwrap();
            let left = root.join("links");
            let right = root.join("rechts");
            std::fs::create_dir(&left).unwrap();
            std::fs::create_dir(&right).unwrap();
            std::fs::write(root.join("crash-marker"), b"strict-owner").unwrap();
            let queue_path = root.join("state/queue.json");
            let baseline = root.join("state/bidirectional/pair.json");
            let queue = OperationQueue::open(&queue_path).unwrap();
            let pair_id = PairId([211; 16]);
            crate::prepare_local_bidirectional_with_decisions_bound_for_queue(
                &queue,
                pair_id,
                "Strict-Crash",
                &left,
                &right,
                &baseline,
                &[],
                None,
            )
            .unwrap()
            .confirm_effects(true)
            .unwrap()
            .execute(&Cancel::new(), &mut |_| {})
            .unwrap();
            crate::bidirectional::finish_bidirectional_run_completion(&baseline).unwrap();
            let b0 = std::fs::read(&baseline).unwrap();
            std::fs::write(left.join("gross.bin"), vec![0x6bu8; 8 * 1024 * 1024]).unwrap();
            let draft = crate::prepare_local_bidirectional_with_decisions_bound_for_queue(
                &queue,
                pair_id,
                "Strict-Crash",
                &left,
                &right,
                &baseline,
                &[],
                None,
            )
            .unwrap();
            let operation = QueueOperation::Bidirectional {
                pair_id,
                pair_name: "Strict-Crash".into(),
                left: local_bidirectional_endpoint(&left),
                right: local_bidirectional_endpoint(&right),
                baseline_path: baseline.to_string_lossy().into_owned(),
                resolutions: Vec::new(),
                expected_baseline_digest: draft.preview().plan.baseline_digest,
                expected_plan_digest: draft.preview().plan.plan_digest,
            };
            let entry = queue.enqueue(operation.clone()).unwrap();
            draft.finish_enqueue_transition().unwrap();
            drop(draft);
            let other_path = root.join("state/operations-queue-other-window.json");
            let other =
                OperationQueue::open_with_process_lock(&other_path, queue._process_lock.clone())
                    .unwrap();
            let mut other_operation = operation;
            if let QueueOperation::Bidirectional {
                pair_id,
                baseline_path,
                ..
            } = &mut other_operation
            {
                *pair_id = PairId([212; 16]);
                *baseline_path = root
                    .join("state/bidirectional/other.json")
                    .to_string_lossy()
                    .into_owned();
            }
            let other_entry = other.enqueue(other_operation).unwrap();
            drop(other);
            drop(queue);
            let executable = std::env::current_exe().unwrap();
            let child = "queue::tests::strict_queue_owner_crash_child";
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
            let mut command = std::process::Command::new(executable);
            command
                .args(["--exact", child, "--nocapture"])
                .env("DOPPELDECKER_STRICT_OWNER_CRASH_ROOT", &root);
            if direct {
                command.env("DOPPELDECKER_STRICT_OWNER_DIRECT", "1");
            }
            let status = command.status().unwrap();
            assert_eq!(status.signal(), Some(libc::SIGKILL));
            assert_eq!(std::fs::read(&baseline).unwrap(), b0);
            assert!(!right.join("gross.bin").exists());
            let reopened = OperationQueue::open(queue_path).unwrap();
            let snapshot = reopened.snapshot();
            assert_eq!(snapshot.entries.len(), 1);
            let recovered = &snapshot.entries[0];
            assert_eq!(recovered.operation_id, entry.operation_id);
            assert_eq!(recovered.state, QueueState::Interrupted);
            assert!(
                !recovered.temp_recovery_paths.is_empty(),
                "Der echte Queueeintrag muss seine unterbrochene Stage zeigen"
            );
            assert_eq!(recovered.error_code, Some(crate::ErrorCode::OutcomeUnclear));
            assert!(recovered.recovery_available);
            for path in &recovered.temp_recovery_paths {
                let path = Path::new(path);
                assert!(
                    path.is_file(),
                    "Der konkrete Teilinhalt bleibt zur manuellen Sicherung erhalten"
                );
                assert!(std::fs::metadata(path).unwrap().len() > 0);
                assert!(std::fs::metadata(path).unwrap().len() < 8 * 1024 * 1024);
                assert!(
                    !path.starts_with(&left) && !path.starts_with(&right),
                    "Gegenfall liegt außerhalb beider Panes"
                );
            }
            if direct {
                reopened
                    .update(&entry.operation_id, |entry| {
                        entry.state = QueueState::Failed;
                        Ok(())
                    })
                    .unwrap();
            }
            let resumed = crate::prepare_resume_local_bidirectional_for_queue_operation(
                &reopened,
                &entry.operation_id,
                "Strict-Crash",
                &left,
                &right,
                &baseline,
            )
            .expect("Interrupted und Failed behalten den echten Strict-Recoveryowner");
            drop(resumed);
            if direct {
                let error = crate::error::with_recovery_paths(
                    crate::coded_error(
                        io::ErrorKind::Interrupted,
                        crate::ErrorCode::PlanDrift,
                        "gezielter Recoveryfehler",
                    ),
                    &recovered.temp_recovery_paths,
                );
                reopened
                    .interrupt_bidirectional_coded(&entry.operation_id, Progress::default(), &error)
                    .expect(
                        "Failed mit offenem Strict-Recovery behält die strukturierte Fehlerbilanz",
                    );
                assert_eq!(
                    reopened.snapshot().entries[0].state,
                    QueueState::Interrupted
                );
                assert!(reopened.snapshot().entries[0]
                    .error
                    .as_deref()
                    .unwrap()
                    .contains("gezielter Recoveryfehler"));
            }
            assert_eq!(std::fs::read(&baseline).unwrap(), b0);
            assert_eq!(
                reopened.snapshot().entries[0].temp_recovery_paths,
                recovered.temp_recovery_paths
            );
            let other =
                OperationQueue::open_with_process_lock(other_path, reopened._process_lock.clone())
                    .unwrap();
            let other_snapshot = other.snapshot();
            assert_eq!(other_snapshot.entries.len(), 1);
            assert_eq!(
                other_snapshot.entries[0].operation_id,
                other_entry.operation_id
            );
            assert!(other_snapshot.entries[0].temp_recovery_paths.is_empty());
            assert_eq!(other_snapshot.entries[0].state, QueueState::Pending);
        }
    }
    #[test]
    fn strict_direktuebergang_prueft_claim_und_frischen_plan_vor_wirkung() {
        for scenario in ["tree", "digest", "window"] {
            let changed_claim = scenario == "digest";
            let temp = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(temp.path()).unwrap();
            let left = root.join("links");
            let right = root.join("rechts");
            std::fs::create_dir(&left).unwrap();
            std::fs::create_dir(&right).unwrap();
            let queue = OperationQueue::open(root.join("state/queue.json")).unwrap();
            let baseline = root.join("state/bidirectional/pair.json");
            let pair_id = PairId([213; 16]);
            crate::prepare_local_bidirectional_with_decisions_bound_for_queue(
                &queue,
                pair_id,
                "Direkt",
                &left,
                &right,
                &baseline,
                &[],
                None,
            )
            .unwrap()
            .confirm_effects(true)
            .unwrap()
            .execute(&Cancel::new(), &mut |_| {})
            .unwrap();
            crate::bidirectional::finish_bidirectional_run_completion(&baseline).unwrap();
            let b0 = std::fs::read(&baseline).unwrap();
            std::fs::write(left.join("datei"), b"vorher").unwrap();
            let prepared = crate::prepare_local_bidirectional_with_decisions_bound_for_queue(
                &queue,
                pair_id,
                "Direkt",
                &left,
                &right,
                &baseline,
                &[],
                None,
            )
            .unwrap();
            let old_journal = std::fs::read(baseline.with_extension("run.json")).unwrap();
            let queue = if scenario == "window" {
                OperationQueue::open_with_process_lock(
                    root.join("state/operations-queue-other-window.json"),
                    queue._process_lock.clone(),
                )
                .unwrap()
            } else {
                queue
            };
            let entry = queue
                .enqueue_claimed(QueueOperation::Bidirectional {
                    pair_id,
                    pair_name: "Direkt".into(),
                    left: local_bidirectional_endpoint(&left),
                    right: local_bidirectional_endpoint(&right),
                    baseline_path: baseline.to_string_lossy().into_owned(),
                    resolutions: Vec::new(),
                    expected_baseline_digest: prepared.preview().plan.baseline_digest,
                    expected_plan_digest: if changed_claim {
                        [1; 32]
                    } else {
                        prepared.preview().plan.plan_digest
                    },
                })
                .unwrap();
            if scenario == "tree" {
                std::fs::write(left.join("datei"), b"gedriftet").unwrap();
            }
            let error = reprepare_direct_bidirectional_queue_run(
                &queue,
                &entry.operation_id,
                no_secrets(),
                prepared,
            )
            .err()
            .expect("Abweichender Claim oder frisch geänderter Plan darf nicht wirken");
            assert_eq!(crate::error_code(&error), crate::ErrorCode::PlanDrift);
            assert_eq!(std::fs::read(&baseline).unwrap(), b0);
            assert!(!right.join("datei").exists());
            if scenario != "tree" {
                assert_eq!(
                    std::fs::read(baseline.with_extension("run.json")).unwrap(),
                    old_journal,
                    "Ein falscher Queueclaim darf das alte Journal nicht entfernen"
                );
            } else {
                assert!(
                    !baseline.with_extension("run.json").exists(),
                    "Die neue unbestätigte Driftvorbereitung wird mutationslos verworfen"
                );
            }
            assert_eq!(queue.snapshot().entries[0].state, QueueState::Validating);
        }
    }
    #[test]
    fn strict_failed_recovery_bewahrt_fehlerpfade_nach_bewiesenem_coreabschluss() {
        for rolled_back in [false, true] {
            for refresh_only in [false, true] {
                let temp = tempfile::tempdir().unwrap();
                let root = std::fs::canonicalize(temp.path()).unwrap();
                let left = root.join("links");
                let right = root.join("rechts");
                std::fs::create_dir(&left).unwrap();
                std::fs::create_dir(&right).unwrap();
                let queue = OperationQueue::open(root.join("state/queue.json")).unwrap();
                let baseline = root.join("state/bidirectional/pair.json");
                let pair_id = PairId([214; 16]);
                crate::prepare_local_bidirectional_with_decisions_bound_for_queue(
                    &queue,
                    pair_id,
                    "Failed-Recovery",
                    &left,
                    &right,
                    &baseline,
                    &[],
                    None,
                )
                .unwrap()
                .confirm_effects(true)
                .unwrap()
                .execute(&Cancel::new(), &mut |_| {})
                .unwrap();
                crate::bidirectional::finish_bidirectional_run_completion(&baseline).unwrap();
                let b0 = std::fs::read(&baseline).unwrap();
                std::fs::write(left.join("von-links"), b"links").unwrap();
                std::fs::write(right.join("von-rechts"), b"rechts").unwrap();
                let draft = crate::prepare_local_bidirectional_with_decisions_bound_for_queue(
                    &queue,
                    pair_id,
                    "Failed-Recovery",
                    &left,
                    &right,
                    &baseline,
                    &[],
                    None,
                )
                .unwrap();
                let entry = queue
                    .enqueue_claimed(QueueOperation::Bidirectional {
                        pair_id,
                        pair_name: "Failed-Recovery".into(),
                        left: local_bidirectional_endpoint(&left),
                        right: local_bidirectional_endpoint(&right),
                        baseline_path: baseline.to_string_lossy().into_owned(),
                        resolutions: Vec::new(),
                        expected_baseline_digest: draft.preview().plan.baseline_digest,
                        expected_plan_digest: draft.preview().plan.plan_digest,
                    })
                    .unwrap();
                let prepared = reprepare_direct_bidirectional_queue_run(
                    &queue,
                    &entry.operation_id,
                    no_secrets(),
                    draft,
                )
                .unwrap();
                queue.mark_running(&entry.operation_id).unwrap();
                let cancel = Cancel::new();
                let error = prepared
                    .confirm_effects(true)
                    .unwrap()
                    .execute(&cancel, &mut |progress| {
                        if progress.phase == "done" {
                            cancel.cancel();
                        }
                    })
                    .unwrap_err();
                queue
                    .interrupt_bidirectional_coded(&entry.operation_id, Progress::default(), &error)
                    .unwrap();
                assert_eq!(std::fs::read(&baseline).unwrap(), b0);
                queue
                    .update(&entry.operation_id, |entry| {
                        entry.state = QueueState::Failed;
                        assert!(entry.recovery_available);
                        Ok(())
                    })
                    .unwrap();
                if rolled_back {
                    crate::prepare_local_bidirectional_rollback_for_queue_operation(
                        &queue,
                        &entry.operation_id,
                        "Failed-Recovery",
                        &left,
                        &right,
                        &baseline,
                    )
                    .unwrap()
                    .confirm_effects(true)
                    .unwrap()
                    .execute(&Cancel::new())
                    .unwrap();
                } else {
                    crate::prepare_resume_local_bidirectional_for_queue_operation(
                        &queue,
                        &entry.operation_id,
                        "Failed-Recovery",
                        &left,
                        &right,
                        &baseline,
                    )
                    .unwrap()
                    .confirm_effects(true)
                    .unwrap()
                    .execute(&Cancel::new(), &mut |_| {})
                    .unwrap();
                }
                let expected = if rolled_back {
                    BidirectionalCompletionRecovery::RolledBack
                } else {
                    BidirectionalCompletionRecovery::Complete
                };
                assert_eq!(queue.snapshot().entries[0].state, QueueState::Failed);
                assert!(
                    queue.ftps_owner(Some(&entry.operation_id)).is_err(),
                    "Ein bewiesener Coreabschluss darf keinen neuen Datenowner ausgeben"
                );
                let path = root
                    .join("bekannter-recoverypfad")
                    .to_string_lossy()
                    .into_owned();
                if refresh_only {
                    queue
                        .refresh_bidirectional_completion_recovery_with_paths(
                            &entry.operation_id,
                            std::slice::from_ref(&path),
                        )
                        .unwrap();
                } else {
                    let error = crate::error::with_recovery_paths(
                        crate::coded_error(
                            io::ErrorKind::Other,
                            crate::ErrorCode::OutcomeUnclear,
                            "Abschlussbarriere fehlgeschlagen",
                        ),
                        std::slice::from_ref(&path),
                    );
                    queue
                        .interrupt_bidirectional_coded(
                            &entry.operation_id,
                            Progress::default(),
                            &error,
                        )
                        .unwrap();
                }
                let snapshot = queue.snapshot();
                let recovered = &snapshot.entries[0];
                assert_eq!(recovered.state, QueueState::Interrupted);
                assert_eq!(recovered.bidirectional_completion_recovery, Some(expected));
                assert!(!recovered.recovery_available);
                assert_eq!(recovered.progress.phase, "completion_unclear");
                assert!(recovered.temp_recovery_paths.contains(&path));
                queue
                    .finish_bidirectional_completion_recovery(&entry.operation_id)
                    .unwrap();
                assert_eq!(
                    queue.snapshot().entries[0].state,
                    if rolled_back {
                        QueueState::Cancelled
                    } else {
                        QueueState::Completed
                    }
                );
                if rolled_back {
                    assert_eq!(std::fs::read(&baseline).unwrap(), b0);
                }
            }
        }
    }
