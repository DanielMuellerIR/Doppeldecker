    #[test]
    fn provider_plan_bleibt_ohne_schreibfreigabe_rein_lesend() {
        let fixture = Fixture::new();
        let baseline = fixture._temp.path().join("state/provider-pair.json");
        let preview = plan_provider_bidirectional(
            PairId([81; 16]),
            &crate::ProviderEndpoint::local(&fixture.left).unwrap(),
            &crate::ProviderEndpoint::local(&fixture.right).unwrap(),
            &baseline,
            &[],
        )
        .unwrap();

        assert!(preview.plan.executable);
        assert!(matches!(preview.left_binding, EndpointBinding::Local(_)));
        assert!(matches!(preview.right_binding, EndpointBinding::Local(_)));
        assert!(preview.stage_blocker.contains("providerweisen"));
        assert!(!baseline.exists());
        assert!(load_bidirectional_run_journal(&baseline).unwrap().is_none());
    }

    fn sftp_test_endpoints(
        fixture: &Fixture,
    ) -> (crate::ProviderEndpoint, crate::ProviderEndpoint) {
        (
            crate::ProviderEndpoint::local(&fixture.left).unwrap(),
            crate::ProviderEndpoint::test_sftp_local(&fixture.right).unwrap(),
        )
    }

    fn remote_test_endpoints(
        fixture: &Fixture,
        kind: crate::ProviderKind,
    ) -> (crate::ProviderEndpoint, crate::ProviderEndpoint) {
        (
            crate::ProviderEndpoint::local(&fixture.left).unwrap(),
            crate::ProviderEndpoint::test_remote_local(kind, &fixture.right).unwrap(),
        )
    }

    fn initialize_remote_test_pair(
        fixture: &Fixture,
        kind: crate::ProviderKind,
        pair: PairId,
        baseline: &Path,
    ) {
        let (left, right) = remote_test_endpoints(fixture, kind);
        let prepared = prepare_provider_bidirectional_with_decisions(
            pair,
            "Remote-Testpaar",
            left,
            right,
            baseline,
            &[],
        )
        .unwrap();
        let phrase = prepared.preview().confirmation_phrase.clone();
        prepared
            .confirm(&phrase, true)
            .unwrap()
            .execute(&crate::Cancel::new(), &mut ignore_progress)
            .unwrap();
        finish_bidirectional_run_completion(baseline).unwrap();
    }

    #[test]
    fn ftps_und_webdav_duerfen_nur_in_ein_starkes_lokales_ziel_wirken() {
        for (index, kind) in [crate::ProviderKind::Ftps, crate::ProviderKind::WebDav]
            .into_iter()
            .enumerate()
        {
            let fixture = Fixture::new();
            let pair = PairId([100 + index as u8; 16]);
            let baseline = fixture._temp.path().join("state/source-only.json");
            initialize_remote_test_pair(&fixture, kind, pair, &baseline);
            write(&fixture.right.join("remote.txt"), "remote");

            let (left, right) = remote_test_endpoints(&fixture, kind);
            let prepared = prepare_provider_bidirectional_with_decisions(
                pair,
                "Remote-Testpaar",
                left,
                right,
                &baseline,
                &[],
            )
            .unwrap();
            assert!(prepared.preview().stage_blocker.is_none());
            let phrase = prepared.preview().confirmation_phrase.clone();
            prepared
                .confirm(&phrase, true)
                .unwrap()
                .execute(&crate::Cancel::new(), &mut ignore_progress)
                .unwrap();
            finish_bidirectional_run_completion(&baseline).unwrap();
            assert_eq!(
                std::fs::read(fixture.left.join("remote.txt")).unwrap(),
                b"remote"
            );

            write(&fixture.left.join("lokal.txt"), "lokal");
            let (left, right) = remote_test_endpoints(&fixture, kind);
            let blocked = prepare_provider_bidirectional_with_decisions(
                pair,
                "Remote-Testpaar",
                left,
                right,
                &baseline,
                &[],
            )
            .unwrap();
            assert!(blocked.preview().stage_blocker.is_some());
            assert!(blocked.confirm("beliebig", true).is_err());
            assert!(!fixture.right.join("lokal.txt").exists());
            assert!(load_bidirectional_run_journal(&baseline).unwrap().is_none());
        }
    }

    #[test]
    fn smb_matrix_erlaubt_additionen_und_dateiersetzungen_in_beide_richtungen() {
        let fixture = Fixture::new();
        let pair = PairId([102; 16]);
        let baseline = fixture._temp.path().join("state/smb-pair.json");
        initialize_remote_test_pair(&fixture, crate::ProviderKind::Smb, pair, &baseline);
        write(&fixture.left.join("links"), "links eins");
        write(&fixture.right.join("rechts"), "rechts eins");

        let run = |fixture: &Fixture, baseline: &Path| {
            let (left, right) = remote_test_endpoints(fixture, crate::ProviderKind::Smb);
            let prepared = prepare_provider_bidirectional_with_decisions(
                pair,
                "SMB-Testpaar",
                left,
                right,
                baseline,
                &[],
            )
            .unwrap();
            assert!(prepared.preview().stage_blocker.is_none());
            let phrase = prepared.preview().confirmation_phrase.clone();
            prepared
                .confirm(&phrase, true)
                .unwrap()
                .execute(&crate::Cancel::new(), &mut ignore_progress)
                .unwrap();
            finish_bidirectional_run_completion(baseline).unwrap();
        };
        run(&fixture, &baseline);
        write(&fixture.left.join("links"), "links zwei");
        write(&fixture.right.join("rechts"), "rechts zwei");
        run(&fixture, &baseline);
        for root in [&fixture.left, &fixture.right] {
            assert_eq!(std::fs::read(root.join("links")).unwrap(), b"links zwei");
            assert_eq!(std::fs::read(root.join("rechts")).unwrap(), b"rechts zwei");
        }
    }

    #[test]
    fn smb_paar_bindet_ohne_posix_erweiterung_keine_modusunterschiede() {
        let fixture = Fixture::new();
        write(&fixture.left.join("gleich"), "inhalt");
        write(&fixture.right.join("gleich"), "inhalt");
        std::fs::set_permissions(
            fixture.left.join("gleich"),
            std::fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        std::fs::set_permissions(
            fixture.right.join("gleich"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();

        let (mut left, mut right) = fixture.snapshots();
        right.root_identity = RootIdentity::Smb(crate::remote::SmbRootIdentity {
            server: crate::remote::SmbServerIdentity {
                host: "smb.example.test".into(),
                port: 445,
                server_guid: [1; 16],
                share: "Test".into(),
                account_digest: [2; 32],
                canonical_root: "/".into(),
                dialect: 0x0311,
                signing_active: true,
                encryption_active: true,
                signing_algorithm: "AES-GMAC".into(),
                encryption_cipher: "AES-128-GCM".into(),
            },
            virtual_root: "/".into(),
            root_file_id: 1,
            tree_id: 1,
            session_generation: 1,
        });
        assert_ne!(
            left.entries[0].entry.metadata_digest,
            right.entries[0].entry.metadata_digest
        );

        normalize_pair_portable_metadata(&mut left, &mut right);

        assert_eq!(
            left.entries[0].entry.metadata_digest,
            portable_metadata_digest(None)
        );
        assert!(left.entries[0]
            .entry
            .semantically_equal(&right.entries[0].entry));
    }

    #[test]
    fn remote_typwechsel_darf_nur_ein_lokales_ziel_atomar_tauschen() {
        let fixture = Fixture::new();
        for root in [&fixture.left, &fixture.right] {
            write(&root.join("wechsel"), "alt");
        }
        let pair = PairId([103; 16]);
        let baseline = fixture._temp.path().join("state/remote-type-local.json");
        initialize_remote_test_pair(&fixture, crate::ProviderKind::Ftps, pair, &baseline);
        std::fs::remove_file(fixture.right.join("wechsel")).unwrap();
        std::fs::create_dir(fixture.right.join("wechsel")).unwrap();
        write(&fixture.right.join("wechsel/remote.txt"), "remote");

        let (left, right) = remote_test_endpoints(&fixture, crate::ProviderKind::Ftps);
        let prepared = prepare_provider_bidirectional_with_decisions(
            pair,
            "Remote-Typpaar",
            left,
            right,
            &baseline,
            &[resolution("wechsel", ConflictDecision::KeepRight)],
        )
        .unwrap();
        assert!(prepared.preview().stage_blocker.is_none());
        let phrase = prepared.preview().confirmation_phrase.clone();
        prepared
            .confirm(&phrase, true)
            .unwrap()
            .execute(&crate::Cancel::new(), &mut ignore_progress)
            .unwrap();
        finish_bidirectional_run_completion(&baseline).unwrap();
        assert!(fixture.left.join("wechsel").is_dir());
        assert_eq!(
            std::fs::read(fixture.left.join("wechsel/remote.txt")).unwrap(),
            b"remote"
        );

        let blocked = Fixture::new();
        for root in [&blocked.left, &blocked.right] {
            write(&root.join("wechsel"), "alt");
        }
        let blocked_pair = PairId([104; 16]);
        let blocked_baseline = blocked._temp.path().join("state/remote-type-blocked.json");
        initialize_remote_test_pair(
            &blocked,
            crate::ProviderKind::Ftps,
            blocked_pair,
            &blocked_baseline,
        );
        std::fs::remove_file(blocked.left.join("wechsel")).unwrap();
        std::fs::create_dir(blocked.left.join("wechsel")).unwrap();
        write(&blocked.left.join("wechsel/lokal.txt"), "lokal");
        let (left, right) = remote_test_endpoints(&blocked, crate::ProviderKind::Ftps);
        let prepared = prepare_provider_bidirectional_with_decisions(
            blocked_pair,
            "Remote-Typpaar",
            left,
            right,
            &blocked_baseline,
            &[resolution("wechsel", ConflictDecision::KeepLeft)],
        )
        .unwrap();
        assert!(prepared.preview().stage_blocker.is_some());
        assert!(prepared.confirm("beliebig", true).is_err());
        assert!(blocked.right.join("wechsel").is_file());
        assert!(load_bidirectional_run_journal(&blocked_baseline)
            .unwrap()
            .is_none());
    }

    fn create_interrupted_remote_type_swap(fixture: &Fixture, pair: PairId, baseline: &Path) {
        for root in [&fixture.left, &fixture.right] {
            write(&root.join("wechsel"), "alt");
        }
        initialize_remote_test_pair(fixture, crate::ProviderKind::Ftps, pair, baseline);
        std::fs::remove_file(fixture.right.join("wechsel")).unwrap();
        std::fs::create_dir(fixture.right.join("wechsel")).unwrap();
        write(&fixture.right.join("wechsel/remote.txt"), "remote");

        let (left, right) = remote_test_endpoints(fixture, crate::ProviderKind::Ftps);
        let prepared = prepare_provider_bidirectional_with_decisions(
            pair,
            "Remote-Typ-Recovery",
            left,
            right,
            baseline,
            &[resolution("wechsel", ConflictDecision::KeepRight)],
        )
        .unwrap();
        let phrase = prepared.preview().confirmation_phrase.clone();
        let run = prepared.confirm(&phrase, true).unwrap();
        let LocalBidirectionalRun {
            staging: _staging,
            left_root,
            right_root,
            left_vfs,
            right_vfs,
            store,
            expires_at,
            runs,
            run_ordinals,
            deferred_run_ordinals,
            ..
        } = run;
        assert_eq!(run_ordinals, vec![0]);
        assert_eq!(deferred_run_ordinals, vec![1]);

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
                journal.projections[1].state = BidirectionalProjectionState::Running;
                Ok(())
            })
            .unwrap();
        execute_local_type_swap_projection(
            &store,
            1,
            expires_at,
            LocalEndpointPair {
                staging_guard: &_staging,
                left_vfs: left_vfs.as_ref(),
                left_root: &left_root,
                right_vfs: right_vfs.as_ref(),
                right_root: &right_root,
            },
        )
        .unwrap();
        // Der simulierte Prozessabbruch liegt nach dem atomaren Tausch, aber vor dem
        // Commit des Projektionszustands. Die alte Baseline bleibt daher unverändert.
        drop(store);
        assert_eq!(
            std::fs::read(fixture.left.join("wechsel/remote.txt")).unwrap(),
            b"remote"
        );
        assert_eq!(
            BaselineStore::open(baseline)
                .unwrap()
                .load()
                .unwrap()
                .unwrap()
                .generation,
            1
        );
    }

    #[test]
    fn remote_typwechsel_resume_verbindet_frisch_und_committet_erst_am_ende() {
        let fixture = Fixture::new();
        let pair = PairId([105; 16]);
        let baseline = fixture._temp.path().join("state/remote-type-resume.json");
        create_interrupted_remote_type_swap(&fixture, pair, &baseline);

        let (left, right) = remote_test_endpoints(&fixture, crate::ProviderKind::Ftps);
        let resumed =
            prepare_resume_provider_bidirectional("Remote-Typ-Recovery", left, right, &baseline)
                .unwrap();
        let phrase = resumed.preview().confirmation_phrase.clone();
        let stats = resumed
            .confirm(&phrase, true)
            .unwrap()
            .execute(&crate::Cancel::new(), &mut ignore_progress)
            .unwrap();
        finish_bidirectional_run_completion(&baseline).unwrap();

        assert_eq!(stats.baseline_generation, 2);
        assert_eq!(
            std::fs::read(fixture.left.join("wechsel/remote.txt")).unwrap(),
            b"remote"
        );
        assert!(load_bidirectional_run_journal(&baseline).unwrap().is_none());
    }

    #[test]
    fn remote_typwechsel_rollback_stellt_lokalen_vorzustand_vollstaendig_her() {
        let fixture = Fixture::new();
        let pair = PairId([106; 16]);
        let baseline = fixture._temp.path().join("state/remote-type-rollback.json");
        create_interrupted_remote_type_swap(&fixture, pair, &baseline);

        let (left, right) = remote_test_endpoints(&fixture, crate::ProviderKind::Ftps);
        let prepared =
            prepare_provider_bidirectional_rollback("Remote-Typ-Recovery", left, right, &baseline)
                .unwrap();
        assert_eq!(prepared.preview().committed_projections, 2);
        let phrase = prepared.preview().confirmation_phrase.clone();
        let stats = prepared
            .confirm(&phrase)
            .unwrap()
            .execute(&crate::Cancel::new())
            .unwrap();

        assert_eq!(stats.projections_rolled_back, 2);
        assert_eq!(std::fs::read(fixture.left.join("wechsel")).unwrap(), b"alt");
        assert_eq!(
            std::fs::read(fixture.right.join("wechsel/remote.txt")).unwrap(),
            b"remote"
        );
        assert_eq!(
            BaselineStore::open(&baseline)
                .unwrap()
                .load()
                .unwrap()
                .unwrap()
                .generation,
            1
        );
        assert_eq!(
            classify_bidirectional_run_recovery(&baseline).unwrap(),
            BidirectionalRunRecovery::RollbackCompletionCleanup
        );
        let (left, right) = remote_test_endpoints(&fixture, crate::ProviderKind::Ftps);
        let resume_error =
            prepare_resume_provider_bidirectional("Remote-Typ-Recovery", left, right, &baseline)
                .err()
                .expect("Provider-Resume darf RollbackCommitted nicht öffnen");
        assert_eq!(resume_error.kind(), io::ErrorKind::AlreadyExists);
        let (left, right) = remote_test_endpoints(&fixture, crate::ProviderKind::Ftps);
        let rollback_error =
            prepare_provider_bidirectional_rollback("Remote-Typ-Recovery", left, right, &baseline)
                .err()
                .expect("Provider-Rollback darf RollbackCommitted nicht erneut ausführen");
        assert_eq!(rollback_error.kind(), io::ErrorKind::AlreadyExists);
        finish_bidirectional_rollback_completion(&baseline).unwrap();
        assert!(load_bidirectional_run_journal(&baseline).unwrap().is_none());
    }

    fn initialize_sftp_test_pair(
        fixture: &Fixture,
        pair: PairId,
        baseline: &Path,
    ) -> LocalBidirectionalStats {
        let (left, right) = sftp_test_endpoints(fixture);
        let prepared = prepare_sftp_bidirectional_with_decisions(
            pair,
            "SFTP-Testpaar",
            left,
            right,
            baseline,
            &[],
        )
        .unwrap();
        let phrase = prepared.preview().confirmation_phrase.clone();
        let stats = prepared
            .confirm(&phrase, true)
            .unwrap()
            .execute(&crate::Cancel::new(), &mut ignore_progress)
            .unwrap();
        finish_bidirectional_run_completion(baseline).unwrap();
        stats
    }

    #[test]
    fn additive_sftp_stufe_konvergiert_und_committet_baseline() {
        let fixture = Fixture::new();
        let pair = PairId([82; 16]);
        let baseline = fixture._temp.path().join("state/sftp-pair.json");
        assert_eq!(
            initialize_sftp_test_pair(&fixture, pair, &baseline).baseline_generation,
            1
        );
        write(&fixture.left.join("von-links"), "links");
        write(&fixture.right.join("von-rechts"), "rechts");
        let backup = fixture.right.join(".Doppeldecker-Quarantine");
        std::fs::create_dir(&backup).unwrap();
        write(&backup.join("alt"), "Sicherung");

        let (left, right) = sftp_test_endpoints(&fixture);
        let prepared = prepare_sftp_bidirectional_with_decisions(
            pair,
            "SFTP-Testpaar",
            left,
            right,
            &baseline,
            &[],
        )
        .unwrap();
        assert!(prepared.preview().stage_blocker.is_none());
        assert!(prepared.preview().backup_confirmation_required);
        let phrase = prepared.preview().confirmation_phrase.clone();
        let stats = prepared
            .confirm(&phrase, true)
            .unwrap()
            .execute(&crate::Cancel::new(), &mut ignore_progress)
            .unwrap();
        finish_bidirectional_run_completion(&baseline).unwrap();

        assert_eq!(stats.baseline_generation, 2);
        assert!(!fixture.left.join(".Doppeldecker-Quarantine").exists());
        assert_eq!(std::fs::read(backup.join("alt")).unwrap(), b"Sicherung");
        for root in [&fixture.left, &fixture.right] {
            assert_eq!(std::fs::read(root.join("von-links")).unwrap(), b"links");
            assert_eq!(std::fs::read(root.join("von-rechts")).unwrap(), b"rechts");
        }
    }

    #[test]
    fn sftp_dateiersetzungen_laufen_in_beiden_richtungen_ueber_quarantaene() {
        let fixture = Fixture::new();
        for root in [&fixture.left, &fixture.right] {
            write(&root.join("links-gewinnt"), "alt-links");
            write(&root.join("rechts-gewinnt"), "alt-rechts");
        }
        let pair = PairId([85; 16]);
        let baseline = fixture._temp.path().join("state/sftp-update.json");
        initialize_sftp_test_pair(&fixture, pair, &baseline);
        write(&fixture.left.join("links-gewinnt"), "neu-links");
        write(&fixture.right.join("rechts-gewinnt"), "neu-rechts");

        let (left, right) = sftp_test_endpoints(&fixture);
        let prepared = prepare_sftp_bidirectional_with_decisions(
            pair,
            "SFTP-Testpaar",
            left,
            right,
            &baseline,
            &[],
        )
        .unwrap();
        assert!(prepared.preview().stage_blocker.is_none());
        let phrase = prepared.preview().confirmation_phrase.clone();
        let stats = prepared
            .confirm(&phrase, true)
            .unwrap()
            .execute(&crate::Cancel::new(), &mut ignore_progress)
            .unwrap();
        finish_bidirectional_run_completion(&baseline).unwrap();
        assert_eq!(stats.baseline_generation, 2);
        for root in [&fixture.left, &fixture.right] {
            assert_eq!(
                std::fs::read(root.join("links-gewinnt")).unwrap(),
                b"neu-links"
            );
            assert_eq!(
                std::fs::read(root.join("rechts-gewinnt")).unwrap(),
                b"neu-rechts"
            );
        }
        assert!(load_bidirectional_run_journal(&baseline).unwrap().is_none());
    }

    #[test]
    fn sftp_verzeichnisersetzung_bleibt_ohne_starke_namespace_dauerhaftigkeit_gesperrt() {
        let fixture = Fixture::new();
        for root in [&fixture.left, &fixture.right] {
            std::fs::create_dir(root.join("ordner")).unwrap();
            std::fs::set_permissions(root.join("ordner"), std::fs::Permissions::from_mode(0o755))
                .unwrap();
        }
        let pair = PairId([86; 16]);
        let baseline = fixture
            ._temp
            .path()
            .join("state/sftp-directory-blocked.json");
        initialize_sftp_test_pair(&fixture, pair, &baseline);
        std::fs::set_permissions(
            fixture.left.join("ordner"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        std::fs::set_permissions(
            fixture.right.join("ordner"),
            std::fs::Permissions::from_mode(0o750),
        )
        .unwrap();

        let (left, right) = sftp_test_endpoints(&fixture);
        let prepared = prepare_sftp_bidirectional_with_decisions(
            pair,
            "SFTP-Testpaar",
            left,
            right,
            &baseline,
            &[resolution("ordner", ConflictDecision::KeepLeft)],
        )
        .unwrap();
        assert!(prepared.preview().stage_blocker.is_some());
        assert!(prepared.confirm("beliebig", true).is_err());
        assert!(load_bidirectional_run_journal(&baseline).unwrap().is_none());
    }

    #[test]
    fn sftp_verzeichnisersetzung_darf_in_ein_starkes_lokales_ziel_laufen() {
        let fixture = Fixture::new();
        for root in [&fixture.left, &fixture.right] {
            std::fs::create_dir(root.join("ordner")).unwrap();
            std::fs::set_permissions(root.join("ordner"), std::fs::Permissions::from_mode(0o755))
                .unwrap();
            write(&root.join("ordner/inhalt"), "gleich");
        }
        let pair = PairId([107; 16]);
        let baseline = fixture._temp.path().join("state/sftp-directory-local.json");
        initialize_sftp_test_pair(&fixture, pair, &baseline);
        std::fs::set_permissions(
            fixture.right.join("ordner"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();

        let (left, right) = sftp_test_endpoints(&fixture);
        let prepared = prepare_sftp_bidirectional_with_decisions(
            pair,
            "SFTP-Testpaar",
            left,
            right,
            &baseline,
            &[],
        )
        .unwrap();
        assert!(prepared.preview().stage_blocker.is_none());
        let phrase = prepared.preview().confirmation_phrase.clone();
        prepared
            .confirm(&phrase, true)
            .unwrap()
            .execute(&crate::Cancel::new(), &mut ignore_progress)
            .unwrap();
        finish_bidirectional_run_completion(&baseline).unwrap();
        assert_eq!(
            std::fs::metadata(fixture.left.join("ordner"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(fixture.right.join("ordner"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }

    fn fill_sftp_deletion_fixture(fixture: &Fixture) {
        for index in 0..24 {
            let name = format!("bestand-{index:02}");
            for root in [&fixture.left, &fixture.right] {
                write(&root.join(&name), "gleich");
            }
        }
    }

    #[test]
    fn sftp_loeschung_wird_ausschliesslich_in_starkes_lokales_ziel_propagiert() {
        let fixture = Fixture::new();
        fill_sftp_deletion_fixture(&fixture);
        let pair = PairId([87; 16]);
        let baseline = fixture._temp.path().join("state/sftp-delete-local.json");
        initialize_sftp_test_pair(&fixture, pair, &baseline);
        std::fs::remove_file(fixture.right.join("bestand-00")).unwrap();

        let (left, right) = sftp_test_endpoints(&fixture);
        let prepared = prepare_sftp_bidirectional_with_decisions(
            pair,
            "SFTP-Löschpaar",
            left,
            right,
            &baseline,
            &[],
        )
        .unwrap();
        assert!(prepared.preview().stage_blocker.is_none());
        let phrase = prepared.preview().confirmation_phrase.clone();
        let stats = prepared
            .confirm(&phrase, true)
            .unwrap()
            .execute(&crate::Cancel::new(), &mut ignore_progress)
            .unwrap();
        finish_bidirectional_run_completion(&baseline).unwrap();
        assert!(!fixture.left.join("bestand-00").exists());
        assert_eq!(stats.runs.len(), 1);
        assert_eq!(stats.runs[0].files_deleted, 1);
        let quarantine = PathBuf::from(stats.runs[0].quarantine.as_ref().unwrap());
        assert_eq!(
            std::fs::read(quarantine.join("bestand-00")).unwrap(),
            b"gleich"
        );
        let committed = BaselineStore::open(&baseline)
            .unwrap()
            .load()
            .unwrap()
            .unwrap();
        assert!(committed.tombstones.iter().any(|record| {
            record.path.display_lossy() == "bestand-00"
                && record.direction == DeletionDirection::RightToLeft
        }));
    }

    #[test]
    fn lokale_loeschung_bleibt_in_richtung_sftp_ohne_verzeichnis_fsync_gesperrt() {
        let fixture = Fixture::new();
        fill_sftp_deletion_fixture(&fixture);
        let pair = PairId([88; 16]);
        let baseline = fixture._temp.path().join("state/sftp-delete-blocked.json");
        initialize_sftp_test_pair(&fixture, pair, &baseline);
        std::fs::remove_file(fixture.left.join("bestand-00")).unwrap();

        let (left, right) = sftp_test_endpoints(&fixture);
        let prepared = prepare_sftp_bidirectional_with_decisions(
            pair,
            "SFTP-Löschpaar",
            left,
            right,
            &baseline,
            &[],
        )
        .unwrap();
        assert!(prepared.preview().stage_blocker.is_some());
        assert!(prepared.confirm("beliebig", true).is_err());
        assert!(fixture.right.join("bestand-00").exists());
        assert!(load_bidirectional_run_journal(&baseline).unwrap().is_none());
    }

    fn create_interrupted_sftp_addition(fixture: &Fixture, pair: PairId, baseline: &Path) {
        initialize_sftp_test_pair(fixture, pair, baseline);
        write(&fixture.left.join("von-links"), "links");
        write(&fixture.right.join("von-rechts"), "rechts");
        let (left, right) = sftp_test_endpoints(fixture);
        let prepared = prepare_sftp_bidirectional_with_decisions(
            pair,
            "SFTP-Recovery",
            left,
            right,
            baseline,
            &[],
        )
        .unwrap();
        let phrase = prepared.preview().confirmation_phrase.clone();
        let run = prepared.confirm(&phrase, true).unwrap();
        write(&fixture.left.join("von-rechts"), "fremd");
        assert!(run
            .execute(&crate::Cancel::new(), &mut ignore_progress)
            .is_err());
        assert_eq!(
            std::fs::read(fixture.right.join("von-links")).unwrap(),
            b"links"
        );
        std::fs::remove_file(fixture.left.join("von-rechts")).unwrap();
    }

    #[test]
    fn additiver_sftp_teilcommit_wird_mit_frischen_endpunkten_fortgesetzt() {
        let fixture = Fixture::new();
        let pair = PairId([83; 16]);
        let baseline = fixture._temp.path().join("state/sftp-resume.json");
        create_interrupted_sftp_addition(&fixture, pair, &baseline);
        let (left, right) = sftp_test_endpoints(&fixture);
        let prepared =
            prepare_resume_sftp_bidirectional("SFTP-Recovery", left, right, &baseline).unwrap();
        assert_eq!(prepared.prepared_run_ordinals, vec![1]);
        let phrase = prepared.preview().confirmation_phrase.clone();
        let stats = prepared
            .confirm(&phrase, true)
            .unwrap()
            .execute(&crate::Cancel::new(), &mut ignore_progress)
            .unwrap();
        finish_bidirectional_run_completion(&baseline).unwrap();
        assert_eq!(stats.baseline_generation, 2);
        assert_eq!(
            std::fs::read(fixture.left.join("von-rechts")).unwrap(),
            b"rechts"
        );
    }

    #[test]
    fn additiver_sftp_teilcommit_rollt_in_manifestierte_quarantaene_zurueck() {
        let fixture = Fixture::new();
        let pair = PairId([84; 16]);
        let baseline = fixture._temp.path().join("state/sftp-rollback.json");
        create_interrupted_sftp_addition(&fixture, pair, &baseline);
        let (left, right) = sftp_test_endpoints(&fixture);
        let rollback =
            prepare_sftp_bidirectional_rollback("SFTP-Recovery", left, right, &baseline).unwrap();
        assert_eq!(rollback.preview().committed_projections, 1);
        let phrase = rollback.preview().confirmation_phrase.clone();
        let stats = rollback
            .confirm(&phrase)
            .unwrap()
            .execute(&crate::Cancel::new())
            .unwrap();
        assert_eq!(stats.projections_rolled_back, 1);
        assert!(!fixture.right.join("von-links").exists());
        assert_eq!(
            std::fs::read(Path::new(&stats.rollback_quarantines[0]).join("von-links")).unwrap(),
            b"links"
        );
        assert_eq!(
            BaselineStore::open(&baseline)
                .unwrap()
                .load()
                .unwrap()
                .unwrap()
                .generation,
            1
        );
    }

    fn write(path: &Path, value: &str) {
        std::fs::write(path, value).unwrap();
    }

    fn baseline(
        fixture: &Fixture,
        pair: PairId,
    ) -> (BidirectionalBaseline, EndpointBinding, EndpointBinding) {
        let snapshots = fixture.snapshots();
        let bindings = fixture.bindings(&snapshots);
        (
            BidirectionalBaseline::from_identical_snapshots(
                pair,
                bindings.0.clone(),
                bindings.1.clone(),
                &snapshots.0,
                &snapshots.1,
            )
            .unwrap(),
            bindings.0,
            bindings.1,
        )
    }

    #[test]
    fn identische_erstbaseline_ist_digestgebunden() {
        let fixture = Fixture::new();
        write(&fixture.left.join("a"), "gleich");
        write(&fixture.right.join("a"), "gleich");
        let snapshots = fixture.snapshots();
        let bindings = fixture.bindings(&snapshots);
        let baseline = BidirectionalBaseline::from_identical_snapshots(
            PairId([1; 16]),
            bindings.0,
            bindings.1,
            &snapshots.0,
            &snapshots.1,
        )
        .unwrap();
        baseline.validate().unwrap();
        assert_eq!(baseline.generation, 1);
    }

    fn legacy_test_remote_binding(identity_byte: u8) -> EndpointBinding {
        EndpointBinding::Sftp(RemoteEndpointBinding {
            schema_version: 1,
            canonical_root: format!("/daten/{identity_byte}"),
            account_digest: [3; 32],
            public_identity_digest: [identity_byte; 32],
        })
    }

    fn remove_binding_schema(value: &mut serde_json::Value, field: &str) {
        value[field]["identity"]
            .as_object_mut()
            .unwrap()
            .remove("schema_version");
    }

    #[test]
    fn echte_schemafreie_version_eins_baseline_bleibt_ladbar() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("state/legacy-baseline.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut baseline = BidirectionalBaseline {
            version: LEGACY_BASELINE_VERSION,
            pair_id: PairId([91; 16]),
            generation: 4,
            left_binding: legacy_test_remote_binding(4),
            right_binding: legacy_test_remote_binding(5),
            metadata_profile: MetadataProfile::Portable,
            entries: Vec::new(),
            tombstones: Vec::new(),
            body_digest: [0; 32],
        };
        baseline.body_digest = baseline.canonical_digest().unwrap();
        let mut payload = serde_json::to_value(&baseline).unwrap();
        remove_binding_schema(&mut payload, "left_binding");
        remove_binding_schema(&mut payload, "right_binding");
        std::fs::write(&path, serde_json::to_vec_pretty(&payload).unwrap()).unwrap();

        let loaded = BaselineStore::open(path).unwrap().load().unwrap().unwrap();
        assert_eq!(loaded, baseline);
        loaded.validate().unwrap();
    }

    #[test]
    fn echtes_schemafreies_version_sieben_laufjournal_bleibt_ladbar() {
        let fixture = Fixture::new();
        let snapshots = fixture.snapshots();
        let bindings = fixture.bindings(&snapshots);
        let plan = plan_bidirectional(
            PairId([92; 16]),
            &bindings.0,
            &bindings.1,
            None,
            &snapshots.0,
            &snapshots.1,
        )
        .unwrap();
        let mut journal = BidirectionalRunJournal::new(
            &plan,
            legacy_test_remote_binding(6),
            legacy_test_remote_binding(7),
            &snapshots.0,
            &snapshots.1,
        )
        .unwrap();
        journal.version = LEGACY_RUN_JOURNAL_VERSION;
        journal.body_digest = journal.canonical_digest().unwrap();
        let mut payload = serde_json::to_value(&journal).unwrap();
        remove_binding_schema(&mut payload, "left_binding");
        remove_binding_schema(&mut payload, "right_binding");
        let baseline_path = fixture._temp.path().join("state/legacy-journal.json");
        let store = BaselineStore::open(&baseline_path).unwrap();
        std::fs::write(
            store.run_journal_path(),
            serde_json::to_vec_pretty(&payload).unwrap(),
        )
        .unwrap();

        let loaded = store.load_run_journal().unwrap().unwrap();
        assert_eq!(loaded, journal);
        loaded.validate().unwrap();
    }

    #[test]
    fn erstbaseline_lehnt_vertauschte_endpunktbindungen_ab() {
        let fixture = Fixture::new();
        write(&fixture.left.join("a"), "gleich");
        write(&fixture.right.join("a"), "gleich");
        let snapshots = fixture.snapshots();
        let bindings = fixture.bindings(&snapshots);

        assert!(BidirectionalBaseline::from_identical_snapshots(
            PairId([17; 16]),
            bindings.1,
            bindings.0,
            &snapshots.0,
            &snapshots.1,
        )
        .is_err());
    }

    #[test]
    fn snapshot_validation_bindet_dateisumme_und_portables_profil() {
        let fixture = Fixture::new();
        write(&fixture.left.join("a"), "inhalt");
        let mut snapshot = fixture.snapshots().0;

        snapshot.total_file_bytes += 1;
        assert!(snapshot.validate().is_err());

        snapshot.total_file_bytes -= 1;
        snapshot.metadata_profile = MetadataProfile::NativeStrict;
        snapshot.snapshot_digest = snapshot_digest(snapshot.metadata_profile, &snapshot.entries, &snapshot.protected_parents);
        assert!(snapshot.validate().is_err());
    }

    #[test]
    fn unterschiedlicher_erster_lauf_bleibt_konflikt() {
        let fixture = Fixture::new();
        write(&fixture.left.join("a"), "links");
        write(&fixture.right.join("a"), "rechts");
        let snapshots = fixture.snapshots();
        let bindings = fixture.bindings(&snapshots);
        let plan = plan_bidirectional(
            PairId([2; 16]),
            &bindings.0,
            &bindings.1,
            None,
            &snapshots.0,
            &snapshots.1,
        )
        .unwrap();
        assert_eq!(plan.conflicts, 1);
        assert!(!plan.executable);
    }

    #[test]
    fn journal_lehnt_widerspruechliche_abgeleitete_planfelder_ab() {
        let fixture = Fixture::new();
        write(&fixture.left.join("a"), "links");
        write(&fixture.right.join("a"), "rechts");
        let snapshots = fixture.snapshots();
        let bindings = fixture.bindings(&snapshots);
        let plan = plan_bidirectional(
            PairId([18; 16]),
            &bindings.0,
            &bindings.1,
            None,
            &snapshots.0,
            &snapshots.1,
        )
        .unwrap();
        let mut journal =
            BidirectionalRunJournal::new(&plan, bindings.0, bindings.1, &snapshots.0, &snapshots.1)
                .unwrap();
        journal.plan.conflicts = 0;
        journal.plan.executable = true;
        journal.body_digest = journal.canonical_digest().unwrap();

        assert!(journal.validate().is_err());
    }

    #[test]
    fn einseitige_aenderung_wird_in_richtige_richtung_geplant() {
        let fixture = Fixture::new();
        write(&fixture.left.join("a"), "alt");
        write(&fixture.right.join("a"), "alt");
        let pair = PairId([3; 16]);
        let (base, left_binding, right_binding) = baseline(&fixture, pair);
        write(&fixture.left.join("a"), "neu");
        let snapshots = fixture.snapshots();
        let plan = plan_bidirectional(
            pair,
            &left_binding,
            &right_binding,
            Some(&base),
            &snapshots.0,
            &snapshots.1,
        )
        .unwrap();
        assert!(matches!(
            plan.actions.as_slice(),
            [BidirectionalAction::Copy {
                direction: SyncDirection::LeftToRight,
                ..
            }]
        ));
    }

    #[test]
    fn gleiche_beidseitige_aenderung_konvergiert_ohne_kopie() {
        let fixture = Fixture::new();
        write(&fixture.left.join("a"), "alt");
        write(&fixture.right.join("a"), "alt");
        let pair = PairId([4; 16]);
        let (base, left_binding, right_binding) = baseline(&fixture, pair);
        write(&fixture.left.join("a"), "neu");
        write(&fixture.right.join("a"), "neu");
        let snapshots = fixture.snapshots();
        let plan = plan_bidirectional(
            pair,
            &left_binding,
            &right_binding,
            Some(&base),
            &snapshots.0,
            &snapshots.1,
        )
        .unwrap();
        assert!(matches!(
            plan.actions.as_slice(),
            [BidirectionalAction::Converged { .. }]
        ));
    }

    #[test]
    fn verschiedene_beidseitige_aenderungen_sind_konflikt() {
        let fixture = Fixture::new();
        write(&fixture.left.join("a"), "alt");
        write(&fixture.right.join("a"), "alt");
        let pair = PairId([5; 16]);
        let (base, left_binding, right_binding) = baseline(&fixture, pair);
        write(&fixture.left.join("a"), "links");
        write(&fixture.right.join("a"), "rechts");
        let snapshots = fixture.snapshots();
        let plan = plan_bidirectional(
            pair,
            &left_binding,
            &right_binding,
            Some(&base),
            &snapshots.0,
            &snapshots.1,
        )
        .unwrap();
        assert!(matches!(
            plan.actions.as_slice(),
            [BidirectionalAction::Conflict {
                kind: ConflictKind::BothChanged,
                ..
            }]
        ));
    }

    #[test]
    fn ausgeschlossene_sicherung_schuetzt_auch_vorfahren_vor_loeschung() {
        let fixture = Fixture::new();
        for root in [&fixture.left, &fixture.right] {
            std::fs::create_dir_all(root.join("a/b")).unwrap();
        }
        let pair = PairId([6; 16]);
        let (base, left, right) = baseline(&fixture, pair);
        std::fs::remove_dir_all(fixture.left.join("a")).unwrap();
        let backup = fixture.right.join("a/b/.doppeldecker-quarantine");
        std::fs::create_dir(&backup).unwrap();
        write(&backup.join("alt"), "Sicherung");
        let (l, r) = fixture.snapshots();
        assert_eq!(r.entries.len(), 2);
        let plan = plan_bidirectional(pair, &left, &right, Some(&base), &l, &r).unwrap();
        let error = resolve_conflicts(&plan, &l, &r, &[]).unwrap_err();
        assert!(error.to_string().contains("frühere Versionen"));
    }

    #[test]
    fn alt_baseline_mit_quarantaenepfaden_erzeugt_keine_tombstones_und_raeumt_beim_commit_auf() {
        let fixture = Fixture::new();
        for root in [&fixture.left, &fixture.right] {
            std::fs::create_dir_all(root.join("ordner/.doppeldecker-quarantine")).unwrap();
            write(&root.join("ordner/datei.txt"), "inhalt");
            write(&root.join("ordner/.doppeldecker-quarantine/alt.txt"), "sicherung");
        }
        let pair = PairId([16; 16]);
        let left_vfs = crate::LocalVfs::rooted(&fixture.left).unwrap();
        let right_vfs = crate::LocalVfs::rooted(&fixture.right).unwrap();
        let legacy_left = build_tree_snapshot_with_quarantine(
            &left_vfs,
            &fixture.left,
            MetadataProfile::Portable,
            SnapshotLimits::default(),
        )
        .unwrap();
        let legacy_right = build_tree_snapshot_with_quarantine(
            &right_vfs,
            &fixture.right,
            MetadataProfile::Portable,
            SnapshotLimits::default(),
        )
        .unwrap();
        assert!(legacy_left
            .entries
            .iter()
            .any(|record| path_has_quarantine_component(&record.path)));
        let left_binding = EndpointBinding::local(&legacy_left.root_identity).unwrap();
        let right_binding = EndpointBinding::local(&legacy_right.root_identity).unwrap();
        let legacy_plan = plan_bidirectional(
            pair,
            &left_binding,
            &right_binding,
            None,
            &legacy_left,
            &legacy_right,
        )
        .unwrap();
        let legacy_baseline = baseline_from_resolved_snapshots(
            pair,
            left_binding.clone(),
            right_binding.clone(),
            &legacy_left,
            &legacy_right,
            &legacy_plan,
        )
        .unwrap();
        assert!(baseline_has_quarantine_paths(&legacy_baseline));

        let (current_left, current_right) = fixture.snapshots();
        let plan = plan_bidirectional(
            pair,
            &left_binding,
            &right_binding,
            Some(&legacy_baseline),
            &current_left,
            &current_right,
        )
        .unwrap();
        assert!(
            !plan
                .actions
                .iter()
                .any(|action| matches!(action, BidirectionalAction::Tombstone { .. })),
            "Alt-Baseline-Quarantänepfade dürfen keine Tombstone-Aktionen erzeugen"
        );
        let updated = legacy_baseline
            .advance_from_resolved_snapshots(
                left_binding,
                right_binding,
                &current_left,
                &current_right,
                &plan,
            )
            .unwrap();
        assert!(!baseline_has_quarantine_paths(&updated));
        assert!(updated.tombstones.is_empty());
    }

    #[test]
    fn altjournal_mit_unbeteiligter_sicherung_laesst_sich_verwerfen_und_fortsetzen() {
        let fixture = Fixture::new();
        for root in [&fixture.left, &fixture.right] {
            std::fs::create_dir_all(root.join("archiv/.doppeldecker-quarantine")).unwrap();
            write(&root.join("archiv/.doppeldecker-quarantine/alt"), "sicherung");
        }
        write(&fixture.left.join("neu.txt"), "daten");
        let baseline_path = fixture._temp.path().join("state/legacy-journal.json");
        let (left_root, right_root) =
            crate::sync::validate_local_sync_roots(&fixture.left, &fixture.right).unwrap();
        let left_vfs = crate::LocalVfs::rooted(left_root.parent().unwrap()).unwrap();
        let right_vfs = crate::LocalVfs::rooted(right_root.parent().unwrap()).unwrap();
        let legacy_left = build_tree_snapshot_with_quarantine(
            &left_vfs,
            &left_root,
            MetadataProfile::Portable,
            SnapshotLimits::default(),
        )
        .unwrap();
        let legacy_right = build_tree_snapshot_with_quarantine(
            &right_vfs,
            &right_root,
            MetadataProfile::Portable,
            SnapshotLimits::default(),
        )
        .unwrap();
        let left_binding = EndpointBinding::local(&legacy_left.root_identity).unwrap();
        let right_binding = EndpointBinding::local(&legacy_right.root_identity).unwrap();
        let unresolved = plan_bidirectional(
            PairId([17; 16]),
            &left_binding,
            &right_binding,
            None,
            &legacy_left,
            &legacy_right,
        )
        .unwrap();
        let plan = resolve_conflicts(
            &unresolved,
            &legacy_left,
            &legacy_right,
            &[resolution("neu.txt", ConflictDecision::KeepLeft)],
        )
        .unwrap();
        let journal = BidirectionalRunJournal::new(
            &plan,
            left_binding,
            right_binding,
            &legacy_left,
            &legacy_right,
        )
        .unwrap();
        let store = BaselineStore::open(&baseline_path).unwrap();
        store.save_run_journal(&journal).unwrap();
        drop(store);

        // 1. Fortsetzen erkennt die normalisierte Altjournal-Sicht ohne Fehler.
        let resumed = prepare_resume_local_bidirectional(
            "Altjournal",
            &left_root,
            &right_root,
            &baseline_path,
        )
        .unwrap();
        drop(resumed);

        // 2. Unverändertes Altjournal lässt sich trotz geändertem Scanmodus sauber verwerfen.
        discard_unchanged_bidirectional_run(&baseline_path, &left_root, &right_root).unwrap();
        let store = BaselineStore::open(&baseline_path).unwrap();
        assert!(store.load_run_journal().unwrap().is_none());
    }

    #[test]
    fn loeschung_gegen_unveraendert_und_aenderung_werden_getrennt() {
        let fixture = Fixture::new();
        write(&fixture.left.join("a"), "alt");
        write(&fixture.right.join("a"), "alt");
        let pair = PairId([6; 16]);
        let (base, left_binding, right_binding) = baseline(&fixture, pair);
        std::fs::remove_file(fixture.left.join("a")).unwrap();
        let snapshots = fixture.snapshots();
        let plan = plan_bidirectional(
            pair,
            &left_binding,
            &right_binding,
            Some(&base),
            &snapshots.0,
            &snapshots.1,
        )
        .unwrap();
        assert!(matches!(
            plan.actions.as_slice(),
            [BidirectionalAction::Delete {
                direction: SyncDirection::LeftToRight,
                ..
            }]
        ));
        write(&fixture.right.join("a"), "rechts-neu");
        let snapshots = fixture.snapshots();
        let plan = plan_bidirectional(
            pair,
            &left_binding,
            &right_binding,
            Some(&base),
            &snapshots.0,
            &snapshots.1,
        )
        .unwrap();
        assert!(matches!(
            plan.actions.as_slice(),
            [BidirectionalAction::Conflict {
                kind: ConflictKind::ChangedAgainstDeletion,
                ..
            }]
        ));
    }

    #[test]
    fn beidseitige_loeschung_erzeugt_tombstone_aktion() {
        let fixture = Fixture::new();
        write(&fixture.left.join("a"), "alt");
        write(&fixture.right.join("a"), "alt");
        let pair = PairId([7; 16]);
        let (base, left_binding, right_binding) = baseline(&fixture, pair);
        std::fs::remove_file(fixture.left.join("a")).unwrap();
        std::fs::remove_file(fixture.right.join("a")).unwrap();
        let snapshots = fixture.snapshots();
        let plan = plan_bidirectional(
            pair,
            &left_binding,
            &right_binding,
            Some(&base),
            &snapshots.0,
            &snapshots.1,
        )
        .unwrap();
        assert!(matches!(
            plan.actions.as_slice(),
            [BidirectionalAction::Tombstone { .. }]
        ));
    }

    #[test]
    fn typwechsel_wird_nicht_automatisch_uebertragen() {
        let fixture = Fixture::new();
        write(&fixture.left.join("a"), "alt");
        write(&fixture.right.join("a"), "alt");
        let pair = PairId([8; 16]);
        let (base, left_binding, right_binding) = baseline(&fixture, pair);
        std::fs::remove_file(fixture.left.join("a")).unwrap();
        std::fs::create_dir(fixture.left.join("a")).unwrap();
        let snapshots = fixture.snapshots();
        let plan = plan_bidirectional(
            pair,
            &left_binding,
            &right_binding,
            Some(&base),
            &snapshots.0,
            &snapshots.1,
        )
        .unwrap();
        assert!(matches!(
            plan.actions.as_slice(),
            [BidirectionalAction::Conflict {
                kind: ConflictKind::TypeChanged,
                ..
            }]
        ));
    }

    #[test]
    fn portable_rechte_zaehlen_als_aenderung() {
        let fixture = Fixture::new();
        write(&fixture.left.join("a"), "gleich");
        write(&fixture.right.join("a"), "gleich");
        let pair = PairId([9; 16]);
        let (base, left_binding, right_binding) = baseline(&fixture, pair);
        std::fs::set_permissions(
            fixture.left.join("a"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        let snapshots = fixture.snapshots();
        let plan = plan_bidirectional(
            pair,
            &left_binding,
            &right_binding,
            Some(&base),
            &snapshots.0,
            &snapshots.1,
        )
        .unwrap();
        assert!(matches!(
            plan.actions.as_slice(),
            [BidirectionalAction::Copy {
                direction: SyncDirection::LeftToRight,
                ..
            }]
        ));
    }

    #[test]
    fn mtime_allein_aendert_snapshotbindung_aber_nicht_semantik() {
        let fixture = Fixture::new();
        write(&fixture.left.join("a"), "gleich");
        write(&fixture.right.join("a"), "gleich");
        let pair = PairId([11; 16]);
        let (base, left_binding, right_binding) = baseline(&fixture, pair);
        let before = fixture.snapshots();
        filetime::set_file_mtime(
            fixture.left.join("a"),
            filetime::FileTime::from_unix_time(1_700_000_000, 0),
        )
        .unwrap();
        let after = fixture.snapshots();
        assert_ne!(before.0.snapshot_digest, after.0.snapshot_digest);
        let plan = plan_bidirectional(
            pair,
            &left_binding,
            &right_binding,
            Some(&base),
            &after.0,
            &after.1,
        )
        .unwrap();
        assert!(plan.actions.is_empty());
    }

    #[test]
    fn neuer_pfad_nach_baseline_wird_kopiert_aber_beim_ersten_lauf_nicht() {
        let fixture = Fixture::new();
        let pair = PairId([12; 16]);
        let (base, left_binding, right_binding) = baseline(&fixture, pair);
        write(&fixture.left.join("neu"), "inhalt");
        let snapshots = fixture.snapshots();
        let initial = plan_bidirectional(
            PairId([13; 16]),
            &left_binding,
            &right_binding,
            None,
            &snapshots.0,
            &snapshots.1,
        )
        .unwrap();
        assert_eq!(initial.conflicts, 1);
        let continued = plan_bidirectional(
            pair,
            &left_binding,
            &right_binding,
            Some(&base),
            &snapshots.0,
            &snapshots.1,
        )
        .unwrap();
        assert!(matches!(
            continued.actions.as_slice(),
            [BidirectionalAction::Copy {
                direction: SyncDirection::LeftToRight,
                ..
            }]
        ));
    }

    #[test]
    fn tombstone_verhindert_unbemerkte_wiederbelebung() {
        let fixture = Fixture::new();
        write(&fixture.left.join("a"), "alt");
        write(&fixture.right.join("a"), "alt");
        let pair = PairId([14; 16]);
        let (mut base, left_binding, right_binding) = baseline(&fixture, pair);
        let previous = base.entries.remove(0);
        base.tombstones.push(Tombstone {
            path: previous.path.clone(),
            previous_entry_digest: previous.entry.entry_digest,
            baseline_generation: base.generation,
            direction: DeletionDirection::Both,
            committed_unix_ms: 1_700_000_000_000,
        });
        base.body_digest = base.canonical_digest().unwrap();
        std::fs::remove_file(fixture.right.join("a")).unwrap();
        let snapshots = fixture.snapshots();
        let plan = plan_bidirectional(
            pair,
            &left_binding,
            &right_binding,
            Some(&base),
            &snapshots.0,
            &snapshots.1,
        )
        .unwrap();
        assert!(matches!(
            plan.actions.as_slice(),
            [BidirectionalAction::Conflict {
                kind: ConflictKind::RecreatedAfterDeletion,
                ..
            }]
        ));
    }

    #[test]
    fn falsche_paar_oder_rootbindung_stoppt_vor_planung() {
        let fixture = Fixture::new();
        let pair = PairId([15; 16]);
        let (base, left_binding, right_binding) = baseline(&fixture, pair);
        let snapshots = fixture.snapshots();
        assert!(plan_bidirectional(
            PairId([16; 16]),
            &left_binding,
            &right_binding,
            Some(&base),
            &snapshots.0,
            &snapshots.1,
        )
        .is_err());
        assert!(plan_bidirectional(
            pair,
            &right_binding,
            &left_binding,
            Some(&base),
            &snapshots.0,
            &snapshots.1,
        )
        .is_err());
    }

    #[test]
    fn baseline_speicher_ist_atomisch_gesperrt_und_prueft_digest() {
        let fixture = Fixture::new();
        let snapshots = fixture.snapshots();
        let bindings = fixture.bindings(&snapshots);
        let baseline = BidirectionalBaseline::from_identical_snapshots(
            PairId([10; 16]),
            bindings.0,
            bindings.1,
            &snapshots.0,
            &snapshots.1,
        )
        .unwrap();
        let path = fixture._temp.path().join("state/pair.json");
        let store = BaselineStore::open(&path).unwrap();
        assert!(BaselineStore::open(&path).is_err());
        store.save(&baseline).unwrap();
        assert_eq!(store.load().unwrap(), Some(baseline.clone()));
        #[cfg(unix)]
        assert_eq!(
            std::fs::symlink_metadata(&path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        let mut damaged = baseline;
        damaged.generation += 1;
        std::fs::write(&path, serde_json::to_vec(&damaged).unwrap()).unwrap();
        assert!(store.load().is_err());
        damaged.version = 99;
        std::fs::write(&path, serde_json::to_vec(&damaged).unwrap()).unwrap();
        assert!(store.load().is_err());
    }

    #[cfg(unix)]
    #[test]
    fn baseline_und_laufjournal_werten_symlinkfehler_nicht_als_abwesenheit() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().unwrap();
        let baseline_path = temp.path().join("state/pair.json");
        let store = BaselineStore::open(&baseline_path).unwrap();

        symlink("pair.json", &baseline_path).unwrap();
        assert_eq!(store.load().unwrap_err().kind(), io::ErrorKind::InvalidData);
        std::fs::remove_file(&baseline_path).unwrap();

        let journal_path = store.run_journal_path();
        symlink("pair.run.json", &journal_path).unwrap();
        assert_eq!(
            store.load_run_journal().unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn verschiedene_baselines_im_selben_ordner_blockieren_einander_nicht() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let first = BaselineStore::open(state.join("pair-a.json")).unwrap();
        let second = BaselineStore::open(state.join("pair-b.json"))
            .expect("verschiedene Paare brauchen unabhängige Baseline-Sperren");

        assert_ne!(first.path, second.path);
    }

    #[test]
    fn baseline_lockpfad_folgt_case_alias_und_bleibt_non_utf8_sicher() {
        let parent = Path::new("/simuliert-case-insensitiv");
        let lower = baseline_lock_path(&parent.join("pair.json")).unwrap();
        let upper = baseline_lock_path(&parent.join("Pair.json")).unwrap();
        let other = baseline_lock_path(&parent.join("anderes.json")).unwrap();
        let simulated_alias = |path: &Path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .to_ascii_lowercase()
        };
        assert_eq!(simulated_alias(&lower), simulated_alias(&upper));
        assert_ne!(simulated_alias(&lower), simulated_alias(&other));

        #[cfg(unix)]
        {
            use std::ffi::OsString;
            use std::os::unix::ffi::{OsStrExt, OsStringExt};

            let name = OsString::from_vec(vec![0xff, b'.', b'j', b's', b'o', b'n']);
            let lock = baseline_lock_path(&parent.join(name)).unwrap();
            assert!(lock.as_os_str().as_bytes().ends_with(b".json.lock"));
        }
    }

    #[test]
    fn baseline_lock_wird_bei_geerbtem_fd_am_besitzerende_frei() {
        const CHILD_MODE: &str = "DOPPELDECKER_BASELINE_FORK_TEST";
        if std::env::var_os(CHILD_MODE).is_none() {
            // Ein eigener Testprozess verhindert, dass der Fork FDs anderer
            // parallel laufender Tests erbt und deren Locks vorübergehend hält.
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "bidirectional::tests::baseline_lock_wird_bei_geerbtem_fd_am_besitzerende_frei",
                    "--test-threads=1",
                    "--nocapture",
                ])
                .env(CHILD_MODE, "1")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("pair.json");
        let store = BaselineStore::open(&path).unwrap();
        let mut ready = [0; 2];
        let mut release = [0; 2];
        // Nach dem Fork führt das Kind ausschließlich async-signal-sichere
        // Syscalls aus und hält die geerbten FDs bis zur Freigabe offen.
        // SAFETY: Beide Arrays nehmen je zwei Deskriptoren auf. Das Kind nutzt bis _exit
        // nur async-signal-sichere Aufrufe und die angegebenen Ein-Byte-Puffer.
        unsafe {
            assert_eq!(libc::pipe(ready.as_mut_ptr()), 0);
            assert_eq!(libc::pipe(release.as_mut_ptr()), 0);
            let child = libc::fork();
            assert!(child >= 0);
            if child == 0 {
                libc::alarm(5);
                libc::close(ready[0]);
                libc::close(release[1]);
                let byte = [1_u8];
                libc::write(ready[1], byte.as_ptr().cast(), 1);
                let mut buffer = [0_u8];
                libc::read(release[0], buffer.as_mut_ptr().cast(), 1);
                libc::_exit(0);
            }
            struct ForkGuard {
                pid: libc::pid_t,
                ready: i32,
                release: i32,
            }
            impl Drop for ForkGuard {
                fn drop(&mut self) {
                    // SAFETY: Der Guard besitzt beide Deskriptoren und die PID des eigenen, noch
                    // nicht eingesammelten Kindes. waitpid braucht hier keinen Statuspuffer.
                    unsafe {
                        libc::close(self.ready);
                        // EOF beendet genau unser noch unreaptes Kind.
                        libc::close(self.release);
                        while libc::waitpid(self.pid, std::ptr::null_mut(), 0) == -1 {
                            if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                                break;
                            }
                        }
                    }
                }
            }
            libc::close(ready[1]);
            libc::close(release[0]);
            let _child = ForkGuard {
                pid: child,
                ready: ready[0],
                release: release[1],
            };
            let mut byte = [0_u8];
            assert_eq!(libc::read(ready[0], byte.as_mut_ptr().cast(), 1), 1);
            assert_eq!(
                BaselineStore::open(&path).err().unwrap().kind(),
                io::ErrorKind::WouldBlock
            );
            drop(store);
            assert!(
                BaselineStore::open(&path).is_ok(),
                "Geerbter FD darf den beendeten Baselinebesitz nicht verlängern"
            );
        }
    }
