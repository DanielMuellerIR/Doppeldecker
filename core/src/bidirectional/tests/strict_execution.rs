    #[test]
    fn altes_webdav_laufjournal_ohne_root_etag_verlangt_neuplanung() {
        let fixture = Fixture::new();
        let baseline_path = fixture._temp.path().join("state/pair.json");
        let prepared = prepare_local_bidirectional(
            PairId([44; 16]),
            "Altes WebDAV-Journal",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        let path = prepared.store.run_journal_path();
        drop(prepared);
        let webdav_root = RootIdentity::WebDav(crate::remote::WebDavRootIdentity {
            server: crate::remote::WebDavServerIdentity {
                origin: "https://dav.example.test".into(),
                certificate: crate::remote::WebDavCertificatePin { sha256: [1; 32] },
                account_digest: [2; 32],
                canonical_root: "/daten".into(),
                dav_header_digest: [3; 32],
                server_header_digest: [4; 32],
                legacy_server_header_digests: Vec::new(),
            },
            virtual_root: "/daten".into(),
            root_etag: "\"root-1\"".into(),
            namespace_only: false,
            session_generation: 1,
        });
        let mut legacy_root = serde_json::to_value(webdav_root).unwrap();
        legacy_root["identity"]
            .as_object_mut()
            .unwrap()
            .remove("root_etag");
        let mut journal: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        journal["plan"]["left_root_identity"] = legacy_root;
        std::fs::write(&path, serde_json::to_vec(&journal).unwrap()).unwrap();

        let error = load_bidirectional_run_journal(&baseline_path).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("Älteres WebDAV-Laufjournal"));
        assert!(error.to_string().contains("vor der ersten Projektion"));
        assert!(
            path.exists(),
            "Laufjournal muss für Sichtprüfung erhalten bleiben"
        );
    }

    #[test]
    fn altes_webdav_laufjournal_mit_teilwirkung_verlangt_manuelle_recovery() {
        let fixture = Fixture::new();
        let baseline_path = fixture._temp.path().join("state/partial-webdav.json");
        let pair = PairId([45; 16]);
        prepare_and_run(&fixture, pair, &baseline_path, false);
        std::fs::write(fixture.left.join("neu.txt"), b"neu").unwrap();
        let prepared = prepare_local_bidirectional(
            pair,
            "Partielles WebDAV-Journal",
            &fixture.left,
            &fixture.right,
            &baseline_path,
        )
        .unwrap();
        let path = prepared.store.run_journal_path();
        drop(prepared);
        let webdav_root = RootIdentity::WebDav(crate::remote::WebDavRootIdentity {
            server: crate::remote::WebDavServerIdentity {
                origin: "https://dav.example.test".into(),
                certificate: crate::remote::WebDavCertificatePin { sha256: [1; 32] },
                account_digest: [2; 32],
                canonical_root: "/daten".into(),
                dav_header_digest: [3; 32],
                server_header_digest: [4; 32],
                legacy_server_header_digests: Vec::new(),
            },
            virtual_root: "/daten".into(),
            root_etag: "\"root-1\"".into(),
            namespace_only: false,
            session_generation: 1,
        });
        let mut legacy_root = serde_json::to_value(webdav_root).unwrap();
        legacy_root["identity"]
            .as_object_mut()
            .unwrap()
            .remove("root_etag");
        let mut journal: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        journal["plan"]["left_root_identity"] = legacy_root;
        journal["state"] = serde_json::Value::String("running".into());
        let projections = journal["projections"].as_array_mut().unwrap();
        assert!(!projections.is_empty());
        projections[0]["state"] = serde_json::Value::String("committed".into());
        std::fs::write(&path, serde_json::to_vec(&journal).unwrap()).unwrap();

        let error = load_bidirectional_run_journal(&baseline_path).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("Teilwirkungen"));
        assert!(error.to_string().contains("manuell prüfen"));
        assert!(error
            .to_string()
            .contains("weder fortsetzen noch neu planen"));
        assert!(path.exists());
    }
    fn registry_neighbor(
        queue: &crate::OperationQueue,
        root: &Path,
    ) -> crate::local_staging::NeighborStaging {
        let (mut owner, _, _) = queue.ftps_owner(None).unwrap();
        owner
            .queue
            .set_file_name("operations-queue-other-window.json");
        let target = root.join("transferziel");
        let intent = crate::local_staging::NeighborStaging::create(&owner, &target, None)
            .unwrap()
            .unwrap();
        intent.candidate(&root.join("angefangener-inhalt")).unwrap();
        intent
    }

    fn registry_prepare(
        queue: &crate::OperationQueue,
        fixture: &Fixture,
        baseline: &Path,
    ) -> PreparedLocalBidirectionalRun {
        super::prepare_local_bidirectional_with_decisions_bound_for_queue(
            queue,
            PairId([202; 16]),
            "Registrytest",
            &fixture.left,
            &fixture.right,
            baseline,
            &[],
            None,
        )
        .unwrap()
    }

    #[test]
    fn strict_registry_privater_stage_aller_fenster_stoppt_planung_ohne_namensfilter() {
        for on_left in [true, false] {
            for crashed in [true, false] {
                let fixture = Fixture::new();
                let baseline = fixture._temp.path().join("state/pair.json");
                let queue = fixture_queue(&baseline);
                let root = if on_left {
                    &fixture.left
                } else {
                    &fixture.right
                };
                std::fs::set_permissions(
                    root,
                    <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o700),
                )
                .unwrap();
                let (mut owner, _, _) = queue.ftps_owner(None).unwrap();
                owner
                    .queue
                    .set_file_name("operations-queue-other-window.json");
                let held_root = crate::local_fs::RootHandle::open_nofollow(root).unwrap();
                let stage = crate::local_staging::LocalStaging::create(
                    Some(&held_root),
                    None,
                    &root.join("datei"),
                    None,
                    Some(&owner),
                    None,
                )
                .unwrap()
                .unwrap();
                let payload = stage.candidate(&root.join("datei"), "copy").unwrap();
                write(&payload, "angefangene Nutzdaten");
                let stage = if crashed {
                    drop(stage);
                    None
                } else {
                    Some(stage)
                };
                let error = super::prepare_local_bidirectional_with_decisions_bound_for_queue(
                    &queue,
                    PairId([202; 16]),
                    "Registrytest",
                    &fixture.left,
                    &fixture.right,
                    &baseline,
                    &[],
                    None,
                )
                .err()
                .expect("Bekannter privater Arbeitsbaum darf nicht in den Plan gelangen");
                assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
                assert!(!crate::error::recovery_paths(&error).is_empty());
                assert_eq!(std::fs::read(&payload).unwrap(), b"angefangene Nutzdaten");
                assert!(!baseline.exists());
                assert!(!baseline.with_extension("run.json").exists());
                assert_eq!(
                    std::fs::read_dir(if on_left {
                        &fixture.right
                    } else {
                        &fixture.left
                    })
                    .unwrap()
                    .count(),
                    0
                );
                drop(stage);
            }
        }
        let fixture = Fixture::new();
        let baseline = fixture._temp.path().join("state/lookalike.json");
        prepare_and_run(&fixture, PairId([202; 16]), &baseline, false);
        write(
            &fixture.left.join(".doppeldecker-stage-benutzerdaten"),
            "normaler Inhalt",
        );
        prepare_and_run(&fixture, PairId([202; 16]), &baseline, false);
        assert_eq!(
            std::fs::read(fixture.right.join(".doppeldecker-stage-benutzerdaten")).unwrap(),
            b"normaler Inhalt"
        );
    }

    #[test]
    fn strict_registry_aktiver_transfer_sperrt_auch_vor_sichtbarer_datei() {
        for on_left in [true, false] {
            let fixture = Fixture::new();
            let baseline = fixture._temp.path().join("state/pair.json");
            let queue = fixture_queue(&baseline);
            let root = if on_left {
                &fixture.left
            } else {
                &fixture.right
            };
            let intent = registry_neighbor(&queue, root);
            assert!(!root.join("angefangener-inhalt").exists());
            let error = super::prepare_local_bidirectional_with_decisions_bound_for_queue(
                &queue,
                PairId([202; 16]),
                "Registrytest",
                &fixture.left,
                &fixture.right,
                &baseline,
                &[],
                None,
            )
            .err()
            .expect("Die aktive Lease muss vor Journal und Probe sperren");
            assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
            assert!(crate::error::recovery_paths(&error)
                .iter()
                .any(|path| Path::new(path) == root.join("angefangener-inhalt")));
            intent.finish().unwrap();
            registry_prepare(&queue, &fixture, &baseline)
                .discard()
                .unwrap();
        }
    }

    #[test]
    fn strict_registry_drift_und_aba_nach_permit_stoppen_vor_erster_wirkung() {
        for aba in [false, true] {
            let fixture = Fixture::new();
            let baseline = fixture._temp.path().join("state/pair.json");
            prepare_and_run(&fixture, PairId([202; 16]), &baseline, false);
            let old_baseline = std::fs::read(&baseline).unwrap();
            write(&fixture.left.join("neu"), "links");
            let queue = fixture_queue(&baseline);
            let run = registry_prepare(&queue, &fixture, &baseline)
                .confirm_effects(true)
                .unwrap();
            let intent = registry_neighbor(&queue, &fixture.left);
            if aba {
                intent.finish().unwrap();
            }
            let error = run
                .execute(&crate::Cancel::new(), &mut ignore_progress)
                .unwrap_err();
            assert_eq!(
                crate::error_code(&error),
                if aba {
                    crate::ErrorCode::PlanDrift
                } else {
                    crate::ErrorCode::OutcomeUnclear
                }
            );
            assert!(!fixture.right.join("neu").exists());
            assert_eq!(std::fs::read(&baseline).unwrap(), old_baseline);
            assert!(load_bidirectional_run_journal(&baseline).unwrap().is_some());
        }
    }

    #[test]
    fn strict_registry_spaeter_transfer_stoppt_folgeprojektion_und_baseline() {
        for second_projection in [false, true] {
            let fixture = Fixture::new();
            let baseline = fixture._temp.path().join("state/pair.json");
            prepare_and_run(&fixture, PairId([202; 16]), &baseline, false);
            let old_baseline = std::fs::read(&baseline).unwrap();
            write(&fixture.left.join("von-links"), "links");
            if second_projection {
                write(&fixture.right.join("von-rechts"), "rechts");
            }
            let queue = fixture_queue(&baseline);
            let run = registry_prepare(&queue, &fixture, &baseline)
                .confirm_effects(true)
                .unwrap();
            let mut intent = None;
            let error = run
                .execute(&crate::Cancel::new(), &mut |progress| {
                    if progress.phase == "done" && intent.is_none() {
                        intent = Some(registry_neighbor(&queue, &fixture.left));
                    }
                })
                .unwrap_err();
            assert!(
                intent.is_some(),
                "Die erste echte Projektion muss committed sein"
            );
            assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
            assert_eq!(
                std::fs::read(fixture.right.join("von-links")).unwrap(),
                b"links"
            );
            assert!(!fixture.left.join("von-rechts").exists());
            assert_eq!(std::fs::read(&baseline).unwrap(), old_baseline);
            assert!(load_bidirectional_run_journal(&baseline).unwrap().is_some());
        }
    }

    #[test]
    fn strict_registry_alte_ownerreste_sperren_resume_und_rollback_ohne_journalaenderung() {
        for rollback in [false, true] {
            let fixture = Fixture::new();
            let baseline = fixture._temp.path().join("state/pair.json");
            prepare_and_run(&fixture, PairId([202; 16]), &baseline, false);
            let old_baseline = std::fs::read(&baseline).unwrap();
            write(&fixture.left.join("neu"), "links");
            let queue = fixture_queue(&baseline);
            let LocalBidirectionalRun {
                staging,
                store,
                runs,
                ..
            } = registry_prepare(&queue, &fixture, &baseline)
                .confirm_effects(true)
                .unwrap();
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
            let owner = staging.owner().clone();
            let intent = crate::local_staging::NeighborStaging::create(
                &owner,
                &fixture.right.join("transferziel"),
                None,
            )
            .unwrap()
            .unwrap();
            let candidate = fixture.right.join("alter-eigener-rest");
            intent.candidate(&candidate).unwrap();
            write(&candidate, "bewusst bewahren");
            drop(intent);
            drop(store);
            drop(staging);
            let old_journal = std::fs::read(baseline.with_extension("run.json")).unwrap();
            let error = if rollback {
                super::prepare_local_bidirectional_rollback_for_queue(
                    &queue,
                    "Registrytest",
                    &fixture.left,
                    &fixture.right,
                    &baseline,
                )
                .err()
                .unwrap()
            } else {
                super::prepare_resume_local_bidirectional_for_queue(
                    &queue,
                    "Registrytest",
                    &fixture.left,
                    &fixture.right,
                    &baseline,
                )
                .err()
                .unwrap()
            };
            assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
            assert_eq!(std::fs::read(&baseline).unwrap(), old_baseline);
            assert_eq!(
                std::fs::read(baseline.with_extension("run.json")).unwrap(),
                old_journal
            );
            assert_eq!(std::fs::read(&candidate).unwrap(), b"bewusst bewahren");
            assert_eq!(std::fs::read(fixture.right.join("neu")).unwrap(), b"links");
        }
    }
    #[test]
    fn strict_registry_abschlussscan_erkennt_aba_vor_erstbaseline() {
        let fixture = Fixture::new();
        write(&fixture.left.join("gleich"), "gleich");
        write(&fixture.right.join("gleich"), "gleich");
        let baseline = fixture._temp.path().join("state/pair.json");
        let queue = Arc::new(fixture_queue(&baseline));
        let mut run = registry_prepare(&queue, &fixture, &baseline)
            .confirm_effects(true)
            .unwrap();
        assert!(run.runs.is_empty());
        let triggered = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let observed = triggered.clone();
        let root = fixture.left.clone();
        run.left_vfs = Arc::new(SnapshotFaultVfs {
            inner: LocalVfs::rooted(fixture.left.parent().unwrap()).unwrap(),
            payload: None,
            bytes_read: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            failed_sync: None,
            scan_failure: None,
            on_root: Some(Arc::new(move || {
                if !observed.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    // Der Baum bleibt unverändert, die relevante Registry durchläuft
                    // innerhalb des Scans dennoch einen vollständigen Start/End-Zyklus.
                    registry_neighbor(&queue, &root).finish().unwrap();
                }
            })),
        });
        let error = run
            .execute(&crate::Cancel::new(), &mut ignore_progress)
            .unwrap_err();
        assert!(triggered.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(crate::error_code(&error), crate::ErrorCode::PlanDrift);
        assert!(!baseline.exists());
        let journal = load_bidirectional_run_journal(&baseline).unwrap().unwrap();
        assert_ne!(journal.state, BidirectionalRunState::BaselineCommitted);
        assert!(journal.committed_baseline_digest.is_none());
    }
    struct DirectLocalSecrets;
    impl crate::SecretResolver for DirectLocalSecrets {
        fn resolve(&self, _: &crate::KeychainSecretReference) -> io::Result<crate::SecretString> {
            panic!("Lokaler Directtest darf keine Secrets auflösen");
        }
    }

    fn direct_test_operation(
        fixture: &Fixture,
        baseline: &Path,
        prepared: &PreparedLocalBidirectionalRun,
    ) -> crate::QueueOperation {
        crate::QueueOperation::Bidirectional {
            pair_id: prepared.preview().plan.pair_id,
            pair_name: "Direct-Frist".into(),
            left: Box::new(crate::BidirectionalQueueEndpoint::Local {
                root: fixture.left.to_string_lossy().into_owned(),
            }),
            right: Box::new(crate::BidirectionalQueueEndpoint::Local {
                root: fixture.right.to_string_lossy().into_owned(),
            }),
            baseline_path: baseline.to_string_lossy().into_owned(),
            resolutions: Vec::new(),
            expected_baseline_digest: prepared.preview().plan.baseline_digest,
            expected_plan_digest: prepared.preview().plan.plan_digest,
        }
    }

    #[test]
    fn strict_direct_reprepare_lehnt_abgelaufene_bestaetigung_vor_uebergang_ab() {
        let fixture = Fixture::new();
        let baseline = fixture._temp.path().join("state/pair.json");
        prepare_and_run(&fixture, PairId([202; 16]), &baseline, false);
        let b1 = std::fs::read(&baseline).unwrap();
        write(&fixture.left.join("neu"), "links");
        let queue = fixture_queue(&baseline);
        let mut prepared = registry_prepare(&queue, &fixture, &baseline);
        prepared.expires_at = std::time::UNIX_EPOCH;
        prepared.preview.expires_at_unix_ms = 0;
        let entry = queue
            .enqueue_claimed(direct_test_operation(&fixture, &baseline, &prepared))
            .unwrap();
        let old_journal = std::fs::read(baseline.with_extension("run.json")).unwrap();
        let error = crate::reprepare_direct_bidirectional_queue_run(
            &queue,
            &entry.operation_id,
            Arc::new(DirectLocalSecrets),
            prepared,
        )
        .err()
        .expect("Abgelaufene Zustimmung darf keine frische Vorbereitung autorisieren");
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert_eq!(std::fs::read(&baseline).unwrap(), b1);
        assert_eq!(
            std::fs::read(baseline.with_extension("run.json")).unwrap(),
            old_journal,
            "Die Fristprüfung muss vor dem Übergang und neuen Proben greifen"
        );
        assert!(!fixture.right.join("neu").exists());
        assert_eq!(
            queue.snapshot().entries[0].state,
            crate::QueueState::Validating
        );
    }

    #[test]
    fn strict_direct_reprepare_behaelt_die_urspruengliche_frist_auch_beim_noop() {
        for copy in [false, true] {
            let fixture = Fixture::new();
            let baseline = fixture._temp.path().join("state/pair.json");
            prepare_and_run(&fixture, PairId([202; 16]), &baseline, false);
            let b1 = std::fs::read(&baseline).unwrap();
            if copy {
                write(&fixture.left.join("neu"), "links");
            }
            let queue = fixture_queue(&baseline);
            let mut prepared = registry_prepare(&queue, &fixture, &baseline);
            let deadline = std::time::SystemTime::now() + std::time::Duration::from_secs(45);
            prepared.expires_at = deadline;
            prepared.preview.expires_at_unix_ms = deadline
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis();
            let old_preview_deadline = prepared.preview().expires_at_unix_ms;
            let entry = queue
                .enqueue_claimed(direct_test_operation(&fixture, &baseline, &prepared))
                .unwrap();
            let fresh = crate::reprepare_direct_bidirectional_queue_run(
                &queue,
                &entry.operation_id,
                Arc::new(DirectLocalSecrets),
                prepared,
            )
            .unwrap();
            assert_eq!(fresh.preview().expires_at_unix_ms, old_preview_deadline);
            assert_eq!(fresh.expires_at, deadline);
            let run = fresh.confirm_effects(true).unwrap();
            queue.mark_running(&entry.operation_id).unwrap();
            let stats = run
                .execute(&crate::Cancel::new(), &mut ignore_progress)
                .unwrap();
            if !copy {
                assert!(!stats.baseline_committed);
                assert!(stats.runs.is_empty());
                assert_eq!(std::fs::read(&baseline).unwrap(), b1);
                assert_eq!(
                    classify_bidirectional_run_recovery(&baseline).unwrap(),
                    BidirectionalRunRecovery::CompletionCleanup
                );
            }
            queue
                .finish_bidirectional_after_effect(
                    &entry.operation_id,
                    false,
                    crate::Progress::default(),
                )
                .unwrap();
            queue
                .finish_bidirectional_completion_recovery(&entry.operation_id)
                .unwrap();
            assert_eq!(
                queue.snapshot().entries[0].state,
                crate::QueueState::Completed
            );
            assert!(!baseline.with_extension("run.json").exists());
            if !copy {
                assert_eq!(std::fs::read(&baseline).unwrap(), b1);
            }
        }
    }

    #[test]
    fn strict_queueworker_noop_beendet_ohne_baseline_oder_dateiwirkung() {
        let fixture = Fixture::new();
        for name in ["eins", "zwei", "drei"] {
            write(&fixture.left.join(name), name);
            write(&fixture.right.join(name), name);
        }
        let baseline = fixture._temp.path().join("state/pair.json");
        prepare_and_run(&fixture, PairId([202; 16]), &baseline, false);
        let b1 = std::fs::read(&baseline).unwrap();
        let queue = fixture_queue(&baseline);
        let prepared = registry_prepare(&queue, &fixture, &baseline);
        assert!(
            !prepared.journal_required,
            "Reine Vorschau ohne echten Queueentry bleibt journallos"
        );
        let entry = queue
            .enqueue(direct_test_operation(&fixture, &baseline, &prepared))
            .unwrap();
        prepared.finish_enqueue_transition().unwrap();
        drop(prepared);
        let claimed = queue.claim_next().unwrap().unwrap();
        let crate::BidirectionalQueuePreparation::Ready(prepared) =
            crate::prepare_bidirectional_queue_entry(&queue, claimed, Arc::new(DirectLocalSecrets))
                .unwrap()
        else {
            panic!("Unveränderter Noopplan darf nicht driften");
        };
        let crate::QueueExecutionResult::Bidirectional(stats) =
            crate::execute_prepared_bidirectional_queue_entry_effects(
                &queue,
                *prepared,
                true,
                &crate::Cancel::new(),
                &mut ignore_progress,
            )
            .unwrap()
        else {
            panic!("Falsche Ausführungsklasse");
        };
        assert!(!stats.baseline_committed);
        assert!(
            stats.runs.is_empty(),
            "Noop führt keine Datei- oder Byteprojektion aus"
        );
        assert_eq!(std::fs::read(&baseline).unwrap(), b1);
        assert_eq!(queue.snapshot().entries[0].operation_id, entry.operation_id);
        assert_eq!(
            queue.snapshot().entries[0].state,
            crate::QueueState::Completed
        );
        assert!(!baseline.with_extension("run.json").exists());
        for root in [&fixture.left, &fixture.right] {
            let names = std::fs::read_dir(root)
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect::<BTreeSet<_>>();
            assert_eq!(
                names,
                ["eins", "zwei", "drei"]
                    .into_iter()
                    .map(std::ffi::OsString::from)
                    .collect()
            );
        }
    }
    #[test]
    fn strict_deadline_confirm_stoppt_nach_fristablauf_im_abschlussscan() {
        for copy in [false, true] {
            let fixture = Fixture::new();
            let baseline = fixture._temp.path().join("state/pair.json");
            prepare_and_run(&fixture, PairId([202; 16]), &baseline, false);
            let b1 = std::fs::read(&baseline).unwrap();
            if copy {
                write(&fixture.left.join("neu"), "links");
            }
            let queue = fixture_queue(&baseline);
            let preview = registry_prepare(&queue, &fixture, &baseline);
            let entry = queue
                .enqueue_claimed(direct_test_operation(&fixture, &baseline, &preview))
                .unwrap();
            let mut prepared = crate::reprepare_direct_bidirectional_queue_run(
                &queue,
                &entry.operation_id,
                Arc::new(DirectLocalSecrets),
                preview,
            )
            .unwrap();
            let deadline = std::time::SystemTime::now() + std::time::Duration::from_secs(1);
            prepared.limit_confirmation_deadline(deadline).unwrap();
            let scanned = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let observed = scanned.clone();
            prepared.left_vfs = Arc::new(SnapshotFaultVfs {
                inner: LocalVfs::rooted(fixture.left.parent().unwrap()).unwrap(),
                payload: None,
                bytes_read: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                failed_sync: None,
                scan_failure: None,
                on_root: Some(Arc::new(move || {
                    observed.store(true, std::sync::atomic::Ordering::SeqCst);
                    if let Ok(remaining) = deadline.duration_since(std::time::SystemTime::now()) {
                        std::thread::sleep(remaining + std::time::Duration::from_millis(5));
                    }
                })),
            });
            let error = prepared
                .confirm_effects(true)
                .err()
                .expect("Ein rechtzeitig begonnener Scan darf nach Fristende keinen Lauf ausgeben");
            assert!(scanned.load(std::sync::atomic::Ordering::SeqCst));
            assert_eq!(error.kind(), io::ErrorKind::TimedOut);
            assert_eq!(std::fs::read(&baseline).unwrap(), b1);
            assert!(!fixture.right.join("neu").exists());
        }
    }

    #[test]
    fn strict_deadline_innere_permits_sperren_verspaeteten_ersten_dateistart() {
        let fixture = Fixture::new();
        let baseline = fixture._temp.path().join("state/pair.json");
        prepare_and_run(&fixture, PairId([202; 16]), &baseline, false);
        let b1 = std::fs::read(&baseline).unwrap();
        write(&fixture.left.join("neu"), "links");
        let queue = fixture_queue(&baseline);
        let preview = registry_prepare(&queue, &fixture, &baseline);
        let entry = queue
            .enqueue_claimed(direct_test_operation(&fixture, &baseline, &preview))
            .unwrap();
        let mut prepared = crate::reprepare_direct_bidirectional_queue_run(
            &queue,
            &entry.operation_id,
            Arc::new(DirectLocalSecrets),
            preview,
        )
        .unwrap();
        assert!(!prepared.prepared_runs.is_empty());
        let deadline = std::time::SystemTime::now() + std::time::Duration::from_secs(1);
        prepared.limit_confirmation_deadline(deadline).unwrap();
        let run = prepared.confirm_effects(true).unwrap();
        if let Ok(remaining) = deadline.duration_since(std::time::SystemTime::now()) {
            std::thread::sleep(remaining + std::time::Duration::from_millis(5));
        }
        let error = run
            .execute(&crate::Cancel::new(), &mut ignore_progress)
            .expect_err("Ein inneres Permit darf die alte Directfrist nicht verlängern");
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert_eq!(std::fs::read(&baseline).unwrap(), b1);
        assert!(!fixture.right.join("neu").exists());
    }

    fn strict_deadline_wait_until_expired(deadline: std::time::SystemTime) {
        if let Ok(remaining) = deadline.duration_since(std::time::SystemTime::now()) {
            std::thread::sleep(remaining + std::time::Duration::from_millis(5));
        }
    }

    fn strict_deadline_type_swap_preparation(
        fixture: &Fixture,
        baseline: &Path,
    ) -> PreparedLocalBidirectionalRun {
        write(&fixture.left.join("knoten"), "gewinner");
        std::fs::create_dir(fixture.right.join("knoten")).unwrap();
        write(&fixture.right.join("knoten/kind"), "verlierer");
        prepare_local_bidirectional_with_decisions(
            PairId([211; 16]),
            "Frist-Typwechsel",
            &fixture.left,
            &fixture.right,
            baseline,
            &[resolution("knoten", ConflictDecision::KeepLeft)],
        )
        .unwrap()
    }

    #[test]
    fn typwechsel_stoppt_bei_neuer_sicherung_nach_der_vorkopie() {
        let fixture = Fixture::new();
        let baseline = fixture._temp.path().join("state/pair.json");
        let prepared = strict_deadline_type_swap_preparation(&fixture, &baseline);
        let phrase = prepared.preview().confirmation_phrase.clone();
        let mut run = prepared.confirm(&phrase, true).unwrap();
        let backup = fixture.right.join("knoten/.doppeldecker-quarantine");
        let create = backup.clone();
        run.left_vfs = Arc::new(SnapshotFaultVfs {
            inner: LocalVfs::rooted(fixture.left.parent().unwrap()).unwrap(),
            payload: None,
            bytes_read: Arc::default(),
            failed_sync: None,
            scan_failure: None,
            on_root: Some(Arc::new(move || {
                std::fs::create_dir_all(&create).unwrap();
                write(&create.join("alt"), "Sicherung");
            })),
        });
        let error = run.execute(&crate::Cancel::new(), &mut ignore_progress).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert_eq!(std::fs::read(backup.join("alt")).unwrap(), b"Sicherung");
        assert_eq!(std::fs::read(fixture.right.join("knoten/kind")).unwrap(), b"verlierer");
    }

    #[test]
    fn strict_deadline_typwechsel_startet_nicht_nach_abgeschlossener_vorkopie() {
        let fixture = Fixture::new();
        let baseline = fixture._temp.path().join("state/pair.json");
        let mut prepared = strict_deadline_type_swap_preparation(&fixture, &baseline);
        let deadline = std::time::SystemTime::now() + std::time::Duration::from_secs(1);
        prepared.limit_confirmation_deadline(deadline).unwrap();
        let phrase = prepared.preview().confirmation_phrase.clone();
        let mut run = prepared.confirm(&phrase, true).unwrap();
        assert_eq!(run.expires_at, deadline);
        assert_eq!(run.run_ordinals, vec![0]);
        assert_eq!(run.deferred_run_ordinals, vec![1]);
        let visited = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let hook_visited = visited.clone();
        // Diese Sicht wird erst nach der bereits bestätigten Vorkopie verwendet.
        // Der vorgeschaltete Kontext-/Scanweg verbraucht den Rest der Freigabe.
        run.left_vfs = Arc::new(SnapshotFaultVfs {
            inner: LocalVfs::rooted(fixture.left.parent().unwrap()).unwrap(),
            payload: None,
            bytes_read: Arc::default(),
            failed_sync: None,
            scan_failure: None,
            on_root: Some(Arc::new(move || {
                hook_visited.store(true, std::sync::atomic::Ordering::SeqCst);
                strict_deadline_wait_until_expired(deadline);
            })),
        });
        let error = run
            .execute(&crate::Cancel::new(), &mut ignore_progress)
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(visited.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(
            std::fs::read(fixture.left.join("knoten")).unwrap(),
            b"gewinner"
        );
        assert_eq!(
            std::fs::read(fixture.right.join("knoten/kind")).unwrap(),
            b"verlierer"
        );
        let journal = load_bidirectional_run_journal(&baseline).unwrap().unwrap();
        assert_eq!(
            journal.projections[0].state,
            BidirectionalProjectionState::Committed
        );
        assert_eq!(
            journal.projections[1].state,
            BidirectionalProjectionState::Prepared
        );
        assert!(journal.type_swap_step.is_none());
        let BidirectionalProjectionKind::TypeSwap { staging_path, .. } =
            &journal.projections[1].projection
        else {
            panic!()
        };
        assert_eq!(
            std::fs::read(fixture.right.join(staging_path.to_path_buf().unwrap())).unwrap(),
            b"gewinner"
        );
        assert!(
            !baseline.exists(),
            "Keine neue Baseline trotz unvollständigem Lauf"
        );
    }

    #[test]
    fn strict_deadline_typwechsel_innenscan_darf_keinen_datentausch_nach_fristende_starten() {
        let fixture = Fixture::new();
        let baseline = fixture._temp.path().join("state/pair.json");
        let mut prepared = strict_deadline_type_swap_preparation(&fixture, &baseline);
        let deadline = std::time::SystemTime::now() + std::time::Duration::from_secs(1);
        prepared.limit_confirmation_deadline(deadline).unwrap();
        let phrase = prepared.preview().confirmation_phrase.clone();
        let run = prepared.confirm(&phrase, true).unwrap();
        let LocalBidirectionalRun {
            staging,
            left_root,
            right_root,
            left_vfs,
            right_vfs,
            store,
            runs,
            run_ordinals,
            deferred_run_ordinals,
            expires_at,
            ..
        } = run;
        assert_eq!(expires_at, deadline);
        assert_eq!(run_ordinals, vec![0]);
        assert_eq!(deferred_run_ordinals, vec![1]);
        store
            .update_run_journal(|journal| {
                journal.state = BidirectionalRunState::Running;
                journal.projections[0].state = BidirectionalProjectionState::Running;
                Ok(())
            })
            .unwrap();
        let first = runs
            .into_iter()
            .next()
            .unwrap()
            .execute(&crate::Cancel::new(), &mut ignore_progress)
            .unwrap();
        store
            .update_run_journal(|journal| {
                journal.projections[0].state = BidirectionalProjectionState::Committed;
                journal.projections[0].quarantine = first.quarantine.clone();
                journal.projections[1].state = BidirectionalProjectionState::Running;
                Ok(())
            })
            .unwrap();
        let before = store.load_run_journal().unwrap().unwrap();
        let parent_names = || {
            std::fs::read_dir(fixture.right.parent().unwrap())
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect::<BTreeSet<_>>()
        };
        let names = parent_names();
        let visited = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let hook_visited = visited.clone();
        let observed_left = SnapshotFaultVfs {
            inner: LocalVfs::rooted(fixture.left.parent().unwrap()).unwrap(),
            payload: None,
            bytes_read: Arc::default(),
            failed_sync: None,
            scan_failure: None,
            on_root: Some(Arc::new(move || {
                hook_visited.store(true, std::sync::atomic::Ordering::SeqCst);
                strict_deadline_wait_until_expired(deadline);
            })),
        };
        let error = execute_local_type_swap_projection(
            &store,
            1,
            deadline,
            LocalEndpointPair {
                staging_guard: &staging,
                left_vfs: &observed_left,
                left_root: &left_root,
                right_vfs: right_vfs.as_ref(),
                right_root: &right_root,
            },
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(visited.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(store.load_run_journal().unwrap().unwrap(), before);
        assert_eq!(
            parent_names(),
            names,
            "Kein neues Quarantänesetup nach dem Scan"
        );
        assert_eq!(
            std::fs::read(right_root.join("knoten/kind")).unwrap(),
            b"verlierer"
        );
        assert_eq!(
            std::fs::read(left_root.join("knoten")).unwrap(),
            b"gewinner"
        );
        assert!(!baseline.exists());
        drop(left_vfs);
    }

    #[test]
    fn strict_deadline_frische_loeschvorbereitung_bekommt_keine_neue_freigabe() {
        let fixture = Fixture::new();
        for root in [&fixture.left, &fixture.right] {
            write(&root.join("alt"), "gebunden");
        }
        let baseline = fixture._temp.path().join("state/pair.json");
        let pair = PairId([212; 16]);
        prepare_and_run(&fixture, pair, &baseline, false);
        let previous_baseline = std::fs::read(&baseline).unwrap();
        write(&fixture.left.join("neu"), "kopiert");
        std::fs::remove_file(fixture.left.join("alt")).unwrap();
        let mut prepared = prepare_local_bidirectional(
            pair,
            "Frist-Löschung",
            &fixture.left,
            &fixture.right,
            &baseline,
        )
        .unwrap();
        assert_eq!(prepared.prepared_run_ordinals, vec![0]);
        assert_eq!(prepared.deferred_run_ordinals, vec![1]);
        let deadline = std::time::SystemTime::now() + std::time::Duration::from_secs(1);
        prepared.limit_confirmation_deadline(deadline).unwrap();
        let phrase = prepared.preview().confirmation_phrase.clone();
        let mut run = prepared.confirm(&phrase, true).unwrap();
        assert_eq!(run.expires_at, deadline);
        let journal_path = run.store.run_journal_path();
        let visited = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let hook_visited = visited.clone();
        // Erst nach dem Running-Commit der deferred-Projektion verzögern. Damit
        // liegt der Fristablauf innerhalb ihrer frischen Untervorbereitung.
        run.right_vfs = Arc::new(SnapshotFaultVfs {
            inner: LocalVfs::rooted(fixture.right.parent().unwrap()).unwrap(),
            payload: None,
            bytes_read: Arc::default(),
            failed_sync: None,
            scan_failure: None,
            on_root: Some(Arc::new(move || {
                let journal: BidirectionalRunJournal =
                    serde_json::from_slice(&std::fs::read(&journal_path).unwrap()).unwrap();
                if journal.projections[1].state == BidirectionalProjectionState::Running {
                    hook_visited.store(true, std::sync::atomic::Ordering::SeqCst);
                    strict_deadline_wait_until_expired(deadline);
                }
            })),
        });
        let error = run
            .execute(&crate::Cancel::new(), &mut ignore_progress)
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(visited.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(
            std::fs::read(fixture.right.join("neu")).unwrap(),
            b"kopiert"
        );
        assert_eq!(
            std::fs::read(fixture.right.join("alt")).unwrap(),
            b"gebunden"
        );
        assert_eq!(std::fs::read(&baseline).unwrap(), previous_baseline);
        let journal = load_bidirectional_run_journal(&baseline).unwrap().unwrap();
        assert_eq!(
            journal.projections[0].state,
            BidirectionalProjectionState::Committed
        );
        assert_eq!(
            journal.projections[1].state,
            BidirectionalProjectionState::Running
        );
        assert!(journal.projections[1].quarantine.is_none());
    }
