    #[test]
    fn provider_quarantaene_verschiebt_keinen_ausgetauschten_konflikt() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let target = root.join("ziel");
        std::fs::create_dir(&target).unwrap();
        let conflict_path = target.join("datei.txt");
        std::fs::write(&conflict_path, b"bestaetigtes-altziel").unwrap();
        let vfs = QueueConflictRaceVfs::new(true);
        vfs.arm_attack(&conflict_path);
        let conflict = conflict_path.to_string_lossy().into_owned();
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

        assert_eq!(
            crate::error_code(&error),
            crate::ErrorCode::OutcomeUnclear,
            "unerwarteter Quarantänefehler: {error}"
        );
        assert_eq!(std::fs::read(&conflict_path).unwrap(), b"fremder-konflikt");
        let displaced = vfs.displaced.lock().unwrap().clone().unwrap();
        assert_eq!(std::fs::read(displaced).unwrap(), b"bestaetigtes-altziel");
        assert_eq!(vfs.conditional_calls.load(Ordering::SeqCst), 1);
        let message = error.to_string();
        assert!(message.contains(&conflict_path.display().to_string()));
        assert!(message.contains(".doppeldecker-quarantine"));
        assert_eq!(recovery.as_ref().unwrap().parked_entries, 0);
    }

    #[test]
    fn provider_quarantaene_bindet_manifest_intent_in_dieselbe_rename_wirkung() {
        let temp = tempfile::tempdir().unwrap();
        let target = std::fs::canonicalize(temp.path()).unwrap().join("ziel");
        std::fs::create_dir(&target).unwrap();
        let conflict_path = target.join("datei.txt");
        std::fs::write(&conflict_path, b"bestaetigtes-altziel").unwrap();
        let vfs = QueueConflictRaceVfs::new(false);
        vfs.attack_manifest_before_next_rename();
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

        assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
        assert_eq!(
            std::fs::read(&conflict_path).unwrap(),
            b"bestaetigtes-altziel"
        );
        let recovery = recovery.expect("Manifestangriff braucht den sichtbaren Lauf");
        assert_eq!(recovery.parked_entries, 0);
        let run = Path::new(&recovery.quarantine_run);
        let sidecar = run.parent().unwrap().join(format!(
            "{}.json",
            run.file_name().unwrap().to_string_lossy()
        ));
        let manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(sidecar).unwrap()).unwrap();
        assert_eq!(manifest["records"], serde_json::json!([]));
        assert_eq!(vfs.conditional_calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn provider_quarantaene_bindet_quell_basis_lauf_und_park_parent_bis_zum_rename() {
        for attack in [
            QuarantineParentAttack::Base,
            QuarantineParentAttack::Run,
            QuarantineParentAttack::BoundParent,
            QuarantineParentAttack::SourceParent,
        ] {
            let temp = tempfile::tempdir().unwrap();
            let target = std::fs::canonicalize(temp.path()).unwrap().join("ziel");
            let conflict_path = target.join("ordner/datei.txt");
            std::fs::create_dir_all(conflict_path.parent().unwrap()).unwrap();
            std::fs::write(&conflict_path, b"bestaetigtes-altziel").unwrap();
            let vfs = QueueConflictRaceVfs::new(false);
            let conflict = conflict_path.to_str().unwrap().to_owned();
            let proofs =
                capture_file_conflict_proofs(&vfs, std::slice::from_ref(&conflict)).unwrap();
            vfs.arm_parent_attack(attack);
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

            assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
            let displaced = vfs.parent_displaced_path.lock().unwrap().clone().unwrap();
            assert!(displaced.is_dir());
            let replacement_parent = vfs.parent_replacement_path.lock().unwrap().clone().unwrap();
            assert_eq!(
                std::fs::read(replacement_parent.join("fremd.txt")).unwrap(),
                b"fremder-elternordner"
            );
            if matches!(attack, QuarantineParentAttack::SourceParent) {
                assert_eq!(
                    std::fs::read(displaced.join("datei.txt")).unwrap(),
                    b"bestaetigtes-altziel"
                );
                assert!(!conflict_path.exists());
            } else {
                assert_eq!(
                    std::fs::read(&conflict_path).unwrap(),
                    b"bestaetigtes-altziel"
                );
            }
            let recovery = recovery.expect("Parkfehler braucht den exakten Laufpfad");
            assert_eq!(recovery.parked_entries, 0);
            assert!(error
                .to_string()
                .contains(&conflict_path.display().to_string()));
            assert!(error.to_string().contains(&recovery.quarantine_run));
            assert_eq!(vfs.conditional_calls.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn provider_quarantaene_validiert_gesamte_konfliktmenge_vor_erster_mutation() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let target = root.join("ziel");
        std::fs::create_dir(&target).unwrap();
        let valid = target.join("gueltig.txt");
        let outside = root.join("ausserhalb.txt");
        std::fs::write(&valid, b"alt-1").unwrap();
        std::fs::write(&outside, b"alt-2").unwrap();
        let vfs = QueueConflictRaceVfs::new(false);
        let conflicts = vec![
            valid.to_str().unwrap().to_owned(),
            outside.to_str().unwrap().to_owned(),
        ];
        let proofs = capture_file_conflict_proofs(&vfs, &conflicts).unwrap();
        let mut recovery = None;

        let error = quarantine_provider_file_conflicts(
            &vfs,
            &target,
            &conflicts,
            &proofs,
            &Cancel::new(),
            &mut recovery,
        )
        .unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(std::fs::read(&valid).unwrap(), b"alt-1");
        assert_eq!(std::fs::read(&outside).unwrap(), b"alt-2");
        assert!(!target.join(".doppeldecker-quarantine").exists());
        assert!(recovery.is_none());
        assert_eq!(vfs.conditional_calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn provider_cancel_vor_und_nach_quarantaenebeginn_bleibt_ehrlich() {
        let temp = tempfile::tempdir().unwrap();
        let target = std::fs::canonicalize(temp.path()).unwrap().join("ziel");
        std::fs::create_dir(&target).unwrap();
        let first = target.join("eins.txt");
        let second = target.join("zwei.txt");
        std::fs::write(&first, b"eins-alt").unwrap();
        std::fs::write(&second, b"zwei-alt").unwrap();
        let vfs = QueueConflictRaceVfs::new(false);
        let conflicts = vec![
            first.to_str().unwrap().to_owned(),
            second.to_str().unwrap().to_owned(),
        ];
        let proofs = capture_file_conflict_proofs(&vfs, &conflicts).unwrap();

        let cancelled_before = Cancel::new();
        cancelled_before.cancel();
        let mut no_recovery = None;
        let error = quarantine_provider_file_conflicts(
            &vfs,
            &target,
            &conflicts,
            &proofs,
            &cancelled_before,
            &mut no_recovery,
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert!(no_recovery.is_none());
        assert!(!target.join(".doppeldecker-quarantine").exists());

        let cancelled_during = Cancel::new();
        vfs.cancel_after_next_rename(&cancelled_during);
        let mut recovery = None;
        let run = quarantine_provider_file_conflicts(
            &vfs,
            &target,
            &conflicts,
            &proofs,
            &cancelled_during,
            &mut recovery,
        )
        .unwrap();
        assert!(cancelled_during.is_cancelled());
        assert!(!first.exists() && !second.exists());
        assert_eq!(std::fs::read(run.join("eins.txt")).unwrap(), b"eins-alt");
        assert_eq!(std::fs::read(run.join("zwei.txt")).unwrap(), b"zwei-alt");
        assert_eq!(recovery.as_ref().unwrap().parked_entries, 2);

        let error = provider_cancel_after_parking_error(recovery.as_ref());
        assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
        assert!(error.to_string().contains(run.to_str().unwrap()));
    }

    #[test]
    fn cancel_nach_konflikthash_stoppt_vor_quarantaenenmutation() {
        let temp = tempfile::tempdir().unwrap();
        let target = std::fs::canonicalize(temp.path()).unwrap().join("ziel");
        std::fs::create_dir(&target).unwrap();
        let conflict_path = target.join("datei.txt");
        std::fs::write(&conflict_path, b"bestaetigtes-altziel").unwrap();
        let vfs = QueueConflictRaceVfs::new(false);
        let conflict = conflict_path.to_str().unwrap().to_owned();
        let proofs = capture_file_conflict_proofs(&vfs, std::slice::from_ref(&conflict)).unwrap();
        let cancel = Cancel::new();
        vfs.cancel_while_hashing_proof(&cancel);
        let mut recovery = None;

        let error = quarantine_provider_file_conflicts(
            &vfs,
            &target,
            std::slice::from_ref(&conflict),
            &proofs,
            &cancel,
            &mut recovery,
        )
        .unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert_eq!(
            std::fs::read(&conflict_path).unwrap(),
            b"bestaetigtes-altziel"
        );
        assert!(!target.join(".doppeldecker-quarantine").exists());
        assert!(recovery.is_none());
    }

    #[test]
    fn provider_quarantaenelauf_unterscheidet_unveraenderte_und_unklare_anlagefehler() {
        for (failure, outcome_unclear) in [
            (QuarantineRunCreateFailure::Unchanged, false),
            (QuarantineRunCreateFailure::OutcomeUnclear, true),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let target = std::fs::canonicalize(temp.path()).unwrap().join("ziel");
            std::fs::create_dir(&target).unwrap();
            std::fs::create_dir(target.join(".doppeldecker-quarantine")).unwrap();
            let conflict_path = target.join("datei.txt");
            std::fs::write(&conflict_path, b"bestaetigtes-altziel").unwrap();
            let vfs = QueueConflictRaceVfs::new(false);
            let conflict = conflict_path.to_str().unwrap().to_owned();
            let proofs =
                capture_file_conflict_proofs(&vfs, std::slice::from_ref(&conflict)).unwrap();
            vfs.fail_quarantine_run_create(failure);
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

            assert_eq!(
                std::fs::read(&conflict_path).unwrap(),
                b"bestaetigtes-altziel"
            );
            if outcome_unclear {
                assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
                let recovery = recovery.expect("mögliche Anlage braucht den Recoverydatensatz");
                assert_eq!(recovery.parked_entries, 0);
                assert!(Path::new(&recovery.quarantine_run).is_dir());
                assert!(error.to_string().contains(&recovery.quarantine_run));
            } else {
                assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
                assert_ne!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
                assert!(
                    recovery.is_none(),
                    "mutationsfreie Absage braucht kein Recovery"
                );
            }
        }
    }

    #[test]
    fn provider_quarantaenebasis_bindet_recovery_vor_create_und_parent_sync() {
        #[derive(Clone, Copy)]
        enum Case {
            Unchanged,
            OutcomeUnclear,
            SyncUnclear,
            RunUnchangedAfterFreshBase,
        }

        for case in [
            Case::Unchanged,
            Case::OutcomeUnclear,
            Case::SyncUnclear,
            Case::RunUnchangedAfterFreshBase,
        ] {
            let temp = tempfile::tempdir().unwrap();
            let target = std::fs::canonicalize(temp.path()).unwrap().join("ziel");
            std::fs::create_dir(&target).unwrap();
            let base = target.join(".doppeldecker-quarantine");
            let conflict_path = target.join("datei.txt");
            std::fs::write(&conflict_path, b"bestaetigtes-altziel").unwrap();
            let vfs = QueueConflictRaceVfs::new(false);
            match case {
                Case::Unchanged => {
                    vfs.fail_quarantine_base_create(QuarantineRunCreateFailure::Unchanged)
                }
                Case::OutcomeUnclear => {
                    vfs.fail_quarantine_base_create(QuarantineRunCreateFailure::OutcomeUnclear)
                }
                Case::SyncUnclear => vfs.fail_sync_at(&target),
                Case::RunUnchangedAfterFreshBase => {
                    vfs.fail_quarantine_run_create(QuarantineRunCreateFailure::Unchanged)
                }
            }
            let conflict = conflict_path.to_str().unwrap().to_owned();
            let proofs =
                capture_file_conflict_proofs(&vfs, std::slice::from_ref(&conflict)).unwrap();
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

            assert_eq!(
                std::fs::read(&conflict_path).unwrap(),
                b"bestaetigtes-altziel"
            );
            match case {
                Case::Unchanged => {
                    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
                    assert!(recovery.is_none());
                    assert!(!base.exists());
                }
                Case::OutcomeUnclear | Case::SyncUnclear => {
                    assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
                    let recovery =
                        recovery.expect("sichtbare Basis braucht strukturiertes Recovery");
                    assert_eq!(recovery.parked_entries, 0);
                    assert_eq!(recovery.quarantine_run, base.to_str().unwrap());
                    assert!(base.is_dir());
                    assert!(error.to_string().contains(&base.display().to_string()));
                    assert_eq!(std::fs::read_dir(&base).unwrap().count(), 0);
                }
                Case::RunUnchangedAfterFreshBase => {
                    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
                    let recovery = recovery.expect(
                        "die zuvor sichtbar angelegte Basis bleibt eigener Recoveryzustand",
                    );
                    assert_eq!(recovery.parked_entries, 0);
                    assert_eq!(recovery.quarantine_run, base.to_str().unwrap());
                    assert!(base.is_dir());
                    assert_eq!(std::fs::read_dir(&base).unwrap().count(), 0);
                }
            }
        }
    }

    #[test]
    #[cfg(unix)]
    fn queue_start_entfernt_keine_ungebundenen_passenden_tempnamen() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().unwrap();
        let foreign_file = temp.path().join(".operations-queue-fremd.tmp");
        let foreign_target = temp.path().join("fremdes-ziel");
        let foreign_symlink = temp.path().join(".operations-queue-fremd-link.tmp");
        std::fs::write(&foreign_file, b"fremde-datei").unwrap();
        std::fs::write(&foreign_target, b"fremdes-ziel").unwrap();
        symlink(&foreign_target, &foreign_symlink).unwrap();

        let queue = OperationQueue::open(temp.path().join("queue.json")).unwrap();

        assert_eq!(std::fs::read(&foreign_file).unwrap(), b"fremde-datei");
        assert!(std::fs::symlink_metadata(&foreign_symlink)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(std::fs::read(&foreign_target).unwrap(), b"fremdes-ziel");
        drop(queue);
    }

    /// Eine abgelehnte Rückfrage darf die Fensterqueue nicht dauerhaft anhalten.
    ///
    /// Vor `discard_attention` führte aus `AwaitingConfirmation` einzig die
    /// Zustimmung heraus. Wer die neu entdeckte Lage nicht übernehmen wollte,
    /// hatte damit gar keine Wahl: Der Eintrag blieb vorne stehen, blockierte
    /// jeden nachfolgenden Eintrag und überstand auch einen Neustart.
    #[test]
    fn abgelehnte_bestaetigung_gibt_die_queue_frei_ohne_zuzustimmen() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let queue = OperationQueue::open(&path).unwrap();
        let first = queue.enqueue(file_operation("eins")).unwrap();
        let second = queue.enqueue(file_operation("zwei")).unwrap();
        queue.claim_next().unwrap().unwrap();
        queue
            .require_confirmation(
                &first.operation_id,
                QueueAttention::Manual {
                    reason: "Der Plan hat sich geändert".into(),
                    confirmation: "phrase-eins".into(),
                },
            )
            .unwrap();

        // Kein bestehender Weg nimmt den Eintrag aus der Reihenfolge, und der
        // zweite Eintrag kommt dadurch nie an die Reihe.
        for blocked in [
            queue.remove_pending(&first.operation_id),
            queue.move_pending(&first.operation_id, 1),
            queue.retry(&first.operation_id),
            queue.cancel(&first.operation_id, Progress::default()),
            queue.fail(&first.operation_id, Progress::default(), "abgelehnt"),
        ] {
            assert_eq!(blocked.unwrap_err().kind(), io::ErrorKind::InvalidInput);
        }
        assert!(queue.claim_next().unwrap().is_none());
        assert!(!queue.has_runnable());

        queue.discard_attention(&first.operation_id).unwrap();

        let snapshot = queue.snapshot();
        assert_eq!(snapshot.entries[0].state, QueueState::Cancelled);
        assert!(snapshot.entries[0].attention.is_none());
        assert_eq!(
            snapshot.entries[0].error.as_deref(),
            Some(DISCARDED_ATTENTION_ERROR)
        );
        // Der verworfene Eintrag blockiert nicht mehr: Der nächste läuft an.
        assert!(queue.has_runnable());
        assert_eq!(
            queue.claim_next().unwrap().unwrap().operation_id,
            second.operation_id
        );

        // Das Verwerfen ist terminal, aber keine Einbahnstraße: Wer es sich
        // anders überlegt, nimmt den Eintrag über den gewöhnlichen Retry-Weg
        // wieder auf — mit frischer Prüfung und frischer Rückfrage.
        queue.retry(&first.operation_id).unwrap();
        assert_eq!(queue.snapshot().entries[0].state, QueueState::Pending);
    }

    /// Zwei Lagen halten Zustand außerhalb des Journals und dürfen deshalb nicht
    /// still verworfen werden.
    #[test]
    fn verwerfen_weist_remote_vorbereitung_und_offenes_laufjournal_ab() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();

        // Eine wartende Remote-Vorbereitung lebt als Permit und offene Verbindung
        // im Backend-RAM. Sie wird zuerst dort abgebaut; danach ist der Eintrag
        // wieder `Pending` und ganz normal entfernbar.
        let remote_queue = OperationQueue::open(root.join("remote/queue.json")).unwrap();
        let remote = remote_queue.enqueue(file_operation("remote")).unwrap();
        remote_queue.claim_next().unwrap().unwrap();
        remote_queue
            .require_confirmation(
                &remote.operation_id,
                QueueAttention::RemoteRun {
                    reason: "Realmodus bestätigen".into(),
                    confirmation: "laufphrase".into(),
                },
            )
            .unwrap();
        let refused = remote_queue
            .discard_attention(&remote.operation_id)
            .unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(
            remote_queue.snapshot().entries[0].state,
            QueueState::AwaitingConfirmation
        );
        remote_queue
            .discard_remote_preparation(&remote.operation_id)
            .unwrap();
        remote_queue.remove_pending(&remote.operation_id).unwrap();
        assert!(remote_queue.snapshot().entries.is_empty());

        // Ein bidirektionaler Eintrag mit vorhandenem Laufjournal kann bereits
        // echte Teilprojektionen gebunden haben. Ein stilles `Cancelled` würde
        // den einzigen Hinweis darauf löschen.
        let left = root.join("links");
        let right = root.join("rechts");
        std::fs::create_dir(&left).unwrap();
        std::fs::create_dir(&right).unwrap();
        let baseline = root.join("state/paar.json");
        let prepared =
            crate::bidirectional::prepare_local_bidirectional_with_decisions_bound_for_queue(
                &crate::bidirectional::strict_test_queue(&baseline),
                PairId([42; 16]),
                "Verwerfen mit Laufjournal",
                &left,
                &right,
                &baseline,
                &[],
                None,
            )
            .unwrap();
        let bidirectional_queue = OperationQueue::open(root.join("bidi/queue.json")).unwrap();
        let entry = bidirectional_queue
            .enqueue_claimed(QueueOperation::Bidirectional {
                pair_id: PairId([42; 16]),
                pair_name: "Verwerfen mit Laufjournal".into(),
                left: local_bidirectional_endpoint(&left),
                right: local_bidirectional_endpoint(&right),
                baseline_path: baseline.to_string_lossy().into_owned(),
                resolutions: Vec::new(),
                expected_baseline_digest: prepared.preview().plan.baseline_digest,
                expected_plan_digest: prepared.preview().plan.plan_digest,
            })
            .unwrap();
        bidirectional_queue
            .require_confirmation(
                &entry.operation_id,
                QueueAttention::Manual {
                    reason: "Zweitscan weicht ab".into(),
                    confirmation: "phrase-bidi".into(),
                },
            )
            .unwrap();
        let refused = bidirectional_queue
            .discard_attention(&entry.operation_id)
            .unwrap_err();
        assert_eq!(
            crate::error::error_code(&refused),
            crate::ErrorCode::OutcomeUnclear
        );
        assert_eq!(
            bidirectional_queue.snapshot().entries[0].state,
            QueueState::AwaitingConfirmation
        );
        drop(prepared);
    }
