    fn make_sync_options_invalid(operation: &mut QueueOperation) -> bool {
        let options = match operation {
            QueueOperation::Sync { options, .. }
            | QueueOperation::SftpSync { options, .. }
            | QueueOperation::FtpsSync { options, .. }
            | QueueOperation::WebDavSync { options, .. }
            | QueueOperation::SmbSync { options, .. }
            | QueueOperation::ProviderSync { options, .. } => options,
            _ => return false,
        };
        options.exclude = vec!["../ausbruch".into()];
        true
    }

    #[test]
    fn alle_sync_queueklassen_validieren_optionen_vor_persistenz_und_verbindung() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let resolves = Arc::new(AtomicUsize::new(0));
        let secrets: Arc<dyn SecretResolver> = Arc::new(CountingSecrets(resolves.clone()));
        let execution = LocalQueueExecution {
            sandbox: None,
            sync_quarantine: None,
            max_delete_entries: 100,
            max_delete_fraction: 1.0,
        };

        for (index, (name, mut operation)) in late_commit_operations(&root)
            .into_iter()
            .filter(|(_, operation)| {
                matches!(
                    operation,
                    QueueOperation::Sync { .. }
                        | QueueOperation::SftpSync { .. }
                        | QueueOperation::FtpsSync { .. }
                        | QueueOperation::WebDavSync { .. }
                        | QueueOperation::SmbSync { .. }
                        | QueueOperation::ProviderSync { .. }
                )
            })
            .enumerate()
        {
            assert!(make_sync_options_invalid(&mut operation));
            let queue =
                OperationQueue::open(root.join(format!("sync-invalid-{index}.json"))).unwrap();
            let enqueue_error = queue.enqueue(operation.clone()).unwrap_err();
            assert_eq!(enqueue_error.kind(), io::ErrorKind::InvalidInput, "{name}");
            assert!(queue.snapshot().entries.is_empty(), "{name}");

            // Ein bereits persistierter Altstand wird unmittelbar vor der
            // Ausführung erneut geprüft. Auch hier darf kein Secretresolver laufen.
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
                operation_id: format!("ungueltig-{index}"),
                operation: operation.clone(),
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
            let before = resolves.load(Ordering::SeqCst);
            let result: io::Result<()> = match operation {
                QueueOperation::Sync { .. } => execute_local_queue_entry(
                    &queue,
                    entry,
                    &execution,
                    &Cancel::new(),
                    &mut |_| {},
                )
                .map(|_| ()),
                QueueOperation::SftpSync { .. } => {
                    prepare_sftp_queue_entry(&queue, entry, secrets.clone()).map(|_| ())
                }
                QueueOperation::FtpsSync { .. } => {
                    prepare_ftps_queue_entry(&queue, entry, secrets.clone()).map(|_| ())
                }
                QueueOperation::WebDavSync { .. } => {
                    prepare_webdav_queue_entry(&queue, entry, secrets.clone()).map(|_| ())
                }
                QueueOperation::SmbSync { .. } => {
                    prepare_smb_queue_entry(&queue, entry, secrets.clone()).map(|_| ())
                }
                QueueOperation::ProviderSync { .. } => {
                    prepare_provider_queue_entry(&queue, entry, secrets.clone()).map(|_| ())
                }
                _ => unreachable!(),
            };
            let execute_error = result.unwrap_err();
            assert_eq!(execute_error.kind(), io::ErrorKind::InvalidInput, "{name}");
            assert_eq!(resolves.load(Ordering::SeqCst), before, "{name}");
        }
    }

    #[test]
    fn enqueue_erkennt_spaeten_commit_fuer_jede_tauri_operationsklasse() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        for (index, (name, operation)) in late_commit_operations(&root).into_iter().enumerate() {
            let path = root.join(format!("state/queue-{index}.json"));
            let queue = OperationQueue::open(&path).unwrap();
            let entry = queue
                .enqueue_reconciled_using(operation.clone(), |path, snapshot| {
                    write_snapshot(path, snapshot)?;
                    Err(io::Error::other(
                        "Rename wirkte, Eltern-fsync meldet Fehler",
                    ))
                })
                .unwrap_or_else(|error| panic!("{name}: später Commit blieb unklar: {error}"));
            let disk = read_snapshot(&path).unwrap();
            assert_eq!(disk, queue.snapshot(), "{name}: RAM und Disk driften");
            assert_eq!(disk.entries.as_slice(), [entry], "{name}: Doppelenqueue");
        }
    }

    #[test]
    fn enqueue_vor_rename_fehler_bleibt_ohne_doppelten_eintrag_retryfaehig() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("state/queue.json");
        let queue = OperationQueue::open(&path).unwrap();
        let operation = file_operation("retry");
        let error = queue
            .enqueue_reconciled_using(operation.clone(), |_, _| {
                Err(io::Error::other("Schreiben stoppte sicher vor Rename"))
            })
            .unwrap_err();
        assert!(error.to_string().contains("vor Rename"));
        assert!(queue.snapshot().entries.is_empty());

        let entry = queue.enqueue_reconciled(operation).unwrap();
        assert_eq!(queue.snapshot().entries.as_slice(), [entry]);
        assert_eq!(read_snapshot(&path).unwrap(), queue.snapshot());
    }

    #[test]
    fn enqueue_reconcile_akzeptiert_keinen_duplikat_oder_zusatzeintrag() {
        let temp = tempfile::tempdir().unwrap();
        for (name, mutate) in [
            (
                "Duplikat",
                (|persisted: &mut QueueSnapshot| {
                    persisted.entries.push(persisted.entries[0].clone());
                }) as fn(&mut QueueSnapshot),
            ),
            ("Zusatz", |persisted: &mut QueueSnapshot| {
                let mut extra = persisted.entries[0].clone();
                extra.operation_id = "fremder-zusatzeintrag".into();
                persisted.entries.push(extra);
            }),
        ] {
            let path = temp.path().join(format!("state/{name}.json"));
            let queue = OperationQueue::open(&path).unwrap();
            let error = queue
                .enqueue_reconciled_using(file_operation(name), |path, snapshot| {
                    let mut persisted = snapshot.clone();
                    mutate(&mut persisted);
                    write_snapshot(path, &persisted)?;
                    Err(io::Error::other("Schreiben meldet einen späten Fehler"))
                })
                .unwrap_err();

            assert_eq!(
                crate::error_code(&error),
                crate::ErrorCode::OutcomeUnclear,
                "{name} darf den erwarteten Eintrag nicht als Commitbeweis verwenden"
            );
            let retry = queue
                .enqueue_reconciled(file_operation("gesperrt"))
                .unwrap_err();
            assert_eq!(crate::error_code(&retry), crate::ErrorCode::OutcomeUnclear);
        }
    }

    #[test]
    fn enqueue_reconcile_akzeptiert_keine_veraenderte_operation_oder_state() {
        let temp = tempfile::tempdir().unwrap();
        for (name, mutate) in [
            (
                "andere-operation",
                (|persisted: &mut QueueSnapshot| {
                    persisted.entries[0].operation = file_operation("manipuliert");
                }) as fn(&mut QueueSnapshot),
            ),
            ("anderer-state", |persisted: &mut QueueSnapshot| {
                persisted.entries[0].state = QueueState::Running;
            }),
        ] {
            let path = temp.path().join(format!("state/{name}.json"));
            let queue = OperationQueue::open(&path).unwrap();
            let error = queue
                .enqueue_reconciled_using(file_operation(name), |path, snapshot| {
                    let mut persisted = snapshot.clone();
                    mutate(&mut persisted);
                    write_snapshot(path, &persisted)?;
                    Err(io::Error::other("Schreiben meldet einen späten Fehler"))
                })
                .unwrap_err();

            assert_eq!(
                crate::error_code(&error),
                crate::ErrorCode::OutcomeUnclear,
                "{name} darf trotz gleicher ID nicht als Commitbeweis gelten"
            );
        }
    }

    #[test]
    fn unklarer_enqueue_readback_sperrt_jede_weitere_queue_mutation() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("state/queue.json");
        let queue = OperationQueue::open(&path).unwrap();
        let error = queue
            .enqueue_reconciled_using(file_operation("unklar"), |path, snapshot| {
                let mut foreign = snapshot.clone();
                foreign.entries[0].operation = file_operation("fremd");
                write_snapshot(path, &foreign)?;
                Err(io::Error::other("Rename wirkte mit unerwartetem Stand"))
            })
            .unwrap_err();
        assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
        let retry = queue
            .enqueue_reconciled(file_operation("nicht-mehr-schreiben"))
            .unwrap_err();
        assert_eq!(crate::error_code(&retry), crate::ErrorCode::OutcomeUnclear);
        assert_eq!(read_snapshot(&path).unwrap().entries.len(), 1);
    }
