    struct NoSecrets;

    impl SecretResolver for NoSecrets {
        fn resolve(&self, _reference: &KeychainSecretReference) -> io::Result<crate::SecretString> {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Lokaler Queue-Test benötigt kein Secret",
            ))
        }
    }

    fn local_bidirectional_endpoint(path: &Path) -> Box<BidirectionalQueueEndpoint> {
        Box::new(BidirectionalQueueEndpoint::Local {
            root: path.to_string_lossy().into_owned(),
        })
    }

    fn no_secrets() -> Arc<dyn SecretResolver> {
        Arc::new(NoSecrets)
    }

    struct CountingSecrets(Arc<AtomicUsize>);

    impl SecretResolver for CountingSecrets {
        fn resolve(&self, _reference: &KeychainSecretReference) -> io::Result<crate::SecretString> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Testresolver darf bei ungültigem Endpunkt nicht laufen",
            ))
        }
    }

    #[test]
    fn queue_endpunkt_validiert_root_vor_secretresolver_und_netzwerk() {
        let resolves = Arc::new(AtomicUsize::new(0));
        for invalid_root in ["relativ/ungueltig", "/daten/../fremd"] {
            let endpoint = BidirectionalQueueEndpoint::Ftps {
                connection: Box::new(FtpsConnectionConfig {
                    host: "ftp.example.test".into(),
                    alternate_hosts: Vec::new(),
                    port: 21,
                    username: "test".into(),
                    requested_root: "/daten".into(),
                    transport_security: FtpTransportSecurity::Plaintext,
                    certificate: None,
                    certificate_policy: None,
                    password_reference: KeychainSecretReference::new("Doppeldecker", "ftp-test")
                        .unwrap(),
                }),
                root: invalid_root.into(),
            };

            let error = match endpoint.connect(Arc::new(CountingSecrets(resolves.clone()))) {
                Ok(_) => panic!("der ungültige Endpunkt darf keine Verbindung liefern"),
                Err(error) => error,
            };
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        }
        assert_eq!(resolves.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn provider_queue_gate_verwirft_nicht_normalisierte_pfade() {
        let source = BidirectionalQueueEndpoint::Local {
            root: "/quelle".into(),
        };
        let target = BidirectionalQueueEndpoint::Local {
            root: "/ziel".into(),
        };
        let malformed_file = QueueOperation::ProviderFile {
            kind: FileQueueKind::Copy,
            source: Box::new(source),
            target: Box::new(target),
            items: vec!["/quelle/unter/../datei.txt".into()],
            destination: "/ziel".into(),
            overwrite: true,
            expected_conflicts: vec!["/ziel/unter/../datei.txt".into()],
            source_tree_expected: None,
            keep_both_targets: Vec::new(),
            expected_conflict_proofs: Vec::new(),
            best_effort_commit_expected: None,
            local_copy_new_best_effort_expected: None,
            copy_new_best_effort_expected: Some(false),
            replace_best_effort_expected: Some(false),
            remove_source_best_effort_expected: None,
        };
        assert_eq!(
            validate_operation(&malformed_file).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );

        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let selected = root.join("datei.txt");
        std::fs::write(&selected, b"inhalt").unwrap();
        let mut plan =
            crate::plan_remote_delete(&LocalVfs::new(), &root, std::slice::from_ref(&selected))
                .unwrap();
        let malformed = root.join("unter").join("..").join("datei.txt");
        plan.items[0].path = malformed.to_str().unwrap().to_owned();
        plan.items[0].records[0].path = malformed.to_str().unwrap().to_owned();
        let malformed_delete = QueueOperation::ProviderDelete {
            endpoint: local_bidirectional_endpoint(&root),
            mode: RemoteDeleteMode::Permanent,
            expected_plan: Box::new(plan),
        };
        assert_eq!(
            validate_operation(&malformed_delete).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn queue_verwirft_duplikate_und_verschachtelte_auswahl_vor_enqueue() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source_dir = root.join("quelle/ordner");
        let source_child = source_dir.join("kind.txt");
        let target = root.join("ziel");
        std::fs::create_dir_all(&source_dir).unwrap();
        std::fs::create_dir(&target).unwrap();
        std::fs::write(&source_child, b"unveraendert").unwrap();
        let queue = OperationQueue::open(root.join("state/queue.json")).unwrap();

        for items in [
            vec![source_child.clone(), source_child.clone()],
            vec![source_dir.clone(), source_child.clone()],
        ] {
            let error = queue
                .enqueue(QueueOperation::File {
                    kind: FileQueueKind::Move,
                    items: items
                        .iter()
                        .map(|path| path.to_str().unwrap().to_owned())
                        .collect(),
                    destination: target.to_str().unwrap().to_owned(),
                    overwrite: false,
                    expected_conflicts: Vec::new(),
                    keep_both_targets: Vec::new(),
                    expected_conflict_proofs: Vec::new(),
                    local_replace_best_effort_expected: Some(false),
                    local_copy_new_best_effort_expected: None,
                })
                .expect_err("überlappende Auswahl darf nicht ins Journal gelangen");
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        }

        assert!(queue.snapshot().entries.is_empty());
        assert_eq!(std::fs::read(&source_child).unwrap(), b"unveraendert");
        assert!(std::fs::read_dir(&target).unwrap().next().is_none());
    }

    #[test]
    fn provider_datei_sandbox_prueft_lokale_probe_roots_vor_providerkontakt() {
        let sandbox = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let outside_root = std::fs::canonicalize(outside.path()).unwrap();
        let selected = outside_root.join("file.txt");
        std::fs::write(&selected, b"original").unwrap();
        let remote = Box::new(BidirectionalQueueEndpoint::Ftps {
            connection: Box::new(FtpsConnectionConfig {
                host: "unreachable.invalid".into(),
                alternate_hosts: vec![],
                port: 21,
                username: "test".into(),
                requested_root: "/".into(),
                transport_security: FtpTransportSecurity::Plaintext,
                certificate: None,
                certificate_policy: None,
                password_reference: KeychainSecretReference::new("test", "missing").unwrap(),
            }),
            root: "/remote".into(),
        });
        let queue = OperationQueue::open(sandbox.path().join("queue.json")).unwrap();
        let execution = LocalQueueExecution {
            sandbox: Some(sandbox.path().into()),
            sync_quarantine: None,
            max_delete_entries: 100,
            max_delete_fraction: 1.0,
        };
        for moving in [false, true] {
            let operation = QueueOperation::ProviderFile {
                kind: if moving {
                    FileQueueKind::Move
                } else {
                    FileQueueKind::Copy
                },
                source: if moving {
                    local_bidirectional_endpoint(&outside_root)
                } else {
                    remote.clone()
                },
                target: if moving {
                    remote.clone()
                } else {
                    local_bidirectional_endpoint(&outside_root)
                },
                items: vec![if moving {
                    selected.to_str().unwrap().into()
                } else {
                    "/remote/file.txt".into()
                }],
                destination: if moving {
                    "/remote".into()
                } else {
                    outside_root.to_str().unwrap().into()
                },
                overwrite: false,
                expected_conflicts: vec![],
                source_tree_expected: None,
                keep_both_targets: Vec::new(),
                expected_conflict_proofs: vec![],
                best_effort_commit_expected: None,
                local_copy_new_best_effort_expected: None,
                copy_new_best_effort_expected: Some(true),
                replace_best_effort_expected: Some(false),
                remove_source_best_effort_expected: moving.then_some(true),
            };
            queue.enqueue(operation).unwrap();
            let entry = queue.claim_next().unwrap().unwrap();
            let resolves = Arc::new(AtomicUsize::new(0));
            let result = execute_provider_file_queue_entry_detailed(
                &queue,
                entry,
                &execution,
                Arc::new(CountingSecrets(resolves.clone())),
                &Cancel::new(),
                &mut |_| {},
            );
            assert_eq!(
                resolves.load(Ordering::SeqCst),
                0,
                "Sandbox muss vor Secret und Capabilityprobe greifen"
            );
            let error = match result {
                Err(failure) => failure.error,
                Ok(_) => panic!("Sandboxverletzung wurde nicht abgelehnt"),
            };
            assert_eq!(
                crate::error_code(&error),
                crate::ErrorCode::SandboxViolation
            );
        }
        assert_eq!(std::fs::read(selected).unwrap(), b"original");
    }

    #[test]
    fn oeffentliche_provider_executoren_validieren_vor_secret_und_netzwerk() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let selected = root.join("datei.txt");
        std::fs::write(&selected, b"inhalt").unwrap();
        let delete_plan =
            crate::plan_remote_delete(&LocalVfs::new(), &root, std::slice::from_ref(&selected))
                .unwrap();
        let invalid_endpoint = Box::new(BidirectionalQueueEndpoint::Ftps {
            connection: Box::new(FtpsConnectionConfig {
                host: "ftp.example.test".into(),
                alternate_hosts: Vec::new(),
                port: 21,
                username: "test".into(),
                requested_root: "/daten".into(),
                transport_security: FtpTransportSecurity::Plaintext,
                certificate: None,
                certificate_policy: None,
                password_reference: KeychainSecretReference::new("Doppeldecker", "ftp-test")
                    .unwrap(),
            }),
            root: "relativ/ungueltig".into(),
        });
        let queue = OperationQueue::open(root.join("state/queue.json")).unwrap();
        let resolves = Arc::new(AtomicUsize::new(0));
        let secrets: Arc<dyn SecretResolver> = Arc::new(CountingSecrets(resolves.clone()));
        let execution = LocalQueueExecution {
            sandbox: None,
            sync_quarantine: None,
            max_delete_entries: 100,
            max_delete_fraction: 1.0,
        };
        let make_entry = |operation_id: &str, operation| QueueEntry {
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
            operation_id: operation_id.into(),
            operation,
            profile_bindings: Vec::new(),
            created_unix_ms: 0,
            state: QueueState::Validating,
            attempts: 1,
            progress: Progress::default(),
            attention: None,
            error: None,
            error_code: None,
            temp_recovery_paths: Vec::new(),
            retained_backup_paths: Vec::new(),
            recovery_available: false,
            bidirectional_completion_recovery: None,
        };

        let file_failure = match execute_provider_file_queue_entry_detailed(
            &queue,
            make_entry(
                "ungueltig-file",
                QueueOperation::ProviderFile {
                    kind: FileQueueKind::Copy,
                    source: invalid_endpoint.clone(),
                    target: local_bidirectional_endpoint(&root),
                    items: vec![selected.to_string_lossy().into_owned()],
                    destination: root.to_string_lossy().into_owned(),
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
                },
            ),
            &execution,
            secrets.clone(),
            &Cancel::new(),
            &mut |_| {},
        ) {
            Ok(_) => panic!("ungültiger ProviderFile-Eintrag wurde ausgeführt"),
            Err(failure) => failure,
        };
        assert_eq!(file_failure.error.kind(), io::ErrorKind::InvalidInput);

        let delete_error = match execute_provider_delete_queue_entry(
            &queue,
            make_entry(
                "ungueltig-delete",
                QueueOperation::ProviderDelete {
                    endpoint: invalid_endpoint,
                    mode: RemoteDeleteMode::Permanent,
                    expected_plan: Box::new(delete_plan),
                },
            ),
            secrets,
            &Cancel::new(),
            &mut |_| {},
        ) {
            Ok(_) => panic!("ungültiger ProviderDelete-Eintrag wurde ausgeführt"),
            Err(error) => error,
        };
        assert_eq!(delete_error.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(resolves.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn bidirektionaler_executor_validiert_eingaben_vor_secret_und_netzwerk() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let target = root.join("ziel");
        std::fs::create_dir(&target).unwrap();
        let queue = OperationQueue::open(root.join("state/queue.json")).unwrap();
        let resolves = Arc::new(AtomicUsize::new(0));
        let entry = QueueEntry {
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
            operation_id: "ungueltig-bidirektional".into(),
            operation: QueueOperation::Bidirectional {
                pair_id: PairId([7; 16]),
                pair_name: " ungueltig ".into(),
                left: sftp_endpoint("ungueltig-bidirektional", "/daten"),
                right: local_bidirectional_endpoint(&target),
                baseline_path: root.join("state/pair.json").to_string_lossy().into_owned(),
                resolutions: Vec::new(),
                expected_baseline_digest: None,
                expected_plan_digest: [8; 32],
            },
            profile_bindings: Vec::new(),
            created_unix_ms: 0,
            state: QueueState::Validating,
            attempts: 1,
            progress: Progress::default(),
            attention: None,
            error: None,
            error_code: None,
            temp_recovery_paths: Vec::new(),
            retained_backup_paths: Vec::new(),
            recovery_available: false,
            bidirectional_completion_recovery: None,
        };

        let error = prepare_bidirectional_queue_entry(
            &queue,
            entry,
            Arc::new(CountingSecrets(resolves.clone())),
        )
        .err()
        .expect("ungültige Paardaten müssen vor der Verbindung scheitern");

        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(resolves.load(Ordering::SeqCst), 0);

        let entry = QueueEntry {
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
            operation_id: "ungueltige-entscheidung".into(),
            operation: QueueOperation::Bidirectional {
                pair_id: PairId([7; 16]),
                pair_name: "Gültiges Paar".into(),
                left: sftp_endpoint("ungueltige-entscheidung", "/daten"),
                right: local_bidirectional_endpoint(&target),
                baseline_path: root.join("state/pair.json").to_string_lossy().into_owned(),
                resolutions: vec![ConflictResolution {
                    path: crate::BinaryRelativePath(vec![b"..".to_vec()]),
                    decision: crate::ConflictDecision::Skip,
                }],
                expected_baseline_digest: None,
                expected_plan_digest: [8; 32],
            },
            profile_bindings: Vec::new(),
            created_unix_ms: 0,
            state: QueueState::Validating,
            attempts: 1,
            progress: Progress::default(),
            attention: None,
            error: None,
            error_code: None,
            temp_recovery_paths: Vec::new(),
            retained_backup_paths: Vec::new(),
            recovery_available: false,
            bidirectional_completion_recovery: None,
        };

        let error = prepare_bidirectional_queue_entry(
            &queue,
            entry,
            Arc::new(CountingSecrets(resolves.clone())),
        )
        .err()
        .expect("ungültige Konfliktentscheidung muss vor der Verbindung scheitern");

        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(resolves.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn namespace_permission_denied_wird_nicht_zu_secret_attention() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let queue = OperationQueue::open(root.join("queue.json")).unwrap();
        let missing_local = BidirectionalQueueEndpoint::Local {
            root: root.join("fehlt").to_str().unwrap().to_owned(),
        };
        let connect_error = connect_queue_endpoint_with_credential_attention(
            &queue,
            "kein-eintrag",
            &missing_local,
            Arc::new(NoSecrets),
        )
        .err()
        .unwrap();
        assert_eq!(connect_error.kind(), io::ErrorKind::NotFound);
        assert!(queue.snapshot().entries.is_empty());

        let nested = root.join("unterordner");
        std::fs::create_dir(&nested).unwrap();
        let source = ProviderEndpoint::local(&root).unwrap();
        let target = ProviderEndpoint::local(&nested).unwrap();

        let error = bind_connected_queue_endpoints(source, target, false, &nested)
            .err()
            .unwrap();

        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("ineinander verschachtelt"));
    }

    #[test]
    fn ftps_verbindungsteilung_erhaelt_konto_secret_und_profilroot() {
        let connection = crate::FtpsConnectionConfig {
            host: "127.0.0.1".into(),
            alternate_hosts: vec![],
            port: 21,
            username: "first".into(),
            requested_root: "/profile".into(),
            transport_security: crate::FtpTransportSecurity::Plaintext,
            certificate: None,
            certificate_policy: None,
            password_reference: crate::KeychainSecretReference::new("Doppeldecker-Test", "first")
                .unwrap(),
        };
        let endpoint = |connection| BidirectionalQueueEndpoint::Ftps {
            connection: Box::new(connection),
            root: "/pane".into(),
        };
        let source = endpoint(connection.clone());
        let mut same = endpoint(connection.clone());
        if let BidirectionalQueueEndpoint::Ftps { root, .. } = &mut same {
            *root = "/other".into();
        }
        assert!(source.shares_connection_definition(&same));
        for field in ["account", "secret", "root"] {
            let mut changed = connection.clone();
            match field {
                "account" => changed.username = "second".into(),
                "secret" => {
                    changed.password_reference =
                        crate::KeychainSecretReference::new("Doppeldecker-Test", "second").unwrap()
                }
                _ => changed.requested_root = "/other-profile".into(),
            }
            assert!(
                !source.shares_connection_definition(&endpoint(changed)),
                "Verbindungsdefinition verlor {field}"
            );
        }
    }

    #[test]
    fn ftps_verbindungsteilung_erhaelt_den_beobachteten_kanonischen_root() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let mut sessions = Vec::new();
            for canonical in ["/first", "/second"] {
                let (mut control, _) = listener.accept().unwrap();
                sessions.push(std::thread::spawn(move || {
                    control
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    let mut reader = BufReader::new(control.try_clone().unwrap());
                    control.write_all(b"220 Root mapping test\r\n").unwrap();
                    let mut data_listener = None;
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap() == 0 {
                            break;
                        }
                        let command = line.trim_end_matches(['\r', '\n']);
                        let response = match command {
                            value if value.starts_with("USER ") => {
                                "331 Password required\r\n".into()
                            }
                            value if value.starts_with("PASS ") => "230 Logged in\r\n".into(),
                            "FEAT" => {
                                "211-Features\r\n MLST Type;Size;Modify;\r\n UTF8\r\n211 End\r\n"
                                    .into()
                            }
                            value if value.starts_with("OPTS ") || value == "TYPE I" => {
                                "200 Accepted\r\n".into()
                            }
                            value if value.starts_with("CWD ") => "250 Changed\r\n".into(),
                            "PWD" => format!("257 \"{canonical}\" is current directory\r\n"),
                            "EPSV" => {
                                let listener = TcpListener::bind("127.0.0.1:0").unwrap();
                                let port = listener.local_addr().unwrap().port();
                                data_listener = Some(listener);
                                format!("229 Entering Extended Passive Mode (|||{port}|)\r\n")
                            }
                            "MLSD" => {
                                control.write_all(b"150 Listing\r\n").unwrap();
                                let (mut data, _) = data_listener.take().unwrap().accept().unwrap();
                                data.write_all(b"type=dir;modify=20261018170000; from\r\ntype=dir;modify=20261018170000; to\r\n")
                                    .unwrap();
                                drop(data);
                                "226 Complete\r\n".into()
                            }
                            "QUIT" => break,
                            _ => panic!("Unerwarteter Befehl in rein lesender Rootprobe"),
                        };
                        if control.write_all(response.as_bytes()).is_err() {
                            break;
                        }
                    }
                }));
            }
            for session in sessions {
                session.join().unwrap();
            }
        });
        struct Secrets;
        impl crate::SecretResolver for Secrets {
            fn resolve(
                &self,
                _: &crate::KeychainSecretReference,
            ) -> io::Result<crate::SecretString> {
                crate::SecretString::new("anonymous-test".into())
            }
        }
        let connection = crate::FtpsConnectionConfig {
            host: "127.0.0.1".into(),
            alternate_hosts: vec![],
            port,
            username: "anonymous".into(),
            requested_root: "/".into(),
            transport_security: crate::FtpTransportSecurity::Plaintext,
            certificate: None,
            certificate_policy: None,
            password_reference: crate::KeychainSecretReference::new("Doppeldecker-Test", "mapping")
                .unwrap(),
        };
        let source = ProviderEndpoint::ftps(
            Arc::new(crate::FtpsVfs::connect(connection.clone(), Arc::new(Secrets)).unwrap()),
            Path::new("/from"),
        )
        .unwrap();
        let target = ProviderEndpoint::ftps(
            Arc::new(crate::FtpsVfs::connect(connection, Arc::new(Secrets)).unwrap()),
            Path::new("/to"),
        )
        .unwrap();
        let (_, target, shared) =
            bind_connected_queue_endpoints(source, target, true, Path::new("/to")).unwrap();
        assert!(
            !shared,
            "Die Quellverbindung würde den Zielroot anders abbilden"
        );
        let identity = target
            .file_context()
            .unwrap()
            .0
            .root_identity(Path::new("/to"))
            .unwrap();
        let crate::real_mode::RootIdentity::Ftps(identity) = identity else {
            panic!("FTPS-Root erwartet");
        };
        assert_eq!(identity.server.canonical_root, "/second");
        drop(target);
        server.join().unwrap();
    }

    #[test]
    fn provider_sync_erhaelt_den_unabhaengig_beobachteten_ftps_zielroot() {
        use std::io::{BufRead, BufReader};
        use std::net::TcpListener;
        use std::os::unix::fs::PermissionsExt;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let server_stop = stop.clone();
        let probe_connections = Arc::new(AtomicUsize::new(0));
        let server_probes = probe_connections.clone();
        let server = std::thread::spawn(move || {
            let mut sessions = Vec::new();
            let mut accepted = 0;
            while !server_stop.load(Ordering::SeqCst) {
                let (mut control, _) = match listener.accept() {
                    Ok(connection) => connection,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(error) => panic!("{error}"),
                };
                control.set_nonblocking(false).unwrap();
                accepted += 1;
                if accepted > 2 {
                    // Die Zielprobe darf erst nach korrekter Rootbindung starten.
                    // Der künstliche Server lehnt sie vor Login und jeder Mutation ab.
                    server_probes.fetch_add(1, Ordering::SeqCst);
                    control
                        .write_all(b"421 Probe intentionally unavailable\r\n")
                        .unwrap();
                    continue;
                }
                let (canonical, name) = if accepted == 1 {
                    ("/first", "from")
                } else {
                    ("/second", "to")
                };
                sessions.push(std::thread::spawn(move || {
                    control
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    let mut reader = BufReader::new(control.try_clone().unwrap());
                    control
                        .write_all(b"220 Sync root mapping test\r\n")
                        .unwrap();
                    let mut data_listener = None;
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap() == 0 {
                            break;
                        }
                        let command = line.trim_end_matches(['\r', '\n']);
                        let response = match command {
                            value if value.starts_with("USER ") => {
                                "331 Password required\r\n".into()
                            }
                            value if value.starts_with("PASS ") => "230 Logged in\r\n".into(),
                            "FEAT" => {
                                "211-Features\r\n MLST Type;Size;Modify;\r\n UTF8\r\n211 End\r\n"
                                    .into()
                            }
                            value if value.starts_with("OPTS ") || value == "TYPE I" => {
                                "200 Accepted\r\n".into()
                            }
                            value if value.starts_with("CWD ") => "250 Changed\r\n".into(),
                            "PWD" => format!("257 \"{canonical}\" is current directory\r\n"),
                            "EPSV" => {
                                let listener = TcpListener::bind("127.0.0.1:0").unwrap();
                                let port = listener.local_addr().unwrap().port();
                                data_listener = Some(listener);
                                format!("229 Entering Extended Passive Mode (|||{port}|)\r\n")
                            }
                            "MLSD" => {
                                control.write_all(b"150 Listing\r\n").unwrap();
                                let (mut data, _) = data_listener.take().unwrap().accept().unwrap();
                                write!(data, "type=dir;modify=20261019000000; {name}\r\n").unwrap();
                                drop(data);
                                "226 Complete\r\n".into()
                            }
                            "QUIT" => break,
                            _ => {
                                panic!("Unerwarteter Befehl in rein lesender Rootprobe: {command}")
                            }
                        };
                        if control.write_all(response.as_bytes()).is_err() {
                            break;
                        }
                    }
                }));
            }
            for session in sessions {
                session.join().unwrap();
            }
        });
        struct Secrets;
        impl crate::SecretResolver for Secrets {
            fn resolve(
                &self,
                _: &crate::KeychainSecretReference,
            ) -> io::Result<crate::SecretString> {
                crate::SecretString::new("anonymous-test".into())
            }
        }
        let connection = crate::FtpsConnectionConfig {
            host: "127.0.0.1".into(),
            alternate_hosts: vec![],
            port,
            username: "anonymous".into(),
            requested_root: "/".into(),
            transport_security: crate::FtpTransportSecurity::Plaintext,
            certificate: None,
            certificate_policy: None,
            password_reference: crate::KeychainSecretReference::new(
                "Doppeldecker-Test",
                "sync-mapping",
            )
            .unwrap(),
        };
        let endpoint = |root: &str| {
            Box::new(BidirectionalQueueEndpoint::Ftps {
                connection: Box::new(connection.clone()),
                root: root.into(),
            })
        };
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        crate::local_fs::write_acl_exact(&root, None).unwrap();
        let queue = OperationQueue::open(root.join("queue.json")).unwrap();
        assert!(queue._process_lock.root.has_exclusive_namespace().unwrap());
        let entry = queue
            .enqueue_claimed(QueueOperation::ProviderSync {
                source: endpoint("/from"),
                target: endpoint("/to"),
                options: SyncOptions::default(),
                expected_plan: Box::default(),
            })
            .unwrap();
        let result = prepare_provider_queue_entry(&queue, entry, Arc::new(Secrets));
        stop.store(true, Ordering::SeqCst);
        server.join().unwrap();
        let error = result
            .err()
            .expect("Der Testserver verweigert die Capability-Verbindung");
        assert!(
            probe_connections.load(Ordering::SeqCst) > 0,
            "Sync verlor den unabhängig beobachteten Zielroot vor der Capability-Grenze: {error}"
        );
        assert!(queue.snapshot().entries[0].attention.is_none());
        assert_eq!(queue.snapshot().entries[0].state, QueueState::Validating);
    }

    #[test]
    fn provider_sync_namespacefehler_wird_nicht_zu_secret_attention() {
        let temp = tempfile::tempdir().unwrap();
        let source = std::fs::canonicalize(temp.path()).unwrap();
        let target = source.join("unterordner");
        std::fs::create_dir(&target).unwrap();
        let queue = OperationQueue::open(source.join("state/queue.json")).unwrap();
        let queued = queue
            .enqueue(QueueOperation::ProviderSync {
                source: local_bidirectional_endpoint(&source),
                target: local_bidirectional_endpoint(&target),
                options: SyncOptions::default(),
                expected_plan: Box::new(SyncPlan::default()),
            })
            .unwrap();
        let claimed = queue.claim_next().unwrap().unwrap();

        let error = prepare_provider_queue_entry(&queue, claimed, no_secrets())
            .err()
            .expect("verschachtelte Laufzeit-Roots müssen unverändert scheitern");

        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        let entry = queue
            .snapshot()
            .entries
            .into_iter()
            .find(|entry| entry.operation_id == queued.operation_id)
            .unwrap();
        assert_eq!(entry.state, QueueState::Validating);
        assert!(entry.attention.is_none());
        assert!(!entry
            .error
            .as_deref()
            .is_some_and(|message| message.contains("SECRET")));
    }

    #[test]
    fn protokollvorbereitung_unterscheidet_zugangsdaten_und_namespacefehler() {
        let temp = tempfile::tempdir().unwrap();
        let queue = OperationQueue::open(temp.path().join("queue.json")).unwrap();
        let entry = queue.enqueue_claimed(file_operation("namespace")).unwrap();
        let error = prepare_protocol_queue_run(
            &queue,
            entry.operation_id.clone(),
            &SyncPlan::default(),
            "Test",
            || Ok(LocalVfs::new()),
            |_| {
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Root ist nicht zugänglich",
                ))
            },
        )
        .err()
        .expect("Rootfehler muss erhalten bleiben");
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(queue.snapshot().entries[0].attention.is_none());
        let result = prepare_protocol_queue_run(
            &queue,
            entry.operation_id,
            &SyncPlan::default(),
            "Test",
            || {
                Err::<LocalVfs, _>(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Secret abgelehnt",
                ))
            },
            |_| panic!("ohne Verbindung darf die Vorbereitung nicht starten"),
        )
        .unwrap();
        assert!(matches!(
            result,
            SftpQueuePreparation::AwaitingConfirmation { .. }
        ));
        assert!(matches!(
            queue.snapshot().entries[0].attention,
            Some(QueueAttention::Manual { .. })
        ));
    }

    #[test]
    fn provider_delete_prueft_plan_vor_und_nach_capability_probe() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let selected = root.join("datei.txt");
        std::fs::write(&selected, b"alt").unwrap();
        let vfs = LocalVfs::new();
        let expected =
            crate::plan_remote_delete(&vfs, &root, std::slice::from_ref(&selected)).unwrap();

        std::fs::write(&selected, b"vorher geaendert").unwrap();
        let probe_called = std::cell::Cell::new(false);
        let error = bind_provider_delete_around_probe(&vfs, &root, &expected, || {
            probe_called.set(true);
            Ok(())
        })
        .unwrap_err();
        assert_eq!(crate::error_code(&error), crate::ErrorCode::PlanDrift);
        assert!(!probe_called.get(), "Drift muss vor der Probe stoppen");

        std::fs::write(&selected, b"frisch").unwrap();
        let expected =
            crate::plan_remote_delete(&vfs, &root, std::slice::from_ref(&selected)).unwrap();
        let error = bind_provider_delete_around_probe(&vfs, &root, &expected, || {
            std::fs::write(&selected, b"in der Probe geaendert").unwrap();
            Ok(())
        })
        .unwrap_err();
        assert_eq!(crate::error_code(&error), crate::ErrorCode::PlanDrift);
        assert_eq!(std::fs::read(&selected).unwrap(), b"in der Probe geaendert");
    }

    fn file_operation(name: &str) -> QueueOperation {
        QueueOperation::File {
            kind: FileQueueKind::Copy,
            items: vec![format!("/tmp/{name}")],
            destination: "/tmp/ziel".into(),
            overwrite: false,
            expected_conflicts: Vec::new(),
            keep_both_targets: Vec::new(),
            expected_conflict_proofs: Vec::new(),
            local_replace_best_effort_expected: Some(false),
            local_copy_new_best_effort_expected: None,
        }
    }

    fn webdav_delete_operation() -> QueueOperation {
        let root = "/daten";
        let selected = "/daten/datei.txt";
        let connection = WebDavConnectionConfig {
            origin: "https://dav.example.test".into(),
            username: "test".into(),
            requested_root: root.into(),
            certificate: FtpsCertificatePin { sha256: [4; 32] },
            certificate_policy: FtpsCertificatePolicy::WebPkiAndPin,
            password_reference: KeychainSecretReference::new("Doppeldecker", "dav-test").unwrap(),
        };
        let root_identity = crate::RootIdentity::WebDav(crate::WebDavRootIdentity {
            server: crate::WebDavServerIdentity {
                origin: connection.origin.clone(),
                certificate: connection.certificate.clone(),
                account_digest: [5; 32],
                canonical_root: root.into(),
                dav_header_digest: [6; 32],
                server_header_digest: [7; 32],
                legacy_server_header_digests: Vec::new(),
            },
            virtual_root: root.into(),
            root_etag: "\"root-42\"".into(),
            namespace_only: false,
            session_generation: 3,
        });
        QueueOperation::ProviderDelete {
            endpoint: Box::new(BidirectionalQueueEndpoint::WebDav {
                connection: Box::new(connection),
                root: root.into(),
            }),
            mode: RemoteDeleteMode::Permanent,
            expected_plan: Box::new(RemoteDeletePlan {
                root: root.into(),
                root_identity,
                items: vec![crate::RemoteDeleteItem {
                    path: selected.into(),
                    is_dir: false,
                    entries: 1,
                    bytes: 7,
                    digest: [8; 32],
                    source_proof: crate::RemoteDeleteSourceProof::default(),
                    records: vec![crate::RemoteDeleteRecord {
                        path: selected.into(),
                        is_dir: false,
                        size: 7,
                        provider_token: Some(b"\"datei-1\"".to_vec()),
                        content_digest: Some([9; 32]),
                        mtime: None,
                    }],
                }],
                entries: 1,
                bytes: 7,
                digest: [10; 32],
            }),
        }
    }

    #[test]
    fn queue_rejects_new_unbound_webdav_deletes_before_persistence() {
        let temp = tempfile::tempdir().unwrap();
        let journal = temp.path().join("queue.json");
        let queue = OperationQueue::open(&journal).unwrap();
        let mut operation = webdav_delete_operation();
        let QueueOperation::ProviderDelete { expected_plan, .. } = &mut operation else {
            unreachable!();
        };
        let crate::RootIdentity::WebDav(identity) = &mut expected_plan.root_identity else {
            unreachable!();
        };
        identity.session_generation = 0;
        assert!(queue.enqueue(operation).is_err());
        drop(queue);
        assert!(OperationQueue::open(journal).unwrap().snapshot().entries.is_empty());
    }

    #[test]
    fn claimed_local_resume_rejects_an_unrelated_remote_profile() {
        let temp = tempfile::tempdir().unwrap();
        let source_root = temp.path().canonicalize().unwrap().join("source");
        let target_root = source_root.with_file_name("target");
        std::fs::create_dir(&source_root).unwrap();
        std::fs::create_dir(&target_root).unwrap();
        let source = source_root.join("fixture.txt");
        std::fs::write(&source, b"fixture").unwrap();
        let plan = crate::resumable_copy::prepare_resume_copies(&[source], &target_root, None)
            .unwrap()
            .pop()
            .unwrap();
        let journal = temp.path().join("queue.json");
        let queue = OperationQueue::open(&journal).unwrap();
        let profile =
            crate::RemoteProfileBinding::new(crate::RemoteProfileProtocol::Webdav, "fixture", 1)
                .unwrap();
        let operation = QueueOperation::ResumableCopy { plan: Box::new(plan), checkpoint: None };
        assert!(queue.enqueue_claimed_with_profile_bindings(operation, vec![profile]).is_err());
        drop(queue);
        assert!(OperationQueue::open(journal).unwrap().snapshot().entries.is_empty());
    }

    #[test]
    fn queue_snapshots_tragen_eine_persistente_monotone_revision() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let queue = OperationQueue::open(&path).unwrap();
        assert_eq!(queue.snapshot().revision, 0);

        queue.enqueue(file_operation("revision")).unwrap();
        let after_enqueue = queue.snapshot().revision;
        assert_eq!(after_enqueue, 1);
        queue.set_paused(true).unwrap();
        let after_pause = queue.snapshot().revision;
        assert_eq!(after_pause, 2);
        drop(queue);

        let reopened = OperationQueue::open(path).unwrap();
        assert_eq!(reopened.snapshot().revision, after_pause);
        assert!(reopened.snapshot().revision > after_enqueue);
    }

    fn late_commit_operations(root: &Path) -> Vec<(&'static str, QueueOperation)> {
        let source = root.join("quelle");
        let target = root.join("ziel");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::create_dir_all(&target).unwrap();
        let source_file = source.join("datei.txt");
        std::fs::write(&source_file, b"inhalt").unwrap();
        let delete_plan = crate::plan_remote_delete(
            &LocalVfs::new(),
            &source,
            std::slice::from_ref(&source_file),
        )
        .unwrap();
        let source_endpoint = local_bidirectional_endpoint(&source);
        let target_endpoint = local_bidirectional_endpoint(&target);
        let ftps_connection = FtpsConnectionConfig {
            host: "ftp.example.test".into(),
            alternate_hosts: Vec::new(),
            port: 21,
            username: "test".into(),
            requested_root: "/daten".into(),
            transport_security: FtpTransportSecurity::Plaintext,
            certificate: None,
            certificate_policy: None,
            password_reference: KeychainSecretReference::new("Doppeldecker", "ftp-test").unwrap(),
        };
        let webdav_connection = WebDavConnectionConfig {
            origin: "https://dav.example.test".into(),
            username: "test".into(),
            requested_root: "/daten".into(),
            certificate: FtpsCertificatePin { sha256: [4; 32] },
            certificate_policy: FtpsCertificatePolicy::WebPkiAndPin,
            password_reference: KeychainSecretReference::new("Doppeldecker", "dav-test").unwrap(),
        };
        vec![
            ("lokale Datei", file_operation("late-commit")),
            (
                "Provider-Datei",
                QueueOperation::ProviderFile {
                    kind: FileQueueKind::Copy,
                    source: source_endpoint.clone(),
                    target: target_endpoint.clone(),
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
                },
            ),
            (
                "Provider-Löschen",
                QueueOperation::ProviderDelete {
                    endpoint: source_endpoint.clone(),
                    mode: RemoteDeleteMode::Permanent,
                    expected_plan: Box::new(delete_plan),
                },
            ),
            (
                "lokaler Sync",
                QueueOperation::Sync {
                    source: source.to_string_lossy().into_owned(),
                    target: target.to_string_lossy().into_owned(),
                    sandbox: None,
                    options: SyncOptions::default(),
                    expected_plan: Box::new(SyncPlan::default()),
                },
            ),
            ("SFTP", sftp_operation()),
            (
                "FTP/FTPS",
                QueueOperation::FtpsSync {
                    direction: SftpQueueDirection::Upload,
                    connection: Box::new(ftps_connection),
                    local_root: source.to_string_lossy().into_owned(),
                    remote_root: "/ziel".into(),
                    options: SyncOptions::default(),
                    expected_plan: Box::new(SyncPlan::default()),
                },
            ),
            (
                "WebDAV",
                QueueOperation::WebDavSync {
                    direction: SftpQueueDirection::Upload,
                    connection: Box::new(webdav_connection),
                    local_root: source.to_string_lossy().into_owned(),
                    remote_root: "/ziel".into(),
                    options: SyncOptions::default(),
                    expected_plan: Box::new(SyncPlan::default()),
                },
            ),
            ("SMB", smb_operation()),
            (
                "Provider-Sync",
                QueueOperation::ProviderSync {
                    source: source_endpoint.clone(),
                    target: target_endpoint.clone(),
                    options: SyncOptions::default(),
                    expected_plan: Box::new(SyncPlan::default()),
                },
            ),
            (
                "bidirektional",
                QueueOperation::Bidirectional {
                    pair_id: PairId([7; 16]),
                    pair_name: "Late Commit".into(),
                    left: source_endpoint,
                    right: target_endpoint,
                    baseline_path: root.join("state/pair.json").to_string_lossy().into_owned(),
                    resolutions: Vec::new(),
                    expected_baseline_digest: None,
                    expected_plan_digest: [8; 32],
                },
            ),
        ]
    }
