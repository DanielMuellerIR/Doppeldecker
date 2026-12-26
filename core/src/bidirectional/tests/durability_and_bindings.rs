    #[test]
    fn review_rollback_recovery_bestaetigt_keinen_undauerhaften_claim() {
        let fixture = Fixture::new();
        let baseline = fixture._temp.path().join("state/pair.json");
        create_interrupted_sftp_addition(&fixture, PairId([116; 16]), &baseline);
        let (left, right) = sftp_test_endpoints(&fixture);
        let prepared =
            prepare_sftp_bidirectional_rollback("Recovery-fsync", left, right, &baseline).unwrap();
        let phrase = prepared.preview().confirmation_phrase.clone();
        let LocalBidirectionalRollback {
            staging: _staging,
            left_root,
            right_root,
            left_vfs,
            right_vfs,
            store,
            mut journal,
        } = prepared.confirm(&phrase).unwrap();
        let delta = projection_rollback_units(&journal, 0).unwrap().remove(0);
        assert_eq!(delta.side, EndpointSide::Right);
        journal.rollback_step = Some(rollback_step_for_unit(0, 0, &delta).unwrap());
        let mut leases = Vec::new();
        let run = ensure_rollback_quarantine(
            &store,
            &mut journal,
            delta.side,
            right_vfs.as_ref(),
            right_root.parent().unwrap(),
            &right_root,
            &mut leases,
        )
        .unwrap();
        let (_, expected) = expected_maps_after_prefix(&journal, 1).unwrap();
        let vfs = SnapshotFaultVfs {
            inner: LocalVfs::rooted(right_root.parent().unwrap()).unwrap(),
            payload: None,
            bytes_read: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            failed_sync: Some(right_root.clone()),
            scan_failure: None,
            on_root: None,
        };
        assert!(quarantine_rollback_entry(
            &vfs,
            &right_root,
            &run,
            &delta.path,
            delta.after.as_ref().unwrap(),
            &expected
        )
        .is_err());
        let (current_left, current_right) =
            final_local_snapshots(left_vfs.as_ref(), &left_root, &vfs, &right_root).unwrap();
        let error = normalize_rollback_step(
            &mut journal,
            &current_left,
            &current_right,
            1,
            LocalEndpointPair {
                staging_guard: &_staging,
                left_vfs: left_vfs.as_ref(),
                left_root: &left_root,
                right_vfs: &vfs,
                right_root: &right_root,
            },
        )
        .expect_err("Readback allein beweist keinen dauerhaften Rename");
        assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
        assert!(journal.rollback_step.is_some());
        assert_eq!(
            journal.projections[0].state,
            BidirectionalProjectionState::Committed
        );
    }

    #[test]
    fn review_baseline_rename_braucht_nachgeholtes_fsync() {
        let fixture = Fixture::new();
        let snapshots = fixture.snapshots();
        let bindings = fixture.bindings(&snapshots);
        let baseline = BidirectionalBaseline::from_identical_snapshots(
            PairId([117; 16]),
            bindings.0,
            bindings.1,
            &snapshots.0,
            &snapshots.1,
        )
        .unwrap();
        let store = BaselineStore::open(fixture._temp.path().join("state/pair.json")).unwrap();
        let retry = std::cell::Cell::new(false);
        let error = store
            .save_baseline_using(
                &baseline,
                |store, next| {
                    let temp = store.path.with_extension("test-tmp");
                    std::fs::write(&temp, serde_json::to_vec(next).unwrap())?;
                    std::fs::rename(temp, &store.path)?;
                    Err(io::Error::other("Fehler nach wirkendem Baseline-Rename"))
                },
                |_, _| {
                    retry.set(true);
                    Err(io::Error::other("Nachgeholter fsync verweigert"))
                },
            )
            .unwrap_err();
        assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
        assert!(retry.get());
        assert_eq!(store.load().unwrap(), Some(baseline.clone()));
        store
            .save_baseline_using(
                &baseline,
                |_, _| Err(io::Error::other("Antwortverlust")),
                BaselineStore::sync_baseline,
            )
            .unwrap();
    }

    #[test]
    fn review_abschlusscleanup_behaelt_journal_bei_baseline_fsync_fehler() {
        let fixture = Fixture::new();
        let baseline = fixture._temp.path().join("state/pair.json");
        let prepared = prepare_local_bidirectional(
            PairId([118; 16]),
            "Abschluss-fsync",
            &fixture.left,
            &fixture.right,
            &baseline,
        )
        .unwrap();
        let phrase = prepared.preview().confirmation_phrase.clone();
        prepared
            .confirm(&phrase, false)
            .unwrap()
            .execute(&crate::Cancel::new(), &mut ignore_progress)
            .unwrap();
        let before = load_bidirectional_run_journal(&baseline).unwrap().unwrap();
        let error = finish_bidirectional_run_completion_using(&baseline, |_, _| {
            Err(io::Error::other("Baseline-fsync verweigert"))
        })
        .unwrap_err();
        assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
        assert_eq!(
            load_bidirectional_run_journal(&baseline).unwrap(),
            Some(before)
        );
        finish_bidirectional_run_completion(&baseline).unwrap();
        assert!(load_bidirectional_run_journal(&baseline).unwrap().is_none());
    }

    #[test]
    fn review_snapshot_begrenzt_den_tatsaechlichen_datenstrom() {
        for payload in [vec![b'x'; COPY_BUFFER_BYTES * 4], Vec::new()] {
            let fixture = Fixture::new();
            write(&fixture.left.join("a"), "x");
            let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let vfs = SnapshotFaultVfs {
                inner: LocalVfs::rooted(&fixture.left).unwrap(),
                payload: Some(payload),
                bytes_read: count.clone(),
                failed_sync: None,
                scan_failure: None,
                on_root: None,
            };
            let result = build_tree_snapshot(
                &vfs,
                &fixture.left,
                MetadataProfile::Portable,
                SnapshotLimits {
                    max_file_bytes: 1,
                    ..SnapshotLimits::default()
                },
            );
            assert!(
                result.is_err(),
                "Streamgröße darf der gebundenen Dateigröße nicht widersprechen"
            );
            assert!(
                count.load(std::sync::atomic::Ordering::SeqCst) <= 2,
                "höchstens die gebundene Größe plus ein Prüfbyte lesen"
            );
        }
    }

    #[test]
    fn review_rollback_achtet_auf_ausgelassene_und_gebundene_modi() {
        for directory in [false, true] {
            let fixture = Fixture::new();
            let target = fixture.left.join("a");
            if directory {
                std::fs::create_dir(&target).unwrap();
                write(&target.join("child"), "inhalt");
            } else {
                write(&target, "inhalt");
            }
            let relative = BinaryRelativePath(vec![b"a".to_vec()]);
            let mut expected = BTreeMap::new();
            collect_local_subtree(&fixture.left_vfs, &target, &relative, &mut expected).unwrap();
            let bound = expected.clone();
            for entry in expected.values_mut() {
                entry.metadata_digest = portable_metadata_digest(None);
                entry.entry_digest = entry.canonical_digest();
            }
            let parent = fixture.left.parent().unwrap();
            let vfs = LocalVfs::rooted(parent).unwrap();
            let base = parent.join(".doppeldecker-quarantine");
            crate::real_mode::ensure_quarantine_root(&vfs, parent, &base).unwrap();
            let run = crate::real_mode::reserve_quarantine_run_name(&vfs, &base).unwrap();
            let _lease =
                crate::quarantine::start_quarantine_run(&vfs, &run, &fixture.left).unwrap();
            ensure_current_quarantined(
                &vfs,
                &fixture.left,
                &run,
                &relative,
                &expected[&relative],
                None,
                &expected,
            )
            .unwrap();
            ensure_current_quarantined(
                &vfs,
                &fixture.left,
                &run,
                &relative,
                &expected[&relative],
                None,
                &expected,
            )
            .unwrap();
            assert!(!target.exists());
            verify_quarantined_subtree(&vfs, &run.join("a"), &relative, &expected).unwrap();
            vfs.set_mode(&run.join("a"), 0o700).unwrap();
            let mut changed = bound.clone();
            changed.get_mut(&relative).unwrap().metadata_digest =
                portable_metadata_digest(Some(0o600));
            assert!(verify_quarantined_subtree(&vfs, &run.join("a"), &relative, &changed).is_err());
        }
    }

    #[test]
    fn review_rollback_fsync_fehler_erhaelt_wirkung_und_pfade() {
        let fixture = Fixture::new();
        write(&fixture.left.join("a"), "inhalt");
        let parent = fixture.left.parent().unwrap();
        let relative = BinaryRelativePath(vec![b"a".to_vec()]);
        let expected = snapshot_local_entry(&fixture.left_vfs, &fixture.left.join("a")).unwrap();
        let vfs = SnapshotFaultVfs {
            inner: LocalVfs::rooted(parent).unwrap(),
            payload: None,
            bytes_read: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            failed_sync: Some(fixture.left.clone()),
            scan_failure: None,
            on_root: None,
        };
        let base = parent.join(".doppeldecker-quarantine");
        crate::real_mode::ensure_quarantine_root(&vfs, parent, &base).unwrap();
        let run = crate::real_mode::reserve_quarantine_run_name(&vfs, &base).unwrap();
        let _lease = crate::quarantine::start_quarantine_run(&vfs, &run, &fixture.left).unwrap();
        let error = quarantine_rollback_entry(
            &vfs,
            &fixture.left,
            &run,
            &relative,
            &expected,
            &BTreeMap::from([(relative.clone(), expected.clone())]),
        )
        .unwrap_err();
        assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
        assert!(crate::error::recovery_paths(&error)
            .contains(&run.join("a").to_string_lossy().into_owned()));
        assert_eq!(std::fs::read(run.join("a")).unwrap(), b"inhalt");
    }

    #[test]
    fn review_scan_kontext_erhaelt_code_und_recoverypfade() {
        for fault in ["root", "listing"] {
            let fixture = Fixture::new();
            let vfs = SnapshotFaultVfs {
                inner: LocalVfs::rooted(&fixture.left).unwrap(),
                payload: None,
                bytes_read: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                failed_sync: None,
                scan_failure: Some(fault),
                on_root: None,
            };
            let error = build_tree_snapshot(
                &vfs,
                &fixture.left,
                MetadataProfile::Portable,
                SnapshotLimits::default(),
            )
            .unwrap_err();
            assert_eq!(crate::error_code(&error), crate::ErrorCode::ConnectionLost);
            assert_eq!(
                crate::error::recovery_paths(&error),
                vec!["fixture/recovery"]
            );
        }
    }

    #[test]
    fn review_modus_rollback_bestaetigt_erst_nach_fsync() {
        for directory in [false, true] {
            let fixture = Fixture::new();
            let target = fixture.left.join("a");
            if directory {
                std::fs::create_dir(&target).unwrap();
            } else {
                write(&target, "inhalt");
            }
            fixture.left_vfs.set_mode(&target, 0o700).unwrap();
            let before = snapshot_local_entry(&fixture.left_vfs, &target).unwrap();
            fixture.left_vfs.set_mode(&target, 0o600).unwrap();
            let after = snapshot_local_entry(&fixture.left_vfs, &target).unwrap();
            let vfs = SnapshotFaultVfs {
                inner: LocalVfs::rooted(&fixture.left).unwrap(),
                payload: None,
                bytes_read: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                failed_sync: Some(target.clone()),
                scan_failure: None,
                on_root: None,
            };
            let delta = ProjectionDelta {
                side: EndpointSide::Left,
                path: BinaryRelativePath(vec![b"a".to_vec()]),
                before: Some(before.clone()),
                after: Some(after),
            };
            let error = restore_portable_mode(&vfs, &target, &delta).unwrap_err();
            assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
            assert!(snapshot_local_entry(&fixture.left_vfs, &target)
                .unwrap()
                .semantically_equal(&before));
            restore_portable_mode(&fixture.left_vfs, &target, &delta).unwrap();
        }
    }

    struct Fixture {
        _temp: TempDir,
        left: PathBuf,
        right: PathBuf,
        left_vfs: LocalVfs,
        right_vfs: LocalVfs,
    }

    impl Fixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let left = temp.path().join("left");
            let right = temp.path().join("right");
            std::fs::create_dir_all(&left).unwrap();
            std::fs::create_dir_all(&right).unwrap();
            // macOS kanonisiert `/var` zu `/private/var`; das gehaltene VFS erwartet
            // deshalb denselben kanonischen Anzeigenpfad wie der Produktionsassistent.
            let left = std::fs::canonicalize(left).unwrap();
            let right = std::fs::canonicalize(right).unwrap();
            let left_vfs = LocalVfs::rooted(&left).unwrap();
            let right_vfs = LocalVfs::rooted(&right).unwrap();
            Self {
                _temp: temp,
                left,
                right,
                left_vfs,
                right_vfs,
            }
        }

        fn snapshots(&self) -> (TreeSnapshot, TreeSnapshot) {
            (
                build_tree_snapshot(
                    &self.left_vfs,
                    &self.left,
                    MetadataProfile::Portable,
                    SnapshotLimits::default(),
                )
                .unwrap(),
                build_tree_snapshot(
                    &self.right_vfs,
                    &self.right,
                    MetadataProfile::Portable,
                    SnapshotLimits::default(),
                )
                .unwrap(),
            )
        }

        fn bindings(
            &self,
            snapshots: &(TreeSnapshot, TreeSnapshot),
        ) -> (EndpointBinding, EndpointBinding) {
            (
                EndpointBinding::local(&snapshots.0.root_identity).unwrap(),
                EndpointBinding::local(&snapshots.1.root_identity).unwrap(),
            )
        }
    }

    #[test]
    fn ap02_jede_angebotene_erstentscheidung_ist_ausfuehrbar() {
        for scenario in ["one-sided", "files", "type-swap", "equal"] {
            let make = || {
                let fixture = Fixture::new();
                write(&fixture.left.join("konflikt"), "links");
                match scenario {
                    "one-sided" => {}
                    "files" => write(&fixture.right.join("konflikt"), "rechts"),
                    "type-swap" => {
                        std::fs::create_dir(fixture.right.join("konflikt")).unwrap();
                        write(&fixture.right.join("konflikt/kind"), "rechts");
                    }
                    "equal" => write(&fixture.right.join("konflikt"), "links"),
                    _ => unreachable!(),
                }
                fixture
            };
            let fixture = make();
            let pair = PairId([81; 16]);
            let baseline = fixture._temp.path().join("state/pair.json");
            let prepared =
                prepare_local_bidirectional(pair, "AP02", &fixture.left, &fixture.right, &baseline)
                    .unwrap();
            let preview = prepared.preview().clone();
            if scenario == "equal" {
                assert!(preview.conflict_details.is_empty());
            } else {
                assert_eq!(preview.conflict_details.len(), 1);
            }
            if scenario == "one-sided" {
                let view = &preview.conflict_details[0];
                assert!(!view.right.exists);
                assert!(view.skip_blocker.is_some());
                assert!(!view.choices.iter().any(|choice| matches!(
                    choice.decision,
                    ConflictDecision::Skip | ConflictDecision::KeepBoth { .. }
                )));
            }
            prepared.discard().unwrap();
            drop(prepared);
            for choice in preview
                .conflict_details
                .iter()
                .flat_map(|view| &view.choices)
                .filter(|choice| choice.blocker.is_none())
            {
                let fixture = make();
                let baseline = fixture._temp.path().join("state/pair.json");
                let prepared = prepare_local_bidirectional_with_decisions(
                    pair,
                    "AP02",
                    &fixture.left,
                    &fixture.right,
                    &baseline,
                    &[resolution("konflikt", choice.decision.clone())],
                )
                .unwrap();
                assert!(
                    prepared.preview().stage_blocker.is_none(),
                    "{} {:?}: {:?}",
                    scenario,
                    choice.decision,
                    prepared.preview().stage_blocker
                );
                let phrase = prepared.preview().confirmation_phrase.clone();
                prepared
                    .confirm(&phrase, true)
                    .unwrap()
                    .execute(&crate::Cancel::new(), &mut ignore_progress)
                    .unwrap();
                finish_bidirectional_run_completion(&baseline).unwrap();
                assert!(BaselineStore::open(&baseline)
                    .unwrap()
                    .load()
                    .unwrap()
                    .is_some());
            }
        }
    }

    #[test]
    fn spaetere_konfliktentscheidung_bleibt_ueber_frueherer_anteilsgrenze_moeglich() {
        let fixture = Fixture::new();
        for index in 0..20 {
            let name = format!("gleich-{index}");
            write(&fixture.left.join(&name), "gleich");
            write(&fixture.right.join(&name), "gleich");
        }
        write(&fixture.left.join("A.txt"), "A");
        write(&fixture.left.join("B.txt"), "B");
        let baseline = fixture._temp.path().join("state/pair.json");
        let prepared = prepare_local_bidirectional(
            PairId([83; 16]),
            "AP02",
            &fixture.left,
            &fixture.right,
            &baseline,
        )
        .unwrap();
        let before = &prepared.preview().conflict_details;
        assert!(before
            .iter()
            .all(|view| view.choices.iter().any(|choice| matches!(
                choice.decision,
                ConflictDecision::KeepRight
            ) && choice.blocker.is_none())));
        let after = prepared
            .conflict_choices_after_decisions(
                &[resolution("A.txt", ConflictDecision::KeepRight)],
                prepared.preview().plan.plan_digest,
            )
            .unwrap();
        assert_eq!(after.len(), 1);
        assert!(after[0].choices.iter().any(|choice| matches!(
            choice.decision,
            ConflictDecision::KeepRight
        ) && choice.blocker.as_ref().is_none()));
        assert!(prepared
            .conflict_choices_after_decisions(&[], [0; 32])
            .is_err());
        prepared.discard().unwrap();
    }

    #[test]
    fn mehr_als_hundert_typwechsel_bleiben_mit_wirkungsbestaetigung_moeglich() {
        let fixture = Fixture::new();
        let mut resolutions = Vec::new();
        for index in 0..101 {
            let name = format!("konflikt-{index:03}");
            write(&fixture.left.join(&name), "links");
            std::fs::create_dir(fixture.right.join(&name)).unwrap();
            resolutions.push(resolution(&name, ConflictDecision::KeepLeft));
        }
        let baseline = fixture._temp.path().join("state/pair.json");
        let pair = PairId([84; 16]);
        let prepared = prepare_local_bidirectional(
            pair,
            "Typwechselgrenze",
            &fixture.left,
            &fixture.right,
            &baseline,
        )
        .unwrap();
        let choices = prepared
            .conflict_choices_after_decisions(
                &resolutions[..100],
                prepared.preview().plan.plan_digest,
            )
            .unwrap();
        prepared.discard().unwrap();
        drop(prepared);

        let over_limit = prepare_local_bidirectional_with_decisions(
            pair,
            "Typwechselgrenze",
            &fixture.left,
            &fixture.right,
            &baseline,
            &resolutions,
        )
        .unwrap();
        assert!(over_limit.preview().stage_blocker.is_none());
        over_limit.discard().unwrap();
        drop(over_limit);
        assert_eq!(choices.len(), 1);
        assert!(choices[0]
            .choices
            .iter()
            .any(|choice| matches!(choice.decision, ConflictDecision::Skip)));
        assert!(choices[0]
            .choices
            .iter()
            .any(|choice| matches!(choice.decision, ConflictDecision::KeepLeft)));
        assert!(choices[0]
            .choices
            .iter()
            .all(|choice| choice.blocker.is_none()));
        for index in 0..101 {
            let name = format!("konflikt-{index:03}");
            assert_eq!(std::fs::read(fixture.left.join(&name)).unwrap(), b"links");
            assert!(fixture.right.join(&name).is_dir());
        }
    }

    #[test]
    fn ap02_geaenderte_konfliktsnapshots_werden_vor_wirkung_abgelehnt() {
        let fixture = Fixture::new();
        write(&fixture.left.join("bericht.txt"), "links");
        write(&fixture.right.join("bericht.txt"), "rechts");
        let baseline = fixture._temp.path().join("state/pair.json");
        let prepared = prepare_local_bidirectional(
            PairId([82; 16]),
            "AP02",
            &fixture.left,
            &fixture.right,
            &baseline,
        )
        .unwrap();
        let digest = prepared.preview().plan.plan_digest;
        prepared.discard().unwrap();
        drop(prepared);
        write(&fixture.right.join("bericht.txt"), "spaeter");
        let error = prepare_local_bidirectional_with_decisions_bound(
            PairId([82; 16]),
            "AP02",
            &fixture.left,
            &fixture.right,
            &baseline,
            &[resolution("bericht.txt", ConflictDecision::KeepLeft)],
            Some(digest),
        )
        .err()
        .unwrap();
        assert_eq!(crate::error_code(&error), crate::ErrorCode::PlanDrift);
        assert_eq!(
            std::fs::read(fixture.right.join("bericht.txt")).unwrap(),
            b"spaeter"
        );
        assert!(BaselineStore::open(&baseline)
            .unwrap()
            .load_run_journal()
            .unwrap()
            .is_none());
    }

    #[test]
    fn remote_bindung_ignoriert_sitzung_aber_bindet_konto_server_und_root() {
        let identity = |generation| {
            RootIdentity::Sftp(SftpRootIdentity {
                server: SftpServerIdentity {
                    host: "sftp.example.test".into(),
                    port: 22,
                    host_key: SftpHostKeyPin {
                        algorithm: "ssh-ed25519".into(),
                        sha256: [1; 32],
                    },
                    canonical_root: "/daten".into(),
                    sftp_version: 3,
                    extensions_digest: [2; 32],
                },
                virtual_root: "/daten/projekt".into(),
                session_generation: generation,
            })
        };
        let first = EndpointBinding::remote(&identity(1), [3; 32]).unwrap();
        let reconnected = EndpointBinding::remote(&identity(2), [3; 32]).unwrap();
        let other_account = EndpointBinding::remote(&identity(2), [4; 32]).unwrap();
        assert_eq!(first, reconnected);
        assert_ne!(first, other_account);

        let snapshot = TreeSnapshot {
            root_identity: identity(2),
            metadata_profile: MetadataProfile::Portable,
            entries: Vec::new(),
            total_file_bytes: 0,
            protected_parents: BTreeSet::new(),
            snapshot_digest: snapshot_digest(MetadataProfile::Portable, &[], &BTreeSet::new()),
        };
        assert!(!bindings_match_same_snapshot(&first, &other_account, &snapshot).unwrap());

        let RootIdentity::Sftp(mut changed_server) = identity(3) else {
            unreachable!()
        };
        changed_server.server.host_key.sha256 = [5; 32];
        assert_ne!(
            first,
            EndpointBinding::remote(&RootIdentity::Sftp(changed_server), [3; 32]).unwrap()
        );
    }

    #[test]
    fn authentisierte_snapshots_migrieren_alte_ftps_und_webdav_bindungen() {
        let account = [3; 32];
        let ftps_identity = RootIdentity::Ftps(crate::remote::FtpsRootIdentity {
            server: crate::remote::FtpsServerIdentity {
                host: "ftp.example.test".into(),
                port: 21,
                transport_security: crate::remote::FtpTransportSecurity::Plaintext,
                certificate: None,
                canonical_root: "/daten".into(),
                features_digest: [4; 32],
                welcome_digest: [5; 32],
                legacy_welcome_digest: [6; 32],
            },
            virtual_root: "/daten/projekt".into(),
            session_generation: 1,
        });
        let mut legacy_ftps_server = match &ftps_identity {
            RootIdentity::Ftps(value) => value.server.clone(),
            _ => unreachable!(),
        };
        legacy_ftps_server.welcome_digest = legacy_ftps_server.legacy_welcome_digest;
        let legacy_ftps = EndpointBinding::Ftps(RemoteEndpointBinding {
            schema_version: 1,
            canonical_root: "/daten/projekt".into(),
            account_digest: account,
            public_identity_digest: serializable_digest(&(1_u32, "ftps", legacy_ftps_server))
                .unwrap(),
        });
        let current_ftps = EndpointBinding::remote(&ftps_identity, account).unwrap();
        let other_ftps_account = EndpointBinding::remote(&ftps_identity, [11; 32]).unwrap();
        let immediate_legacy_ftps = EndpointBinding::Ftps(RemoteEndpointBinding {
            schema_version: 1,
            canonical_root: "/daten/projekt".into(),
            account_digest: account,
            public_identity_digest: serializable_digest(&(
                1_u32,
                "ftps",
                match &ftps_identity {
                    RootIdentity::Ftps(value) => &value.server,
                    _ => unreachable!(),
                },
            ))
            .unwrap(),
        });
        let ftps_snapshot = TreeSnapshot {
            root_identity: ftps_identity,
            metadata_profile: MetadataProfile::Portable,
            entries: Vec::new(),
            total_file_bytes: 0,
            protected_parents: BTreeSet::new(),
            snapshot_digest: snapshot_digest(MetadataProfile::Portable, &[], &BTreeSet::new()),
        };
        assert!(bindings_match_same_snapshot(&legacy_ftps, &current_ftps, &ftps_snapshot).unwrap());
        assert!(bindings_match_same_snapshot(
            &immediate_legacy_ftps,
            &current_ftps,
            &ftps_snapshot,
        )
        .unwrap());
        let other_account_matches =
            bindings_match_same_snapshot(&legacy_ftps, &other_ftps_account, &ftps_snapshot)
                .unwrap();
        assert!(!other_account_matches);

        let webdav_identity = RootIdentity::WebDav(crate::remote::WebDavRootIdentity {
            server: crate::remote::WebDavServerIdentity {
                origin: "https://dav.example.test".into(),
                certificate: crate::remote::WebDavCertificatePin { sha256: [7; 32] },
                account_digest: account,
                canonical_root: "/daten".into(),
                dav_header_digest: [8; 32],
                server_header_digest: [9; 32],
                legacy_server_header_digests: vec![[10; 32]],
            },
            virtual_root: "/daten/projekt".into(),
            root_etag: "\"root-1\"".into(),
            namespace_only: false,
            session_generation: 1,
        });
        let mut legacy_webdav_server = match &webdav_identity {
            RootIdentity::WebDav(value) => value.server.clone(),
            _ => unreachable!(),
        };
        legacy_webdav_server.server_header_digest = [10; 32];
        let legacy_webdav = EndpointBinding::WebDav(RemoteEndpointBinding {
            schema_version: 1,
            canonical_root: "/daten/projekt".into(),
            account_digest: account,
            public_identity_digest: serializable_digest(&(1_u32, "webdav", legacy_webdav_server))
                .unwrap(),
        });
        let current_webdav = EndpointBinding::remote(&webdav_identity, account).unwrap();
        let immediate_legacy_webdav = EndpointBinding::WebDav(RemoteEndpointBinding {
            schema_version: 1,
            canonical_root: "/daten/projekt".into(),
            account_digest: account,
            public_identity_digest: serializable_digest(&(
                1_u32,
                "webdav",
                match &webdav_identity {
                    RootIdentity::WebDav(value) => &value.server,
                    _ => unreachable!(),
                },
            ))
            .unwrap(),
        });
        let webdav_snapshot = TreeSnapshot {
            root_identity: webdav_identity,
            metadata_profile: MetadataProfile::Portable,
            entries: Vec::new(),
            total_file_bytes: 0,
            protected_parents: BTreeSet::new(),
            snapshot_digest: snapshot_digest(MetadataProfile::Portable, &[], &BTreeSet::new()),
        };
        assert!(
            bindings_match_same_snapshot(&legacy_webdav, &current_webdav, &webdav_snapshot)
                .unwrap()
        );
        assert!(bindings_match_same_snapshot(
            &immediate_legacy_webdav,
            &current_webdav,
            &webdav_snapshot,
        )
        .unwrap());
        assert!(matches!(current_ftps, EndpointBinding::Ftps(value) if value.schema_version == 2));
        assert!(
            matches!(current_webdav, EndpointBinding::WebDav(value) if value.schema_version == 2)
        );
    }
