    #[test]
    fn journalwachstum_nach_metadatenpruefung_ueberschreitet_die_grenze_nicht_still() {
        let mut payload = serde_json::to_vec(&QueueSnapshot::default()).unwrap();
        let advertised_len = payload.len() as u64;
        let max_bytes = advertised_len + 8;
        // Whitespace nach einem gültigen JSON-Dokument würde serde akzeptieren.
        // Der Leser muss trotzdem die tatsächliche Dateigröße nach dem begrenzten
        // Read prüfen, nicht nur die zuvor gemeldete Metadatenlänge.
        payload.resize((max_bytes + 1) as usize, b' ');

        let error =
            read_snapshot_from_reader(std::io::Cursor::new(payload), advertised_len, max_bytes)
                .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("Größenbegrenzung"));
    }

    #[test]
    fn lokales_v1_journal_wird_atomar_auf_aktuelle_version_migriert() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let mut old = QueueSnapshot {
            version: 1,
            ..QueueSnapshot::default()
        };
        old.entries.push(QueueEntry {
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
            operation_id: "alt-lokal".into(),
            operation: file_operation("alt"),
            profile_bindings: Vec::new(),
            created_unix_ms: 1,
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
        });
        std::fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();

        let queue = OperationQueue::open(&path).unwrap();
        assert_eq!(queue.snapshot().version, QUEUE_JOURNAL_VERSION);
        drop(queue);
        let persisted: QueueSnapshot =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(persisted.version, QUEUE_JOURNAL_VERSION);
        assert_eq!(persisted.entries[0].operation_id, "alt-lokal");
    }

    #[test]
    fn altes_webdav_journal_ohne_root_etag_wird_sichtbar_stillgelegt() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let snapshot = QueueSnapshot {
            version: 15,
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
                operation_id: "alt-webdav".into(),
                operation: webdav_delete_operation(),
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
        let mut value = serde_json::to_value(snapshot).unwrap();
        value["entries"][0]["operation"]["expected_plan"]["root_identity"]["identity"]
            .as_object_mut()
            .unwrap()
            .remove("root_etag");
        std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();

        let queue = OperationQueue::open(&path).unwrap();
        let entry = &queue.snapshot().entries[0];
        assert_eq!(entry.state, QueueState::Failed);
        assert_eq!(entry.error.as_deref(), Some(LEGACY_WEBDAV_REPLAN_ERROR));
        assert!(is_valid_legacy_unbound_webdav_delete(entry));
        let retry_error = queue.retry("alt-webdav").unwrap_err();
        assert_eq!(crate::error_code(&retry_error), crate::ErrorCode::PlanDrift);
        queue
            .acknowledge_legacy_webdav_delete("alt-webdav", false)
            .unwrap();
        assert!(queue.snapshot().entries.is_empty());
        drop(queue);

        let persisted: QueueSnapshot =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(persisted.version, QUEUE_JOURNAL_VERSION);
        assert!(persisted.entries.is_empty());
    }

    #[test]
    fn webdav_v17_mit_leerem_server_digest_blockiert_nur_den_alteintrag() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let mut operation = webdav_delete_operation();
        let QueueOperation::ProviderDelete { expected_plan, .. } = &mut operation else {
            unreachable!("Testhelfer liefert Remote-Löschen")
        };
        let crate::RootIdentity::WebDav(identity) = &mut expected_plan.root_identity else {
            unreachable!("Testhelfer liefert WebDAV")
        };
        identity.server.server_header_digest = *blake3::hash(&[]).as_bytes();
        let snapshot = QueueSnapshot {
            version: 17,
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
                operation_id: "v17-headerlos".into(),
                operation,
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

        let queue = OperationQueue::open(&path).unwrap();
        let migrated = &queue.snapshot().entries[0];
        assert_eq!(migrated.state, QueueState::Failed);
        assert_eq!(migrated.error_code, Some(crate::ErrorCode::PlanDrift));
        assert!(has_legacy_unbound_webdav_delete(migrated));
        assert_eq!(queue.snapshot().version, QUEUE_JOURNAL_VERSION);
    }

    #[test]
    fn v18_bewahrt_bereits_stillgelegten_webdav_altplan_als_sicher_ungestartet() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let mut operation = webdav_delete_operation();
        let QueueOperation::ProviderDelete { expected_plan, .. } = &mut operation else {
            unreachable!("Testhelfer liefert Remote-Löschen")
        };
        let crate::RootIdentity::WebDav(identity) = &mut expected_plan.root_identity else {
            unreachable!("Testhelfer liefert WebDAV")
        };
        identity.root_etag = LEGACY_UNBOUND_WEBDAV_ETAG.into();
        let snapshot = QueueSnapshot {
            version: 18,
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
                operation_id: "v18-bereits-stillgelegt".into(),
                operation,
                profile_bindings: Vec::new(),
                created_unix_ms: 0,
                state: QueueState::Failed,
                attempts: 0,
                progress: Progress::default(),
                attention: None,
                error: Some(LEGACY_WEBDAV_REPLAN_ERROR.into()),
                error_code: Some(crate::ErrorCode::PlanDrift),
                temp_recovery_paths: Vec::new(),
                retained_backup_paths: Vec::new(),
                recovery_available: false,
                bidirectional_completion_recovery: None,
            }],
        };
        std::fs::write(&path, serde_json::to_vec(&snapshot).unwrap()).unwrap();

        let queue = OperationQueue::open(&path).unwrap();
        let migrated = &queue.snapshot().entries[0];
        assert_eq!(migrated.state, QueueState::Failed);
        assert_eq!(migrated.error_code, Some(crate::ErrorCode::PlanDrift));
        assert_eq!(migrated.error.as_deref(), Some(LEGACY_WEBDAV_REPLAN_ERROR));
        assert!(is_valid_legacy_unbound_webdav_delete(migrated));
        queue
            .acknowledge_legacy_webdav_delete("v18-bereits-stillgelegt", false)
            .unwrap();
        assert!(queue.snapshot().entries.is_empty());
    }

    /// Die Gültigkeit eines migrierten WebDAV-Altstands darf nicht am deutschen
    /// Fehlertext hängen. Sonst hätte eine bloße Umformulierung der Konstante das
    /// Öffnen des **gesamten** Journals scheitern lassen — für jedes Fenster und
    /// die CLI, samt aller übrigen Einträge.
    #[test]
    fn webdav_altstand_bleibt_ohne_seinen_deutschen_fehlertext_gueltig() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let legacy_entry = |operation_id: &str, state: QueueState, phase: &str, code| {
            let mut operation = webdav_delete_operation();
            let QueueOperation::ProviderDelete { expected_plan, .. } = &mut operation else {
                unreachable!("Testhelfer liefert Remote-Löschen")
            };
            let crate::RootIdentity::WebDav(identity) = &mut expected_plan.root_identity else {
                unreachable!("Testhelfer liefert WebDAV")
            };
            identity.root_etag = LEGACY_UNBOUND_WEBDAV_ETAG.into();
            QueueEntry {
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
                state,
                attempts: 0,
                progress: Progress {
                    phase: phase.into(),
                    ..Progress::default()
                },
                attention: None,
                // Bewusst ein anderer Text als die Prosakonstante: Genau das simuliert
                // eine spätere Umformulierung.
                error: Some("umformulierter Hinweis ohne die alte Prosa".into()),
                error_code: Some(code),
                temp_recovery_paths: Vec::new(),
                retained_backup_paths: Vec::new(),
                recovery_available: false,
                bidirectional_completion_recovery: None,
            }
        };
        let snapshot = QueueSnapshot {
            version: QUEUE_JOURNAL_VERSION,
            revision: 0,
            paused: false,
            stop_on_error: false,
            entries: vec![
                legacy_entry(
                    "altstand-sicher",
                    QueueState::Failed,
                    "",
                    crate::ErrorCode::PlanDrift,
                ),
                legacy_entry(
                    "altstand-unklar",
                    QueueState::Interrupted,
                    "recovery",
                    crate::ErrorCode::OutcomeUnclear,
                ),
            ],
        };
        std::fs::write(&path, serde_json::to_vec(&snapshot).unwrap()).unwrap();

        // Ohne die typisierte Einordnung scheitert schon dieses Öffnen.
        let queue = OperationQueue::open(&path).unwrap();
        let entries = queue.snapshot().entries;
        assert_eq!(entries.len(), 2);
        assert_eq!(
            classify_legacy_unbound_webdav_delete(&entries[0]),
            Some(LegacyUnboundWebDavDelete::SafeReplan)
        );
        assert_eq!(
            classify_legacy_unbound_webdav_delete(&entries[1]),
            Some(LegacyUnboundWebDavDelete::PossiblePartialEffect)
        );

        // Der sichere Altstand bleibt verwerfbar, der unklare verlangt weiterhin die
        // ausdrückliche Bestätigung der manuellen Prüfung.
        let unbestaetigt = queue
            .acknowledge_legacy_webdav_delete("altstand-unklar", false)
            .unwrap_err();
        assert_eq!(
            crate::error_code(&unbestaetigt),
            crate::ErrorCode::ConfirmationMismatch
        );
        queue
            .acknowledge_legacy_webdav_delete("altstand-sicher", false)
            .unwrap();
        queue
            .acknowledge_legacy_webdav_delete("altstand-unklar", true)
            .unwrap();
        let rest = queue.snapshot().entries;
        assert_eq!(rest.len(), 1);
        assert_eq!(rest[0].state, QueueState::Cancelled);
    }

    #[test]
    fn v18_remote_loeschplaene_werden_nach_identitaetswechsel_nie_wiederholt() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let entry = |operation_id: &str, state: QueueState, attempts| QueueEntry {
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
            operation: webdav_delete_operation(),
            profile_bindings: Vec::new(),
            created_unix_ms: 0,
            state,
            attempts,
            progress: Progress::default(),
            attention: None,
            error: None,
            error_code: None,
            temp_recovery_paths: Vec::new(),
            retained_backup_paths: Vec::new(),
            recovery_available: false,
            bidirectional_completion_recovery: None,
        };
        let snapshot = QueueSnapshot {
            version: 18,
            revision: 0,
            paused: false,
            stop_on_error: false,
            entries: vec![
                entry("v18-pending", QueueState::Pending, 0),
                entry("v18-running", QueueState::Running, 1),
            ],
        };
        std::fs::write(&path, serde_json::to_vec(&snapshot).unwrap()).unwrap();

        let queue = OperationQueue::open(path).unwrap();
        let migrated = queue.snapshot();

        assert_eq!(migrated.version, QUEUE_JOURNAL_VERSION);
        assert_eq!(migrated.entries[0].state, QueueState::Failed);
        assert_eq!(
            migrated.entries[0].error_code,
            Some(crate::ErrorCode::ReplanRequired)
        );
        assert_eq!(
            migrated.entries[0].error.as_deref(),
            Some(LEGACY_REMOTE_IDENTITY_REPLAN_ERROR)
        );
        assert_eq!(migrated.entries[1].state, QueueState::Interrupted);
        assert_eq!(
            migrated.entries[1].error_code,
            Some(crate::ErrorCode::OutcomeUnclear)
        );
        assert_eq!(
            migrated.entries[1].error.as_deref(),
            Some(LEGACY_REMOTE_IDENTITY_UNCLEAR_ERROR)
        );
        assert_eq!(
            crate::error_code(&queue.retry("v18-pending").unwrap_err()),
            crate::ErrorCode::ReplanRequired
        );
        queue.discard_replan_required("v18-pending").unwrap();
        assert_eq!(queue.snapshot().entries.len(), 1);
    }

    /// Regression: Ein von außen verändertes Journal kann jede nicht leere
    /// Zeichenkette als Operations-ID mitbringen. Ein Schnitt nach acht *Bytes*
    /// fiele bei Mehrbyte-Zeichen mitten hinein und beendete den Queue-Worker mit
    /// einer Panik, statt den Eintrag fail-closed zu melden.
    #[test]
    fn kurzform_einer_operations_id_schneidet_nach_zeichen() {
        assert_eq!(short_id("0123456789abcdef0123456789abcdef"), "01234567");
        assert_eq!(short_id("äöüäöüäöü"), "äöüäöüäö");
        assert_eq!(short_id("kurz"), "kurz");
        assert_eq!(short_id(""), "");
    }

    #[test]
    fn fortschrittsfehler_erhaelt_recovery_bis_ins_dauerhafte_queuejournal() {
        let path = "/isoliert/stage/rest".to_owned();
        let execution = Err::<(), _>(crate::error::with_recovery_paths(
            crate::coded_error(
                io::ErrorKind::Other,
                crate::ErrorCode::OutcomeUnclear,
                "Commit unklar",
            ),
            std::slice::from_ref(&path),
        ));
        let error = possible_mutation_progress_error(io::Error::other("Journal voll"), &execution);
        assert_eq!(crate::error::recovery_paths(&error), vec![path.clone()]);
        let temp = tempfile::tempdir().unwrap();
        let journal = temp.path().join("queue.json");
        let queue = OperationQueue::open(&journal).unwrap();
        let queued = queue.enqueue(file_operation("recovery-wrapper")).unwrap();
        queue.claim_next().unwrap().unwrap();
        queue.mark_running(&queued.operation_id).unwrap();
        queue
            .fail_coded(&queued.operation_id, Progress::default(), &error)
            .unwrap();
        drop(queue);
        let queue = OperationQueue::open(&journal).unwrap();
        let entry = &queue.snapshot().entries[0];
        assert_eq!(entry.temp_recovery_paths, vec![path]);
        assert_eq!(entry.error_code, Some(crate::ErrorCode::OutcomeUnclear));
        assert_eq!(
            crate::error_code(&queue.retry(&queued.operation_id).unwrap_err()),
            crate::ErrorCode::OutcomeUnclear
        );
    }

    #[test]
    fn weitere_queue_fehlerhuellen_erhalten_vorhandene_recoverypayloads() {
        let make_error = || {
            crate::error::with_recovery_paths(
                crate::coded_error(
                    io::ErrorKind::StorageFull,
                    crate::ErrorCode::OutcomeUnclear,
                    "Fehler",
                ),
                &["/isoliert/stage/rest".into()],
            )
        };
        let persistence = crate::error::with_recovery_paths(
            io::Error::other("Journalfehler"),
            &["/isoliert/index/rest".into()],
        );
        let execution = Err::<(), _>(make_error());
        let combined = possible_mutation_progress_error(persistence, &execution);
        assert_eq!(
            crate::error_code(&combined),
            crate::ErrorCode::OutcomeUnclear
        );
        assert_eq!(
            crate::error::recovery_paths(&combined),
            vec!["/isoliert/index/rest", "/isoliert/stage/rest"]
        );
        let terminal = failed_queue_error_commit(
            &make_error(),
            &crate::error::with_recovery_paths(
                io::Error::new(io::ErrorKind::StorageFull, "Journal voll"),
                &["/isoliert/index/rest".into()],
            ),
            "terminale Queue-Fehlercommit",
        );
        assert_eq!(
            crate::error_code(&terminal),
            crate::ErrorCode::OutcomeUnclear
        );
        assert_eq!(
            crate::error::recovery_paths(&terminal),
            vec!["/isoliert/stage/rest", "/isoliert/index/rest"]
        );
        let unchanged = error_with_provider_file_recovery(make_error(), None);
        assert_eq!(
            crate::error::recovery_paths(&unchanged),
            vec!["/isoliert/stage/rest"]
        );
        let progress = queue_progress_persistence_error(make_error());
        assert_eq!(progress.kind(), io::ErrorKind::StorageFull);
        assert_eq!(
            crate::error_code(&progress),
            crate::ErrorCode::OutcomeUnclear
        );
        assert_eq!(
            crate::error::recovery_paths(&progress),
            vec!["/isoliert/stage/rest"]
        );
        let recovery = ProviderFileRecovery {
            quarantine_run: "/isoliert/quarantaene/run".into(),
            parked_entries: 1,
        };
        let provider = error_with_provider_file_recovery(make_error(), Some(&recovery));
        assert_eq!(provider.kind(), io::ErrorKind::StorageFull);
        assert_eq!(
            crate::error_code(&provider),
            crate::ErrorCode::OutcomeUnclear
        );
        assert_eq!(
            crate::error::recovery_paths(&provider),
            vec!["/isoliert/stage/rest", "/isoliert/quarantaene/run"]
        );
    }

    #[test]
    fn fortschritts_persistenzfehler_nach_moeglicher_wirkung_ist_outcome_unclear() {
        let execution = Err::<(), _>(crate::error::coded_error(
            io::ErrorKind::Interrupted,
            crate::ErrorCode::Interrupted,
            "Ausführung wurde abgebrochen",
        ));
        let error = possible_mutation_progress_error(
            crate::error::coded_error(
                io::ErrorKind::StorageFull,
                crate::ErrorCode::StorageFull,
                "Queue-Journal ist voll",
            ),
            &execution,
        );
        assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
        assert!(error.to_string().contains("Queue-Journal ist voll"));
        assert!(error.to_string().contains("Ausführung wurde abgebrochen"));
    }

    /// Regression: Die v19-Nachmigration erkennt einen sicher ungestarteten
    /// Altstand ausschließlich daran, dass sein gespeicherter Fehlertext wörtlich
    /// `LEGACY_REMOTE_IDENTITY_REPLAN_ERROR` ist. Ein echtes Feldjournal trägt
    /// genau diesen Wortlaut aus einer früheren Programmversion; wird die Konstante
    /// umformuliert, bleibt so ein Eintrag stumm auf `PlanDrift` stehen, und die
    /// Oberfläche bietet `retry` statt `discard_replan_required` an. Der Test hält
    /// den Wortlaut als Literal fest — wer ihn ändert, muss die Migration mitziehen
    /// (etwa mit einer zusätzlich geprüften Altfassung).
    #[test]
    fn v19_erkennungstext_der_nachmigration_bleibt_wortgleich() {
        assert_eq!(
            LEGACY_REMOTE_IDENTITY_REPLAN_ERROR,
            "Dieser ältere FTPS-/WebDAV-Löschplan verwendet das frühere \
             Serveridentitäts-Schema. Er war sicher noch nicht gestartet und muss \
             mit einer neuen Vorschau ausdrücklich neu geplant werden."
        );
    }

    #[test]
    fn v18_retry_nach_abbruch_bleibt_wegen_frueherem_claim_outcome_unclear() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let queue = OperationQueue::open(&path).unwrap();
        let queued = queue.enqueue(webdav_delete_operation()).unwrap();
        queue.claim_next().unwrap().unwrap();
        queue.mark_running(&queued.operation_id).unwrap();
        queue
            .cancel(
                &queued.operation_id,
                Progress {
                    files_done: 1,
                    bytes_done: 7,
                    ..Progress::default()
                },
            )
            .unwrap();
        queue.retry(&queued.operation_id).unwrap();
        let retried = &queue.snapshot().entries[0];
        assert_eq!(retried.state, QueueState::Pending);
        assert_eq!(retried.attempts, 1);
        assert_eq!(retried.progress, Progress::default());
        drop(queue);

        let mut snapshot: QueueSnapshot =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        snapshot.version = 18;
        std::fs::write(&path, serde_json::to_vec(&snapshot).unwrap()).unwrap();

        let reopened = OperationQueue::open(&path).unwrap();
        let migrated = &reopened.snapshot().entries[0];
        assert_eq!(migrated.state, QueueState::Interrupted);
        assert_eq!(migrated.attempts, 1);
        assert_eq!(migrated.error_code, Some(crate::ErrorCode::OutcomeUnclear));
        assert_eq!(migrated.progress.phase, "recovery");
        assert_eq!(
            crate::error_code(&reopened.retry(&queued.operation_id).unwrap_err()),
            crate::ErrorCode::OutcomeUnclear
        );
    }

    #[test]
    fn version_neunzehn_hebt_textmarker_auf_typisierten_neuplanungszustand() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let snapshot = QueueSnapshot {
            version: 19,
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
                operation_id: "v19-replan".into(),
                operation: webdav_delete_operation(),
                profile_bindings: Vec::new(),
                created_unix_ms: 0,
                state: QueueState::Failed,
                attempts: 1,
                progress: Progress::default(),
                attention: None,
                error: Some(LEGACY_REMOTE_IDENTITY_REPLAN_ERROR.into()),
                error_code: Some(crate::ErrorCode::PlanDrift),
                temp_recovery_paths: Vec::new(),
                retained_backup_paths: Vec::new(),
                recovery_available: false,
                bidirectional_completion_recovery: None,
            }],
        };
        std::fs::write(&path, serde_json::to_vec(&snapshot).unwrap()).unwrap();

        let queue = OperationQueue::open(path).unwrap();
        let migrated = queue.snapshot();
        assert_eq!(migrated.version, QUEUE_JOURNAL_VERSION);
        assert_eq!(
            migrated.entries[0].error_code,
            Some(crate::ErrorCode::ReplanRequired)
        );
        queue.discard_replan_required("v19-replan").unwrap();
        assert!(queue.snapshot().entries.is_empty());
    }

    #[test]
    fn altes_webdav_journal_bewahrt_moegliche_teilwirkung_und_terminalzustand() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let snapshot = QueueSnapshot {
            version: 15,
            revision: 0,
            paused: false,
            stop_on_error: false,
            entries: vec![
                QueueEntry {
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
                    operation_id: "laufend-webdav".into(),
                    operation: webdav_delete_operation(),
                    profile_bindings: Vec::new(),
                    created_unix_ms: 0,
                    state: QueueState::Running,
                    attempts: 1,
                    progress: Progress {
                        files_done: 1,
                        bytes_done: 7,
                        ..Progress::default()
                    },
                    attention: None,
                    error: None,
                    error_code: None,
                    temp_recovery_paths: Vec::new(),
                    retained_backup_paths: Vec::new(),
                    recovery_available: false,
                    bidirectional_completion_recovery: None,
                },
                QueueEntry {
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
                    operation_id: "fertig-webdav".into(),
                    operation: webdav_delete_operation(),
                    profile_bindings: Vec::new(),
                    created_unix_ms: 0,
                    state: QueueState::Completed,
                    attempts: 1,
                    progress: Progress {
                        phase: "done".into(),
                        files_done: 1,
                        bytes_done: 7,
                        ..Progress::default()
                    },
                    attention: None,
                    error: None,
                    error_code: None,
                    temp_recovery_paths: Vec::new(),
                    retained_backup_paths: Vec::new(),
                    recovery_available: false,
                    bidirectional_completion_recovery: None,
                },
            ],
        };
        let mut value = serde_json::to_value(snapshot).unwrap();
        for entry in value["entries"].as_array_mut().unwrap() {
            entry["operation"]["expected_plan"]["root_identity"]["identity"]
                .as_object_mut()
                .unwrap()
                .remove("root_etag");
        }
        std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();

        let queue = OperationQueue::open(path).unwrap();
        let snapshot = queue.snapshot();
        let interrupted = &snapshot.entries[0];
        assert_eq!(interrupted.state, QueueState::Interrupted);
        assert_eq!(interrupted.progress.files_done, 1);
        assert_eq!(interrupted.progress.bytes_done, 7);
        assert_eq!(
            interrupted.error.as_deref(),
            Some(LEGACY_WEBDAV_UNCLEAR_ERROR)
        );
        let error = queue.retry("laufend-webdav").unwrap_err();
        assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
        let confirmation_error = queue
            .acknowledge_legacy_webdav_delete("laufend-webdav", false)
            .unwrap_err();
        assert_eq!(
            crate::error_code(&confirmation_error),
            crate::ErrorCode::ConfirmationMismatch
        );
        queue
            .acknowledge_legacy_webdav_delete("laufend-webdav", true)
            .unwrap();
        let acknowledged = queue
            .snapshot()
            .entries
            .into_iter()
            .find(|entry| entry.operation_id == "laufend-webdav")
            .unwrap();
        assert_eq!(acknowledged.state, QueueState::Cancelled);
        assert_eq!(acknowledged.progress.phase, "recovery_acknowledged");
        assert!(acknowledged
            .error
            .as_deref()
            .is_some_and(|error| error.contains("Manuelle Prüfung wurde bestätigt")));

        let completed = &snapshot.entries[1];
        assert_eq!(completed.state, QueueState::Completed);
        assert_eq!(completed.progress.phase, "done");
        assert!(completed.error.is_none());
        assert!(is_valid_legacy_unbound_webdav_delete(completed));
    }

    #[test]
    fn aktuelles_webdav_journal_ohne_root_etag_bleibt_beschaedigt() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let snapshot = QueueSnapshot {
            version: 16,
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
                operation_id: "ungueltig-webdav".into(),
                operation: webdav_delete_operation(),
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
        let mut value = serde_json::to_value(snapshot).unwrap();
        value["entries"][0]["operation"]["expected_plan"]["root_identity"]["identity"]
            .as_object_mut()
            .unwrap()
            .remove("root_etag");
        std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();

        let error = match OperationQueue::open(path) {
            Ok(_) => panic!("ungültiges aktuelles WebDAV-Journal wurde geöffnet"),
            Err(error) => error,
        };
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("WebDAV-Root-Identität"));
    }

    #[test]
    fn v14_lokale_ersetzer_migrieren_ohne_erfundene_bestaetigung() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let mut replace = file_operation("ersetzen");
        let QueueOperation::File { overwrite, .. } = &mut replace else {
            unreachable!()
        };
        *overwrite = true;
        let snapshot = QueueSnapshot {
            version: 14,
            revision: 0,
            paused: false,
            stop_on_error: false,
            entries: vec![
                QueueEntry {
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
                    operation_id: "alt-ersetzen".into(),
                    operation: replace,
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
                },
                QueueEntry {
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
                    operation_id: "alt-neu".into(),
                    operation: file_operation("neu"),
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
                },
            ],
        };
        let mut value = serde_json::to_value(snapshot).unwrap();
        for entry in value["entries"].as_array_mut().unwrap() {
            entry["operation"]
                .as_object_mut()
                .unwrap()
                .remove("local_replace_best_effort_expected");
        }
        std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();

        let migrated = OperationQueue::open(&path).unwrap().snapshot();
        assert_eq!(migrated.version, QUEUE_JOURNAL_VERSION);
        assert!(matches!(
            migrated.entries[0].operation,
            QueueOperation::File {
                local_replace_best_effort_expected: None,
                local_copy_new_best_effort_expected: None,
                ..
            }
        ));
        assert!(matches!(
            migrated.entries[1].operation,
            QueueOperation::File {
                local_replace_best_effort_expected: Some(false),
                local_copy_new_best_effort_expected: None,
                ..
            }
        ));
    }

    #[test]
    fn v10_providerkonfliktname_wird_zum_gebundenen_zielpfad_migriert() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle");
        let target = root.join("ziel");
        std::fs::create_dir(&source).unwrap();
        std::fs::create_dir(&target).unwrap();
        let path = root.join("queue.json");
        let snapshot = QueueSnapshot {
            version: 10,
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
                operation_id: "v10-provider".into(),
                operation: QueueOperation::ProviderFile {
                    source_tree_expected: None,
                    kind: FileQueueKind::Copy,
                    source: local_bidirectional_endpoint(&source),
                    target: local_bidirectional_endpoint(&target),
                    items: vec![source.join("datei").to_string_lossy().into_owned()],
                    destination: target.to_string_lossy().into_owned(),
                    overwrite: false,
                    expected_conflicts: vec!["datei".into()],
                    keep_both_targets: Vec::new(),
                    expected_conflict_proofs: Vec::new(),
                    best_effort_commit_expected: None,
                    local_copy_new_best_effort_expected: None,
                    copy_new_best_effort_expected: None,
                    replace_best_effort_expected: None,
                    remove_source_best_effort_expected: None,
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

        let queue = OperationQueue::open(&path).unwrap();
        let QueueOperation::ProviderFile {
            expected_conflicts, ..
        } = &queue.snapshot().entries[0].operation
        else {
            panic!("ProviderFile-Typ ging bei Migration verloren");
        };
        assert_eq!(
            expected_conflicts,
            &[target.join("datei").to_string_lossy().into_owned()]
        );
        drop(queue);
        let persisted: QueueSnapshot =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(persisted.version, QUEUE_JOURNAL_VERSION);
    }

    #[test]
    fn v12_best_effort_erwartung_wird_wirkungsspezifisch_migriert() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle");
        let target = root.join("ziel");
        std::fs::create_dir(&source).unwrap();
        std::fs::create_dir(&target).unwrap();
        let path = root.join("queue.json");
        let snapshot = QueueSnapshot {
            version: 12,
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
                operation_id: "v12-provider".into(),
                operation: QueueOperation::ProviderFile {
                    source_tree_expected: None,
                    kind: FileQueueKind::Copy,
                    source: local_bidirectional_endpoint(&source),
                    target: local_bidirectional_endpoint(&target),
                    items: vec![source.join("datei").to_string_lossy().into_owned()],
                    destination: target.to_string_lossy().into_owned(),
                    overwrite: true,
                    expected_conflicts: Vec::new(),
                    keep_both_targets: Vec::new(),
                    expected_conflict_proofs: Vec::new(),
                    best_effort_commit_expected: Some(true),
                    local_copy_new_best_effort_expected: None,
                    copy_new_best_effort_expected: None,
                    replace_best_effort_expected: None,
                    remove_source_best_effort_expected: None,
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

        let operation = OperationQueue::open(path).unwrap().snapshot().entries[0]
            .operation
            .clone();
        let QueueOperation::ProviderFile {
            best_effort_commit_expected,
            copy_new_best_effort_expected,
            replace_best_effort_expected,
            ..
        } = operation
        else {
            panic!("ProviderFile-Typ ging bei Migration verloren");
        };
        assert_eq!(best_effort_commit_expected, None);
        assert_eq!(copy_new_best_effort_expected, None);
        assert_eq!(replace_best_effort_expected, Some(true));
    }

    #[test]
    fn v13_move_quellklasse_wird_als_unbestaetigt_migriert() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle");
        let target = root.join("ziel");
        std::fs::create_dir(&source).unwrap();
        std::fs::create_dir(&target).unwrap();
        let path = root.join("queue.json");
        let snapshot = QueueSnapshot {
            version: 13,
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
                operation_id: "v13-provider-move".into(),
                operation: QueueOperation::ProviderFile {
                    source_tree_expected: None,
                    kind: FileQueueKind::Move,
                    source: local_bidirectional_endpoint(&source),
                    target: local_bidirectional_endpoint(&target),
                    items: vec![source.join("datei").to_string_lossy().into_owned()],
                    destination: target.to_string_lossy().into_owned(),
                    overwrite: false,
                    expected_conflicts: Vec::new(),
                    keep_both_targets: Vec::new(),
                    expected_conflict_proofs: Vec::new(),
                    best_effort_commit_expected: None,
                    local_copy_new_best_effort_expected: None,
                    copy_new_best_effort_expected: Some(false),
                    replace_best_effort_expected: Some(false),
                    remove_source_best_effort_expected: None,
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
        let mut encoded = serde_json::to_value(snapshot).unwrap();
        encoded["entries"][0]["operation"]
            .as_object_mut()
            .unwrap()
            .remove("remove_source_best_effort_expected");
        std::fs::write(&path, serde_json::to_vec(&encoded).unwrap()).unwrap();

        let queue = OperationQueue::open(&path).unwrap();
        let QueueOperation::ProviderFile {
            remove_source_best_effort_expected,
            ..
        } = &queue.snapshot().entries[0].operation
        else {
            panic!("ProviderFile-Typ ging bei Migration verloren");
        };
        assert_eq!(*remove_source_best_effort_expected, None);
        assert_eq!(queue.snapshot().version, QUEUE_JOURNAL_VERSION);
    }

    #[test]
    fn best_effort_downgrade_bestaetigung_bindet_erwartung_um() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle");
        let target = root.join("ziel");
        std::fs::create_dir(&source).unwrap();
        std::fs::create_dir(&target).unwrap();
        let queue = OperationQueue::open(root.join("queue.json")).unwrap();
        let entry = queue
            .enqueue(QueueOperation::ProviderFile {
                source_tree_expected: None,
                kind: FileQueueKind::Copy,
                source: local_bidirectional_endpoint(&source),
                target: local_bidirectional_endpoint(&target),
                items: vec![source.join("datei").to_string_lossy().into_owned()],
                destination: target.to_string_lossy().into_owned(),
                overwrite: false,
                expected_conflicts: Vec::new(),
                keep_both_targets: Vec::new(),
                expected_conflict_proofs: Vec::new(),
                best_effort_commit_expected: Some(false),
                local_copy_new_best_effort_expected: None,
                copy_new_best_effort_expected: Some(false),
                replace_best_effort_expected: Some(false),
                remove_source_best_effort_expected: Some(false),
            })
            .unwrap();
        // Executor-Sicht nachstellen: Claim, dann die Downgrade-Attention.
        let claimed = queue.claim_next().unwrap().unwrap();
        assert_eq!(claimed.operation_id, entry.operation_id);
        queue
            .require_confirmation(
                &entry.operation_id,
                QueueAttention::BestEffortCommitDowngrade {
                    reason: "Das Ziel bewies nur noch einen Best-Effort-Commit".into(),
                    confirmation: "BEST EFFORT test".into(),
                    copy_new_best_effort: true,
                    replace_best_effort: false,
                    remove_source_best_effort: true,
                },
            )
            .unwrap();
        // Regression: Die Bestätigung muss die gebundene Erwartung auf
        // `Some(true)` umbinden — sonst erfüllt derselbe Eintrag beim nächsten
        // Claim wieder die Downgrade-Bedingung und pausiert endlos.
        queue
            .approve_attention(&entry.operation_id, "BEST EFFORT test")
            .unwrap();
        let reclaimed = queue.claim_next().unwrap().unwrap();
        let QueueOperation::ProviderFile {
            copy_new_best_effort_expected,
            replace_best_effort_expected,
            remove_source_best_effort_expected,
            ..
        } = reclaimed.operation
        else {
            panic!("ProviderFile-Eintrag ging verloren");
        };
        assert_eq!(copy_new_best_effort_expected, Some(true));
        assert_eq!(replace_best_effort_expected, Some(false));
        assert_eq!(remove_source_best_effort_expected, Some(true));
    }

    #[test]
    fn claim_entry_claimt_nur_den_vordersten_eigenen_eintrag() {
        let temp = tempfile::tempdir().unwrap();
        let queue = OperationQueue::open(temp.path().join("queue.json")).unwrap();
        let older = queue.enqueue(file_operation("alt")).unwrap();
        let newer = queue.enqueue(file_operation("neu")).unwrap();
        // Fremder Kopf: Der neuere Eintrag wird nicht geclaimt, und der ältere
        // bleibt unangetastet `Pending` — kein zurückgelassenes `Validating`,
        // das beim nächsten Öffnen zu `Interrupted` würde.
        assert!(queue.claim_entry(&newer.operation_id).unwrap().is_none());
        let snapshot = queue.snapshot();
        assert_eq!(snapshot.entries[0].state, QueueState::Pending);
        assert_eq!(snapshot.entries[1].state, QueueState::Pending);
        // Der vorderste eigene Eintrag wird exakt geclaimt.
        let claimed = queue.claim_entry(&older.operation_id).unwrap().unwrap();
        assert_eq!(claimed.operation_id, older.operation_id);
        assert_eq!(claimed.state, QueueState::Validating);
    }
