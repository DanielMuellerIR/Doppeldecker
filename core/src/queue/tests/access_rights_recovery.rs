    fn created_directory_dacl_effect_fixture(
    ) -> crate::created_directory_dacl::CreatedDirectoryDaclPlan {
        let file = crate::file_dacl::tests::plan();
        let mut after = file.after;
        let crate::windows_security::WindowsDaclState::Acl { aces, .. } = &mut after.state else {
            panic!()
        };
        let crate::windows_security::WindowsAce::Allow { mask, .. } = &mut aces[0] else {
            panic!()
        };
        *mask = 0x0016_00a1;
        let mut before = file.before;
        before.control = 4;
        crate::created_directory_dacl::CreatedDirectoryDaclPlan {
            origin: crate::created_directory_dacl::CreatedDirectoryOrigin::ExclusiveMinimalCreate,
            file_id: 42,
            object_namespace: crate::created_directory_dacl_registry::object_namespace(
                &crate::file_dacl::tests::identity("/pane"),
            )
            .unwrap(),
            before,
            after,
            context: file.context,
        }
    }
    fn created_directory_dacl_queue_fixture() -> (
        tempfile::TempDir,
        OperationQueue,
        QueueEntry,
        crate::created_directory_dacl_registry::Intent,
    ) {
        let (temp, queue, entry, directory) = directory_dacl_queue_fixture();
        directory.finish_prepared().unwrap();
        drop(directory);
        let effect = created_directory_dacl_effect_fixture();
        queue
            .update(&entry.operation_id, |entry| {
                let QueueOperation::ContentSync { expected_plan, .. } = &mut entry.operation else {
                    panic!()
                };
                let crate::Action::SetDirectoryMetadata { metadata, .. } =
                    &expected_plan.actions[0]
                else {
                    panic!()
                };
                let mut metadata = metadata.clone();
                metadata.target = None;
                metadata.acl = true;
                metadata.source = crate::MetadataManifest::new(
                    None,
                    0,
                    Some(crate::metadata::Acl::WindowsDacl(effect.after.clone())),
                    vec![],
                    None,
                    None,
                    None,
                )?
                .with_named_streams(Some(vec![]))?;
                metadata.windows_dacl = Some(
                    crate::windows_dacl::WindowsDaclTransfer::CreatedDirectoryExact(Box::new(
                        crate::created_directory_dacl::CreatedDirectoryDaclSelection {
                            after: effect.after.clone(),
                            probe_context: effect.context.clone(),
                        },
                    )),
                );
                expected_plan.actions = vec![crate::Action::CreateDir {
                    path: "a".into(),
                    source_mode: None,
                    source_mtime: None,
                    metadata: Some(metadata),
                }];
                expected_plan.metadata_report.profile = crate::MetadataProfile::NativeBestEffort;
                Ok(())
            })
            .unwrap();
        let intent = crate::created_directory_dacl_registry::Intent::create(
            &crate::local_staging::StagingOwner {
                queue: queue.path.clone(),
                operation: entry.operation_id.clone(),
            },
            Path::new("/pane/a"),
            &effect,
            &crate::file_dacl::tests::identity("/pane"),
            [2; 32],
            &crate::created_directory_dacl::CreatedDirectoryRootScope {
                object_namespace: effect.object_namespace,
                root_file_id: 1,
                ancestor_file_ids: vec![100],
            },
        )
        .unwrap();
        (temp, queue, entry, intent)
    }

    fn file_dacl_queue_fixture() -> (
        tempfile::TempDir,
        OperationQueue,
        QueueEntry,
        crate::file_dacl_registry::Intent,
    ) {
        let (temp, queue, entry, directory) = directory_dacl_queue_fixture();
        directory.finish_prepared().unwrap();
        drop(directory);
        let effect = crate::file_dacl::tests::plan();
        queue
            .update(&entry.operation_id, |entry| {
                let QueueOperation::ContentSync { expected_plan, .. } = &mut entry.operation else {
                    panic!()
                };
                expected_plan.actions = vec![crate::Action::SetFileDacl {
                    path: "a".into(),
                    source_hash: blake3::hash(b"data").to_hex().to_string(),
                    source_metadata: crate::MetadataManifest::new(
                        None,
                        0,
                        None,
                        vec![],
                        None,
                        None,
                        None,
                    )
                    .unwrap(),
                    plan: effect.clone(),
                }];
                Ok(())
            })
            .unwrap();
        let intent = crate::file_dacl_registry::Intent::create(
            &crate::local_staging::StagingOwner {
                queue: queue.path.clone(),
                operation: entry.operation_id.clone(),
            },
            Path::new("/pane/a"),
            &effect,
            &crate::file_dacl::tests::identity("/pane"),
            [2; 32],
        )
        .unwrap();
        (temp, queue, entry, intent)
    }
    #[test]
    fn file_dacl_new_fields_require_queue_journal_version_35() {
        for kind in ["action", "selections", "report", "progress", "recovery"] {
            let (_area, queue, entry, directory) = directory_dacl_queue_fixture();
            directory.finish_prepared().unwrap();
            drop(directory);
            let mut snapshot = queue.snapshot();
            snapshot.version = 34;
            let current = &mut snapshot.entries[0];
            let effect = crate::file_dacl::tests::plan();
            let outcome = effect.outcome("/pane/a").unwrap();
            match kind {
                "report" => current.file_dacl_report.completed.push(outcome),
                "progress" => current.progress.file_dacl_report.uncertain.push(outcome),
                "recovery" => current.file_dacl_recovery = true,
                "action" | "selections" => {
                    let QueueOperation::ContentSync { expected_plan, .. } = &mut current.operation
                    else {
                        panic!()
                    };
                    if kind == "action" {
                        expected_plan.actions = vec![crate::Action::SetFileDacl {
                            path: "a".into(),
                            source_hash: blake3::hash(b"data").to_hex().to_string(),
                            source_metadata: crate::MetadataManifest::new(
                                None,
                                0,
                                None,
                                vec![],
                                None,
                                None,
                                None,
                            )
                            .unwrap(),
                            plan: effect,
                        }];
                    } else {
                        expected_plan.file_dacl_selections.push(
                            crate::file_dacl::FileDaclSelection {
                                path: "a".into(),
                                file_id: 42,
                                object_namespace: effect.object_namespace,
                                target_proof: effect.target_proof,
                                source_metadata: None,
                            },
                        );
                    }
                }
                _ => unreachable!(),
            }
            let path = queue.path.clone();
            drop(queue);
            std::fs::write(&path, serde_json::to_vec(&snapshot).unwrap()).unwrap();
            let error = OperationQueue::open(path).err().expect(kind);
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert!(error.to_string().contains("Datei-DACL"), "{kind}: {error}");
            let _ = entry;
        }
    }

    #[test]
    fn created_directory_dacl_payload_requires_v36_in_every_plan_container() {
        assert_created_directory_payload_version(35, false);
    }
    #[test]
    fn before_children_payload_requires_v37_in_every_plan_container() {
        assert_created_directory_payload_version(36, true);
    }
    fn convert_before_children_plan(plan: &mut SyncPlan) {
        let crate::Action::CreateDir {
            metadata: Some(metadata),
            ..
        } = &mut plan.actions[0]
        else {
            panic!()
        };
        let Some(crate::windows_dacl::WindowsDaclTransfer::CreatedDirectoryExact(selection)) =
            metadata.windows_dacl.take()
        else {
            panic!()
        };
        let mut after = selection.after;
        let crate::windows_security::WindowsDaclState::Acl { aces, .. } = &mut after.state else {
            panic!()
        };
        let crate::windows_security::WindowsAce::Allow { mask, .. } = &mut aces[0] else {
            panic!()
        };
        *mask = 0x0016_01e7;
        metadata.source = crate::MetadataManifest::new(
            None,
            0,
            Some(crate::metadata::Acl::WindowsDacl(after.clone())),
            vec![],
            None,
            None,
            None,
        )
        .unwrap()
        .with_named_streams(Some(vec![]))
        .unwrap();
        metadata.windows_dacl = Some(
            crate::windows_dacl::WindowsDaclTransfer::CreatedDirectoryBeforeChildrenExact(
                Box::new(
                    crate::created_directory_dacl::CreatedDirectoryBeforeChildrenSelection {
                        after,
                        probe_context: selection.probe_context,
                        source_children:
                            crate::created_directory_dacl::CreatedDirectoryChildrenProof {
                                entries: 1,
                                digest: [9; 32],
                            },
                    },
                ),
            ),
        );
    }
    fn assert_created_directory_payload_version(version: u32, before_children: bool) {
        for kind in [
            "Sync",
            "LocalSync",
            "SftpSync",
            "FtpsSync",
            "WebDavSync",
            "SmbSync",
            "ProviderSync",
            "ContentSync",
            "PlanChanged",
        ] {
            let (_area, queue, _entry, intent) = created_directory_dacl_queue_fixture();
            intent.finish(false).unwrap();
            drop(intent);
            let mut snapshot = queue.snapshot();
            snapshot.version = version;
            let entry = &mut snapshot.entries[0];
            let QueueOperation::ContentSync {
                source,
                target,
                options,
                expected_plan,
                ..
            } = entry.operation.clone()
            else {
                panic!()
            };
            let mut expected_plan = expected_plan;
            if before_children {
                convert_before_children_plan(&mut expected_plan);
            }
            let plan = expected_plan.clone();
            entry.operation = match kind {
                "Sync" => QueueOperation::Sync {
                    source: "/tmp/source".into(),
                    target: "/tmp/target".into(),
                    sandbox: None,
                    options,
                    expected_plan,
                },
                "LocalSync" => QueueOperation::LocalSync {
                    source: "/tmp/source".into(),
                    target: "/tmp/target".into(),
                    sandbox: None,
                    options,
                    expected_plan,
                    execution_hint: None,
                },
                "SftpSync" => {
                    let mut operation = sftp_operation();
                    let QueueOperation::SftpSync {
                        expected_plan: stored,
                        ..
                    } = &mut operation
                    else {
                        panic!()
                    };
                    *stored = expected_plan;
                    operation
                }
                "SmbSync" => {
                    let mut operation = smb_operation();
                    let QueueOperation::SmbSync {
                        expected_plan: stored,
                        ..
                    } = &mut operation
                    else {
                        panic!()
                    };
                    *stored = expected_plan;
                    operation
                }
                "FtpsSync" => QueueOperation::FtpsSync {
                    direction: SftpQueueDirection::Upload,
                    connection: Box::new(crate::FtpsConnectionConfig {
                        host: "ftp.example.test".into(),
                        alternate_hosts: vec![],
                        port: 21,
                        username: "test".into(),
                        requested_root: "/".into(),
                        transport_security: crate::FtpTransportSecurity::Plaintext,
                        certificate: None,
                        certificate_policy: None,
                        password_reference: KeychainSecretReference::new(
                            "Doppeldecker-Test",
                            "v7-codec",
                        )
                        .unwrap(),
                    }),
                    local_root: "/tmp/source".into(),
                    remote_root: "/target".into(),
                    options,
                    expected_plan,
                },
                "WebDavSync" => QueueOperation::WebDavSync {
                    direction: SftpQueueDirection::Upload,
                    connection: Box::new(crate::WebDavConnectionConfig {
                        origin: "https://dav.example.test".into(),
                        username: "test".into(),
                        requested_root: "/".into(),
                        certificate: crate::FtpsCertificatePin { sha256: [1; 32] },
                        certificate_policy: crate::FtpsCertificatePolicy::WebPkiAndPin,
                        password_reference: KeychainSecretReference::new(
                            "Doppeldecker-Test",
                            "v7-codec",
                        )
                        .unwrap(),
                    }),
                    local_root: "/tmp/source".into(),
                    remote_root: "/target".into(),
                    options,
                    expected_plan,
                },
                "ProviderSync" => QueueOperation::ProviderSync {
                    source,
                    target,
                    options,
                    expected_plan,
                },
                "ContentSync" => QueueOperation::ContentSync {
                    source,
                    target,
                    options,
                    expected_plan,
                    binding_digest: [1; 32],
                    skip_local_backup: false,
                },
                "PlanChanged" => {
                    entry.state = QueueState::AwaitingConfirmation;
                    entry.attention = Some(QueueAttention::PlanChanged {
                        reason: "geänderte Vorschau".into(),
                        confirmation: "prüfen".into(),
                        current_plan: plan,
                    });
                    file_operation("ordinary")
                }
                _ => unreachable!(),
            };
            let encoded = serde_json::to_vec(&snapshot).unwrap();
            let decoded: QueueSnapshot = serde_json::from_slice(&encoded).unwrap();
            assert!(queue_entry_created_payload(&decoded.entries[0]), "{kind}");
            assert_eq!(
                queue_entry_before_children_payload(&decoded.entries[0]),
                before_children,
                "{kind}"
            );
            let path = queue.path.clone();
            drop(queue);
            std::fs::write(&path, encoded).unwrap();
            let error = OperationQueue::open(path).err().expect(kind);
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert!(
                error.to_string().contains(if before_children {
                    "V8-Rechteklasse"
                } else {
                    "Neuordner-Rechteklasse"
                }),
                "{kind}: {error}"
            );
        }
    }
    #[test]
    fn before_children_report_channels_require_v37_and_matching_original_class() {
        use crate::created_directory_dacl::*;
        for version in [36, 37] {
            for channel in [
                "created",
                "completed",
                "uncertain",
                "progress_created",
                "progress_completed",
                "progress_uncertain",
            ] {
                let (_area, queue, _entry, intent) = created_directory_dacl_queue_fixture();
                intent.finish(false).unwrap();
                drop(intent);
                let mut snapshot = queue.snapshot();
                snapshot.version = version;
                let entry = &mut snapshot.entries[0];
                let mut effect = created_directory_dacl_effect_fixture();
                effect.origin = CreatedDirectoryOrigin::ExclusiveMinimalCreateBeforeChildren;
                let crate::windows_security::WindowsDaclState::Acl { aces, .. } =
                    &mut effect.after.state
                else {
                    panic!()
                };
                let crate::windows_security::WindowsAce::Allow { mask, .. } = &mut aces[0] else {
                    panic!()
                };
                *mask = 0x0016_01e7;
                let outcome = effect.outcome("/pane/a").unwrap();
                let report = if channel.starts_with("progress_") {
                    &mut entry.progress.created_directory_dacl_report
                } else {
                    &mut entry.created_directory_dacl_report
                };
                match channel.trim_start_matches("progress_") {
                    "created" => report.observe_created(CreatedDirectoryObservation {
                        effect_key: CreatedDirectoryEffectKey {
                            origin: outcome.origin,
                            directory: outcome.directory,
                            file_id: outcome.file_id,
                            object_namespace: outcome.object_namespace,
                        },
                        ordinary_metadata_applied: false,
                    }),
                    "completed" => report.completed.push(outcome),
                    "uncertain" => report.uncertain.push(outcome),
                    _ => unreachable!(),
                }
                // Ein V7-Plan darf auch in J37 keinen V8-Effekt einschleusen.
                assert!(queue_entry_before_children_payload(entry));
                let path = queue.path.clone();
                drop(queue);
                std::fs::write(&path, serde_json::to_vec(&snapshot).unwrap()).unwrap();
                let reopened = OperationQueue::open(path);
                if version == 37 && channel.ends_with("created") {
                    assert!(
                        reopened.is_ok(),
                        "Reine V8-Anlagehistorie bleibt am ContentSync erhalten"
                    );
                } else {
                    let error = reopened.err().expect(channel);
                    assert_eq!(
                        error.kind(),
                        io::ErrorKind::InvalidData,
                        "{version}/{channel}: {error}"
                    );
                }
            }
        }
    }

    #[test]
    fn created_directory_ui_wire_fixtures_use_shared_serde_types() {
        use crate::created_directory_dacl::*;
        let (_area, queue, _entry, intent) = created_directory_dacl_queue_fixture();
        intent.finish(false).unwrap();
        drop(intent);
        let mut legacy = queue.snapshot().entries.remove(0);
        let QueueOperation::ContentSync {
            options,
            expected_plan,
            ..
        } = &legacy.operation
        else {
            panic!()
        };
        let crate::Action::CreateDir {
            metadata: Some(metadata),
            ..
        } = &expected_plan.actions[0]
        else {
            panic!()
        };
        let Some(crate::windows_dacl::WindowsDaclTransfer::CreatedDirectoryExact(selection)) =
            &metadata.windows_dacl
        else {
            panic!()
        };
        let selection = selection.as_ref().clone();
        let mut preview = crate::ContentSyncPreview {
            execution_class: crate::sync::SyncExecutionClass::BestEffort,
            source_root: "/source".into(),
            target_root: "/pane".into(),
            source_provider: crate::ProviderKind::Smb,
            target_provider: crate::ProviderKind::Smb,
            source_identity: crate::file_dacl::tests::identity("/source"),
            target_identity: crate::file_dacl::tests::identity("/pane"),
            options: options.clone(),
            plan: expected_plan.as_ref().clone(),
            digest: [7; 32],
            expires_unix_ms: 1_900_000_000_000,
            limitations: vec![],
            skip_local_backup: false,
            quarantined_replacements: 0,
            quarantined_removals: 0,
            quarantine_run: None,
            restore_probe_ok: false,
            local_execution: None,
            irreversible_replacements: 0,
            irreversible_removals: 0,
            irreversible_removal_bytes: 0,
            blocked_removals: 0,
            removal_confirmation: None,
            directory_stream_effects: vec![],
            directory_dacl_effects: vec![],
            file_dacl_effects: vec![],
            created_directory_dacl_effects: vec![CreatedDirectoryDaclPreviewEffect {
                directory: "/pane/a".into(),
                selection,
            }],
            created_directory_before_children_effects: vec![],
        };
        let legacy_preview = serde_json::to_value(&preview).unwrap();
        assert!(legacy_preview
            .get("created_directory_before_children_effects")
            .is_none());
        let old_effect = created_directory_dacl_effect_fixture();
        let make_report = |effect: &CreatedDirectoryDaclPlan, ordinary, uncertain| {
            let mut report = CreatedDirectoryDaclReport::default();
            report.observe_created(CreatedDirectoryObservation {
                effect_key: CreatedDirectoryEffectKey {
                    origin: effect.origin,
                    directory: "/pane/a".into(),
                    file_id: effect.file_id,
                    object_namespace: effect.object_namespace,
                },
                ordinary_metadata_applied: ordinary,
            });
            if uncertain {
                report.uncertain.push(effect.outcome("/pane/a").unwrap());
            } else {
                report.completed.push(effect.outcome("/pane/a").unwrap());
            }
            report
        };
        legacy.state = QueueState::Completed;
        legacy.created_directory_dacl_report = make_report(&old_effect, true, false);
        legacy.progress.created_directory_dacl_report =
            legacy.created_directory_dacl_report.clone();
        let mut current = legacy.clone();
        let QueueOperation::ContentSync { expected_plan, .. } = &mut current.operation else {
            panic!()
        };
        convert_before_children_plan(expected_plan);
        let crate::Action::CreateDir { source_mtime, .. } = &mut expected_plan.actions[0] else {
            panic!()
        };
        *source_mtime = Some(1_600_000_000);
        preview.plan = expected_plan.as_ref().clone();
        let crate::Action::CreateDir {
            metadata: Some(metadata),
            ..
        } = &preview.plan.actions[0]
        else {
            panic!()
        };
        let Some(crate::windows_dacl::WindowsDaclTransfer::CreatedDirectoryBeforeChildrenExact(
            selection,
        )) = &metadata.windows_dacl
        else {
            panic!()
        };
        preview.created_directory_dacl_effects.clear();
        preview.created_directory_before_children_effects.push(
            CreatedDirectoryBeforeChildrenPreviewEffect {
                directory: "/pane/a".into(),
                selection: selection.as_ref().clone(),
            },
        );
        let modern_preview = serde_json::to_value(&preview).unwrap();
        assert!(modern_preview
            .get("created_directory_dacl_effects")
            .is_none());
        assert!(
            modern_preview["plan"]["actions"][0]["metadata"]["windows_dacl"]
                .get("CreatedDirectoryBeforeChildrenExact")
                .is_some()
        );
        let mut effect = old_effect;
        effect.origin = CreatedDirectoryOrigin::ExclusiveMinimalCreateBeforeChildren;
        effect.after = selection.after.clone();
        current.created_directory_dacl_report = make_report(&effect, true, false);
        current.progress.created_directory_dacl_report =
            current.created_directory_dacl_report.clone();
        let mut partial = current.clone();
        partial.state = QueueState::Failed;
        partial.error_code = Some(crate::ErrorCode::PlanDrift);
        partial.created_directory_dacl_report = make_report(&effect, false, false);
        partial.progress.created_directory_dacl_report =
            partial.created_directory_dacl_report.clone();
        let mut uncertain = partial.clone();
        uncertain.state = QueueState::Interrupted;
        uncertain.error_code = Some(crate::ErrorCode::OutcomeUnclear);
        uncertain.created_directory_dacl_recovery = true;
        uncertain.created_directory_dacl_report = make_report(&effect, false, true);
        uncertain.progress.created_directory_dacl_report =
            uncertain.created_directory_dacl_report.clone();
        let mut prepared = uncertain.clone();
        prepared.created_directory_dacl_report.completed.clear();
        prepared.created_directory_dacl_report.uncertain.clear();
        prepared.progress.created_directory_dacl_report =
            prepared.created_directory_dacl_report.clone();
        let mut prepared_without_history = prepared.clone();
        prepared_without_history.created_directory_dacl_report = Default::default();
        prepared_without_history
            .progress
            .created_directory_dacl_report = Default::default();
        let mut time_omission = partial.clone();
        time_omission.state = QueueState::Completed;
        time_omission.error_code = None;
        let mut stats = crate::SyncStats {
            files_copied: 2,
            bytes_copied: 59,
            created_directory_dacl_report: Box::new(
                time_omission.created_directory_dacl_report.clone(),
            ),
            ..Default::default()
        };
        stats.metadata_report.profile = crate::MetadataProfile::NativeBestEffort;
        crate::content_sync::record_mtime_omission(
            &mut stats.metadata_report,
            "a",
            crate::content_sync::mtime_omission_reason(
                &crate::content_sync::mtime_privilege_omission("Konkrete OPEN-Absage vor SET"),
            )
            .unwrap()
            .clone(),
        );
        let fixtures = serde_json::json!({
            "purpose": "Serde-Formen für kontrollierte UI-Brücken; keine Backend-Ausführungsbefugnis",
            "v7_preview": legacy_preview, "v8_preview": modern_preview,
            "v7_queue_completed": legacy, "v8_queue_completed": current,
            "v8_queue_child_error": partial, "v8_queue_uncertain": uncertain,
            "v8_queue_prepared_recovery": prepared, "v8_queue_prepared_without_history": prepared_without_history,
            "v8_queue_time_omission": time_omission, "v8_time_omission_stats": stats,
        });
        assert_eq!(
            fixtures["v7_queue_completed"]["created_directory_dacl_report"]["completed"][0]
                ["origin"],
            "ExclusiveMinimalCreate"
        );
        assert_eq!(
            fixtures["v8_queue_completed"]["created_directory_dacl_report"]["completed"][0]
                ["origin"],
            "ExclusiveMinimalCreateBeforeChildren"
        );
        assert_eq!(
            fixtures["v8_queue_child_error"]["created_directory_dacl_report"]["created"][0]
                ["ordinary_metadata_applied"],
            false
        );
        println!(
            "CREATED_DIRECTORY_UI_WIRE_FIXTURES_JSON={}",
            serde_json::to_string(&fixtures).unwrap()
        );
    }

    #[test]
    fn before_children_changed_preview_can_wait_without_v8_in_old_plan() {
        let (_area, queue, _entry, intent) = created_directory_dacl_queue_fixture();
        intent.finish(false).unwrap();
        drop(intent);
        let mut snapshot = queue.snapshot();
        let entry = &mut snapshot.entries[0];
        let QueueOperation::ContentSync { expected_plan, .. } = &entry.operation else {
            panic!()
        };
        let mut current_plan = expected_plan.clone();
        convert_before_children_plan(&mut current_plan);
        entry.state = QueueState::AwaitingConfirmation;
        entry.attention = Some(QueueAttention::PlanChanged {
            reason: "neue Anlage im frischen Vergleich".into(),
            confirmation: "prüfen".into(),
            current_plan,
        });
        let path = queue.path.clone();
        drop(queue);
        std::fs::write(&path, serde_json::to_vec(&snapshot).unwrap()).unwrap();
        let reopened = OperationQueue::open(path).unwrap();
        assert!(matches!(
            reopened.snapshot().entries[0].attention,
            Some(QueueAttention::PlanChanged { .. })
        ));
    }

    #[test]
    fn before_children_payload_on_file_cannot_hide_beside_valid_created_directory() {
        let (_area, queue, _entry, intent) = created_directory_dacl_queue_fixture();
        intent.finish(false).unwrap();
        drop(intent);
        let mut snapshot = queue.snapshot();
        let QueueOperation::ContentSync { expected_plan, .. } = &mut snapshot.entries[0].operation
        else {
            panic!()
        };
        convert_before_children_plan(expected_plan);
        let crate::Action::CreateDir { metadata, .. } = &expected_plan.actions[0] else {
            panic!()
        };
        expected_plan.actions.push(crate::Action::CopyFile {
            path: "foreign-file".into(),
            size: 0,
            source_mtime: None,
            source_mode: None,
            source_hash: None,
            metadata: metadata.clone(),
        });
        let path = queue.path.clone();
        drop(queue);
        std::fs::write(&path, serde_json::to_vec(&snapshot).unwrap()).unwrap();
        assert_eq!(
            OperationQueue::open(path)
                .err()
                .expect("V8 ist auf jeder einzelnen Wirkung CreateDir-gebunden")
                .kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn before_children_prepared_recovery_requires_j37_and_original_plan() {
        use crate::created_directory_dacl::*;
        for (version, matching, closed_before, profile, accepted) in [
            (
                36,
                false,
                false,
                crate::MetadataProfile::NativeBestEffort,
                false,
            ),
            (
                36,
                false,
                true,
                crate::MetadataProfile::NativeBestEffort,
                false,
            ),
            (
                37,
                false,
                false,
                crate::MetadataProfile::NativeBestEffort,
                false,
            ),
            (
                37,
                true,
                false,
                crate::MetadataProfile::NativeBestEffort,
                true,
            ),
            (37, true, false, crate::MetadataProfile::NativeStrict, false),
            (37, true, false, crate::MetadataProfile::Portable, false),
            (
                37,
                false,
                true,
                crate::MetadataProfile::NativeBestEffort,
                true,
            ),
        ] {
            let (_area, queue, entry, old) = created_directory_dacl_queue_fixture();
            old.finish(false).unwrap();
            drop(old);
            let mut plan = created_directory_dacl_effect_fixture();
            plan.origin = CreatedDirectoryOrigin::ExclusiveMinimalCreateBeforeChildren;
            let crate::windows_security::WindowsDaclState::Acl { aces, .. } = &mut plan.after.state
            else {
                panic!()
            };
            let crate::windows_security::WindowsAce::Allow { mask, .. } = &mut aces[0] else {
                panic!()
            };
            *mask = 0x0016_01e7;
            let intent = crate::created_directory_dacl_registry::Intent::create(
                &crate::local_staging::StagingOwner {
                    queue: queue.path.clone(),
                    operation: entry.operation_id.clone(),
                },
                Path::new("/pane/a"),
                &plan,
                &crate::file_dacl::tests::identity("/pane"),
                [2; 32],
                &CreatedDirectoryRootScope {
                    object_namespace: plan.object_namespace,
                    root_file_id: 1,
                    ancestor_file_ids: vec![100],
                },
            )
            .unwrap();
            assert!(intent.report().is_empty());
            let mut snapshot = queue.snapshot();
            snapshot.version = version;
            if matching {
                let QueueOperation::ContentSync { expected_plan, .. } =
                    &mut snapshot.entries[0].operation
                else {
                    panic!()
                };
                convert_before_children_plan(expected_plan);
                expected_plan.metadata_report.profile = profile;
            }
            if closed_before {
                intent.finish(false).unwrap();
            }
            let path = queue.path.clone();
            drop(intent);
            drop(queue);
            std::fs::write(&path, serde_json::to_vec(&snapshot).unwrap()).unwrap();
            let result = OperationQueue::open(path);
            if accepted {
                let reopened = result.unwrap();
                let entry = &reopened.snapshot().entries[0];
                assert_eq!(entry.created_directory_dacl_recovery, !closed_before);
                assert!(entry.created_directory_dacl_report.is_empty());
            } else {
                assert_eq!(
                    result
                        .err()
                        .expect("V8-Prepared darf nicht ungebunden migrieren")
                        .kind(),
                    io::ErrorKind::InvalidData
                );
            }
        }
    }

    #[test]
    fn created_directory_creation_history_survives_cancel_retry_new_plan_confirm_reload() {
        assert_created_directory_history_reload(false);
    }
    #[test]
    fn before_children_creation_history_survives_cancel_retry_new_plan_confirm_reload() {
        assert_created_directory_history_reload(true);
    }
    fn assert_created_directory_history_reload(before_children: bool) {
        let (_area, queue, entry, intent) = created_directory_dacl_queue_fixture();
        intent.finish(false).unwrap();
        drop(intent);
        let mut report = crate::created_directory_dacl::CreatedDirectoryDaclReport::default();
        report.observe_created(crate::created_directory_dacl::CreatedDirectoryObservation {
            effect_key: crate::created_directory_dacl::CreatedDirectoryEffectKey {
                origin: if before_children { crate::created_directory_dacl::CreatedDirectoryOrigin::ExclusiveMinimalCreateBeforeChildren } else { crate::created_directory_dacl::CreatedDirectoryOrigin::ExclusiveMinimalCreate },
                directory: "/pane/a".into(),
                file_id: 42,
                object_namespace: created_directory_dacl_effect_fixture().object_namespace,
            },
            ordinary_metadata_applied: !before_children,
        });
        queue
            .cancel(
                &entry.operation_id,
                Progress {
                    created_directory_dacl_report: report.clone(),
                    ..Default::default()
                },
            )
            .unwrap();
        queue.retry(&entry.operation_id).unwrap();
        let claimed = queue.claim_next().unwrap().unwrap();
        assert_eq!(claimed.operation_id, entry.operation_id);
        let mut new_plan = SyncPlan::default();
        new_plan.metadata_report.profile = crate::MetadataProfile::NativeBestEffort;
        let attention = QueueAttention::PlanChanged {
            reason: "A existiert nach dem Abbruch".into(),
            confirmation: "prüfen".into(),
            current_plan: Box::new(new_plan),
        };
        queue
            .require_confirmation(&entry.operation_id, attention.clone())
            .unwrap();
        queue
            .approve_attention_effects(&entry.operation_id, &attention, true)
            .unwrap();
        let path = queue.path.clone();
        drop(queue);
        let queue = OperationQueue::open(path).unwrap();
        let entry = &queue.snapshot().entries[0];
        assert_eq!(entry.created_directory_dacl_report, report);
        assert!(!entry.created_directory_dacl_recovery);
        assert!(!operation_sync_plan(&entry.operation)
            .unwrap()
            .actions
            .iter()
            .any(created_directory_action));
    }

    #[test]
    fn created_directory_dacl_new_fields_require_queue_journal_version_36() {
        for kind in ["action", "report", "progress", "recovery"] {
            let (_area, queue, _entry, intent) = created_directory_dacl_queue_fixture();
            intent.finish(false).unwrap();
            drop(intent);
            let mut snapshot = queue.snapshot();
            snapshot.version = 35;
            let entry = &mut snapshot.entries[0];
            let outcome = created_directory_dacl_effect_fixture()
                .outcome("/pane/a")
                .unwrap();
            if kind != "action" {
                entry.operation = file_operation("forged-v7");
            }
            match kind {
                "action" => {}
                "report" => entry.created_directory_dacl_report.uncertain.push(outcome),
                "progress" => entry
                    .progress
                    .created_directory_dacl_report
                    .uncertain
                    .push(outcome),
                "recovery" => entry.created_directory_dacl_recovery = true,
                _ => unreachable!(),
            }
            let path = queue.path.clone();
            drop(queue);
            std::fs::write(&path, serde_json::to_vec(&snapshot).unwrap()).unwrap();
            let error = OperationQueue::open(path).err().expect(kind);
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert!(error.to_string().contains("Neuordner"), "{kind}: {error}");
        }
    }

    #[test]
    fn file_dacl_cancel_after_applied_keeps_recovery_and_repairs_terminal_reload() {
        use crate::file_dacl_registry::Phase;
        for terminal in [QueueState::Cancelled, QueueState::Completed] {
            let (_area, queue, entry, intent) = file_dacl_queue_fixture();
            intent.phase(Phase::Applying).unwrap();
            intent.phase(Phase::Applied).unwrap();
            let report = intent.report();
            let progress = Progress {
                file_dacl_report: report.clone(),
                phase: "metadata".into(),
                ..Default::default()
            };
            queue
                .update_progress(&entry.operation_id, &progress)
                .unwrap();
            let paths = vec![
                "/pane/a".into(),
                intent.path().to_string_lossy().into_owned(),
            ];
            queue
                .finish_with_directory_stream_report(
                    &entry.operation_id,
                    terminal,
                    progress,
                    None,
                    &paths,
                    &Default::default(),
                    &Default::default(),
                )
                .unwrap();
            let current = queue.snapshot().entries.remove(0);
            assert_eq!(current.state, QueueState::Interrupted);
            assert!(current.file_dacl_recovery);
            assert!(queue.ftps_owner(Some(&entry.operation_id)).is_ok());
            assert_eq!(current.file_dacl_report, report);
            assert!(queue.retry(&entry.operation_id).is_err());
            assert!(queue
                .acknowledge_unclear_outcome(&entry.operation_id, true)
                .is_err());
            queue
                .update(&entry.operation_id, |entry| {
                    entry.state = terminal;
                    entry.file_dacl_recovery = false;
                    entry.error_code = None;
                    Ok(())
                })
                .unwrap();
            let path = queue.path.clone();
            drop(intent);
            drop(queue);
            let queue = OperationQueue::open(path).unwrap();
            let current = queue.snapshot().entries.remove(0);
            assert_eq!(current.state, QueueState::Interrupted);
            assert!(current.file_dacl_recovery);
            assert!(queue.ftps_owner(Some(&entry.operation_id)).is_ok());
            assert_eq!(current.file_dacl_report, report);
        }
    }
    #[test]
    fn file_dacl_failed_queue_checkpoint_cannot_retire_direct_closed_proof() {
        use crate::file_dacl_registry::Phase;
        let (_area, queue, entry, intent) = file_dacl_queue_fixture();
        intent.phase(Phase::Applying).unwrap();
        intent.phase(Phase::Applied).unwrap();
        let report = intent.report();
        queue
            .fail_nonterminal_progress_update_after
            .store(0, Ordering::SeqCst);
        assert!(queue
            .update_progress(
                &entry.operation_id,
                &Progress {
                    file_dacl_report: report.clone(),
                    ..Default::default()
                }
            )
            .is_err());
        intent.finish(true).unwrap();
        drop(intent);
        let recovered =
            crate::file_dacl_registry::recover_queue(&queue.path, &queue._process_lock.root)
                .unwrap();
        assert_eq!(recovered[0].file_dacl_report, report);
        let path = queue.path.clone();
        drop(queue);
        let queue = OperationQueue::open(path).unwrap();
        assert_eq!(queue.snapshot().entries[0].file_dacl_report, report);
        // Erst das beim Reopen dauerhaft reparierte Queuejournal gibt den Beleg frei.
        assert!(
            crate::file_dacl_registry::recover_queue(&queue.path, &queue._process_lock.root)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn created_directory_dacl_cancel_after_applied_keeps_recovery_and_repairs_terminal_reload() {
        use crate::created_directory_dacl_registry::Phase;
        for terminal in [QueueState::Cancelled, QueueState::Completed] {
            let (_area, queue, entry, intent) = created_directory_dacl_queue_fixture();
            intent.phase(Phase::Applying).unwrap();
            intent.phase(Phase::Applied).unwrap();
            let report = intent.report();
            let progress = Progress {
                created_directory_dacl_report: report.clone(),
                phase: "metadata".into(),
                ..Default::default()
            };
            queue
                .update_progress(&entry.operation_id, &progress)
                .unwrap();
            let paths = vec![
                "/pane/a".into(),
                intent.path().to_string_lossy().into_owned(),
            ];
            queue
                .finish_with_directory_stream_report(
                    &entry.operation_id,
                    terminal,
                    progress,
                    None,
                    &paths,
                    &Default::default(),
                    &Default::default(),
                )
                .unwrap();
            let current = queue.snapshot().entries.remove(0);
            assert_eq!(current.state, QueueState::Interrupted);
            assert!(current.created_directory_dacl_recovery);
            assert!(queue.ftps_owner(Some(&entry.operation_id)).is_ok());
            assert_eq!(current.created_directory_dacl_report, report);
            assert!(queue.retry(&entry.operation_id).is_err());
            assert!(queue
                .acknowledge_unclear_outcome(&entry.operation_id, true)
                .is_err());
            queue
                .update(&entry.operation_id, |entry| {
                    entry.state = terminal;
                    entry.created_directory_dacl_recovery = false;
                    entry.error_code = None;
                    Ok(())
                })
                .unwrap();
            let path = queue.path.clone();
            drop(intent);
            drop(queue);
            let queue = OperationQueue::open(path).unwrap();
            let current = queue.snapshot().entries.remove(0);
            assert_eq!(current.state, QueueState::Interrupted);
            assert!(current.created_directory_dacl_recovery);
            assert!(queue.ftps_owner(Some(&entry.operation_id)).is_ok());
            assert_eq!(current.created_directory_dacl_report, report);
        }
    }
    #[test]
    fn created_directory_dacl_failed_queue_checkpoint_cannot_retire_direct_closed_proof() {
        use crate::created_directory_dacl_registry::Phase;
        let (_area, queue, entry, intent) = created_directory_dacl_queue_fixture();
        intent.phase(Phase::Applying).unwrap();
        intent.phase(Phase::Applied).unwrap();
        let report = intent.report();
        queue
            .fail_nonterminal_progress_update_after
            .store(0, Ordering::SeqCst);
        assert!(queue
            .update_progress(
                &entry.operation_id,
                &Progress {
                    created_directory_dacl_report: report.clone(),
                    ..Default::default()
                }
            )
            .is_err());
        intent.finish(true).unwrap();
        drop(intent);
        let recovered = crate::created_directory_dacl_registry::recover_queue(
            &queue.path,
            &queue._process_lock.root,
        )
        .unwrap();
        assert_eq!(recovered[0].created_directory_dacl_report, report);
        let path = queue.path.clone();
        drop(queue);
        let queue = OperationQueue::open(path).unwrap();
        assert_eq!(
            queue.snapshot().entries[0].created_directory_dacl_report,
            report
        );
        // Erst das beim Reopen dauerhaft reparierte Queuejournal gibt den Beleg frei.
        assert!(crate::created_directory_dacl_registry::recover_queue(
            &queue.path,
            &queue._process_lock.root
        )
        .unwrap()
        .is_empty());
    }

    fn file_dacl_retired_a_and_before_b_ack_fixture(fail_commit: bool) {
        use crate::file_dacl_registry::{Intent, Phase};
        let (_area, queue, entry, intent) = file_dacl_queue_fixture();
        intent.phase(Phase::Applying).unwrap();
        intent.phase(Phase::Applied).unwrap();
        let completed = intent.report();
        queue
            .update_progress(
                &entry.operation_id,
                &Progress {
                    file_dacl_report: completed.clone(),
                    ..Default::default()
                },
            )
            .unwrap();
        intent.finish(true).unwrap();
        drop(intent);
        assert!(
            crate::file_dacl_registry::recover_queue(&queue.path, &queue._process_lock.root)
                .unwrap()
                .is_empty()
        );
        let mut effect = crate::file_dacl::tests::plan();
        effect.file_id = 43;
        effect.target_proof = crate::file_dacl::tests::proof("b", 43);
        effect.alias_scope.selected_paths = vec!["b".into()];
        let owner = crate::local_staging::StagingOwner {
            queue: queue.path.clone(),
            operation: entry.operation_id.clone(),
        };
        let second = Intent::create(
            &owner,
            Path::new("/pane/b"),
            &effect,
            &crate::file_dacl::tests::identity("/pane"),
            [2; 32],
        )
        .unwrap();
        second.phase(Phase::Applying).unwrap();
        let mut report = completed.clone();
        report.merge(&second.report());
        queue
            .fail_coded(
                &entry.operation_id,
                Progress {
                    file_dacl_report: report,
                    ..Default::default()
                },
                &crate::coded_error(
                    io::ErrorKind::ConnectionAborted,
                    crate::ErrorCode::OutcomeUnclear,
                    "Antwortverlust B",
                ),
            )
            .unwrap();
        drop(second);
        let path = queue.path.clone();
        drop(queue);
        let queue = OperationQueue::open(path.clone()).unwrap();
        assert_eq!(
            queue.snapshot().entries[0].file_dacl_report.completed,
            completed.completed
        );
        assert_eq!(
            queue.snapshot().entries[0].file_dacl_report.uncertain.len(),
            1
        );
        let mut readback = crate::file_dacl::tests::Readback::new(false);
        readback.observed.as_mut().unwrap().file_id = 43;
        let ack = crate::file_dacl_registry::acknowledge(
            &owner,
            &readback,
            Path::new("/pane"),
            [2; 32],
            &queue._process_lock.root,
        )
        .unwrap();
        assert!(ack.report.is_empty());
        let previous = queue.snapshot().entries[0].file_dacl_report.clone();
        if fail_commit {
            // Ausschließlich das isolierte Testjournal wird kurz durch einen
            // Ordner ersetzt. So scheitert der echte atomare Queuewriter, während
            // die vorherige dauerhafte Fassung für den Neustart erhalten bleibt.
            let saved = path.with_extension("before-ack.json");
            std::fs::rename(&path, &saved).unwrap();
            std::fs::create_dir(&path).unwrap();
            let error = crate::file_dacl_queue::commit_acknowledgement(
                &queue,
                &entry.operation_id,
                &previous,
                &ack,
            )
            .unwrap_err();
            assert_eq!(crate::error::file_dacl_report(&error), completed);
            assert_eq!(queue.snapshot().entries[0].file_dacl_report, previous);
            assert!(queue.snapshot().entries[0].file_dacl_recovery);
            let retained =
                crate::file_dacl_registry::recover_queue(&queue.path, &queue._process_lock.root)
                    .unwrap();
            assert_eq!(retained[0].file_dacl_resolved.len(), 1);
            assert!(retained[0].file_dacl_report.is_empty());
            std::fs::remove_dir(&path).unwrap();
            std::fs::rename(saved, &path).unwrap();
        } else {
            crate::file_dacl_queue::commit_acknowledgement(
                &queue,
                &entry.operation_id,
                &previous,
                &ack,
            )
            .unwrap();
            assert_eq!(queue.snapshot().entries[0].file_dacl_report, completed);
        }
        drop(queue);
        let queue = OperationQueue::open(path).unwrap();
        assert_eq!(queue.snapshot().entries[0].file_dacl_report, completed);
        assert!(!queue.snapshot().entries[0].file_dacl_recovery);
    }

    #[test]
    fn file_dacl_retired_a_and_recognized_before_b_keep_durable_total_report() {
        file_dacl_retired_a_and_before_b_ack_fixture(false);
    }

    #[test]
    fn file_dacl_failed_ack_commit_reports_retired_a_and_resolved_before_b() {
        file_dacl_retired_a_and_before_b_ack_fixture(true);
    }

    fn created_directory_dacl_retired_a_and_before_b_ack_fixture(fail_commit: bool) {
        use crate::created_directory_dacl_registry::{Intent, Phase};
        let (_area, queue, entry, intent) = created_directory_dacl_queue_fixture();
        intent.phase(Phase::Applying).unwrap();
        intent.phase(Phase::Applied).unwrap();
        let completed = intent.report();
        queue
            .update_progress(
                &entry.operation_id,
                &Progress {
                    created_directory_dacl_report: completed.clone(),
                    ..Default::default()
                },
            )
            .unwrap();
        intent.finish(true).unwrap();
        drop(intent);
        assert!(crate::created_directory_dacl_registry::recover_queue(
            &queue.path,
            &queue._process_lock.root
        )
        .unwrap()
        .is_empty());
        let mut effect = created_directory_dacl_effect_fixture();
        effect.file_id = 43;

        let owner = crate::local_staging::StagingOwner {
            queue: queue.path.clone(),
            operation: entry.operation_id.clone(),
        };
        let second = Intent::create(
            &owner,
            Path::new("/pane/b"),
            &effect,
            &crate::file_dacl::tests::identity("/pane"),
            [2; 32],
            &crate::created_directory_dacl::CreatedDirectoryRootScope {
                object_namespace: effect.object_namespace,
                root_file_id: 1,
                ancestor_file_ids: vec![100],
            },
        )
        .unwrap();
        second.phase(Phase::Applying).unwrap();
        let mut report = completed.clone();
        report.merge(&second.report());
        queue
            .fail_coded(
                &entry.operation_id,
                Progress {
                    created_directory_dacl_report: report,
                    ..Default::default()
                },
                &crate::coded_error(
                    io::ErrorKind::ConnectionAborted,
                    crate::ErrorCode::OutcomeUnclear,
                    "Antwortverlust B",
                ),
            )
            .unwrap();
        drop(second);
        let path = queue.path.clone();
        drop(queue);
        let queue = OperationQueue::open(path.clone()).unwrap();
        assert_eq!(
            queue.snapshot().entries[0]
                .created_directory_dacl_report
                .completed,
            completed.completed
        );
        assert_eq!(
            queue.snapshot().entries[0]
                .created_directory_dacl_report
                .uncertain
                .len(),
            1
        );
        let mut readback = crate::file_dacl::tests::Readback::new(false);
        readback.observed.as_mut().unwrap().file_id = 43;
        readback.observed.as_mut().unwrap().dacl = effect.before.clone();
        let ack = crate::created_directory_dacl_registry::acknowledge(
            &owner,
            &readback,
            Path::new("/pane"),
            [2; 32],
            &queue._process_lock.root,
        )
        .unwrap();
        assert!(ack.report.is_empty());
        let previous = queue.snapshot().entries[0]
            .created_directory_dacl_report
            .clone();
        if fail_commit {
            // Ausschließlich das isolierte Testjournal wird kurz durch einen
            // Ordner ersetzt. So scheitert der echte atomare Queuewriter, während
            // die vorherige dauerhafte Fassung für den Neustart erhalten bleibt.
            let saved = path.with_extension("before-ack.json");
            std::fs::rename(&path, &saved).unwrap();
            std::fs::create_dir(&path).unwrap();
            let error = crate::created_directory_dacl_queue::commit_acknowledgement(
                &queue,
                &entry.operation_id,
                &previous,
                &ack,
            )
            .unwrap_err();
            assert_eq!(
                crate::error::created_directory_dacl_report(&error),
                completed
            );
            assert_eq!(
                queue.snapshot().entries[0].created_directory_dacl_report,
                previous
            );
            assert!(queue.snapshot().entries[0].created_directory_dacl_recovery);
            let retained = crate::created_directory_dacl_registry::recover_queue(
                &queue.path,
                &queue._process_lock.root,
            )
            .unwrap();
            assert_eq!(retained[0].created_directory_dacl_resolved.len(), 1);
            assert!(retained[0].created_directory_dacl_report.is_empty());
            std::fs::remove_dir(&path).unwrap();
            std::fs::rename(saved, &path).unwrap();
        } else {
            crate::created_directory_dacl_queue::commit_acknowledgement(
                &queue,
                &entry.operation_id,
                &previous,
                &ack,
            )
            .unwrap();
            assert_eq!(
                queue.snapshot().entries[0].created_directory_dacl_report,
                completed
            );
        }
        drop(queue);
        let queue = OperationQueue::open(path).unwrap();
        assert_eq!(
            queue.snapshot().entries[0].created_directory_dacl_report,
            completed
        );
        assert!(!queue.snapshot().entries[0].created_directory_dacl_recovery);
    }

    #[test]
    fn created_directory_dacl_retired_a_and_recognized_before_b_keep_durable_total_report() {
        created_directory_dacl_retired_a_and_before_b_ack_fixture(false);
    }

    #[test]
    fn created_directory_dacl_failed_ack_commit_reports_retired_a_and_resolved_before_b() {
        created_directory_dacl_retired_a_and_before_b_ack_fixture(true);
    }

    #[test]
    fn file_dacl_owner_can_be_reacquired_for_failed_intent_before_and_after_reload() {
        use crate::file_dacl_registry::Phase;
        let (_area, queue, entry, intent) = file_dacl_queue_fixture();
        intent.phase(Phase::Applying).unwrap();
        let progress = Progress {
            file_dacl_report: intent.report(),
            ..Default::default()
        };
        queue
            .fail_coded(
                &entry.operation_id,
                progress,
                &crate::coded_error(
                    io::ErrorKind::ConnectionAborted,
                    crate::ErrorCode::OutcomeUnclear,
                    "Antwortverlust nach möglichem Datei-SET",
                ),
            )
            .unwrap();
        assert_eq!(queue.snapshot().entries[0].state, QueueState::Failed);
        assert_eq!(
            queue
                .ftps_owner(Some(&entry.operation_id))
                .unwrap()
                .0
                .operation,
            entry.operation_id
        );
        let path = queue.path.clone();
        drop(intent);
        drop(queue);
        let queue = OperationQueue::open(path).unwrap();
        assert_eq!(queue.snapshot().entries[0].state, QueueState::Interrupted);
        assert_eq!(
            queue
                .ftps_owner(Some(&entry.operation_id))
                .unwrap()
                .0
                .operation,
            entry.operation_id
        );
        queue
            .update(&entry.operation_id, |entry| {
                entry.file_dacl_recovery = false;
                Ok(())
            })
            .unwrap();
        assert!(queue.ftps_owner(Some(&entry.operation_id)).is_err());
    }
    #[test]
    fn file_dacl_owner_recovery_flag_does_not_authorize_an_unrelated_file_operation() {
        let area = tempfile::tempdir().unwrap();
        let queue = OperationQueue::open(area.path().join("queue.json")).unwrap();
        let entry = queue.enqueue_claimed(file_operation("unrelated")).unwrap();
        queue.mark_running(&entry.operation_id).unwrap();
        queue
            .update(&entry.operation_id, |entry| {
                entry.state = QueueState::Failed;
                entry.file_dacl_recovery = true;
                Ok(())
            })
            .unwrap();
        assert!(queue.ftps_owner(Some(&entry.operation_id)).is_err());
    }

    #[test]
    fn created_directory_dacl_owner_can_be_reacquired_for_failed_intent_before_and_after_reload() {
        use crate::created_directory_dacl_registry::Phase;
        let (_area, queue, entry, intent) = created_directory_dacl_queue_fixture();
        intent.phase(Phase::Applying).unwrap();
        let progress = Progress {
            created_directory_dacl_report: intent.report(),
            ..Default::default()
        };
        queue
            .fail_coded(
                &entry.operation_id,
                progress,
                &crate::coded_error(
                    io::ErrorKind::ConnectionAborted,
                    crate::ErrorCode::OutcomeUnclear,
                    "Antwortverlust nach möglichem Datei-SET",
                ),
            )
            .unwrap();
        assert_eq!(queue.snapshot().entries[0].state, QueueState::Failed);
        assert_eq!(
            queue
                .ftps_owner(Some(&entry.operation_id))
                .unwrap()
                .0
                .operation,
            entry.operation_id
        );
        let path = queue.path.clone();
        drop(intent);
        drop(queue);
        let queue = OperationQueue::open(path).unwrap();
        assert_eq!(queue.snapshot().entries[0].state, QueueState::Interrupted);
        assert_eq!(
            queue
                .ftps_owner(Some(&entry.operation_id))
                .unwrap()
                .0
                .operation,
            entry.operation_id
        );
        queue
            .update(&entry.operation_id, |entry| {
                entry.created_directory_dacl_recovery = false;
                Ok(())
            })
            .unwrap();
        assert!(queue.ftps_owner(Some(&entry.operation_id)).is_err());
    }
    #[test]
    fn created_directory_dacl_owner_recovery_flag_does_not_authorize_an_unrelated_file_operation() {
        let area = tempfile::tempdir().unwrap();
        let queue = OperationQueue::open(area.path().join("queue.json")).unwrap();
        let entry = queue.enqueue_claimed(file_operation("unrelated")).unwrap();
        queue.mark_running(&entry.operation_id).unwrap();
        queue
            .update(&entry.operation_id, |entry| {
                entry.state = QueueState::Failed;
                entry.created_directory_dacl_recovery = true;
                Ok(())
            })
            .unwrap();
        assert!(queue.ftps_owner(Some(&entry.operation_id)).is_err());
    }

    #[test]
    fn file_dacl_prepared_empty_failure_requires_specific_recovery() {
        let (_area, queue, entry, intent) = file_dacl_queue_fixture();
        queue
            .fail_coded(
                &entry.operation_id,
                Progress::default(),
                &io::Error::other("vor SET"),
            )
            .unwrap();
        let current = queue.snapshot().entries.remove(0);
        assert!(current.file_dacl_recovery);
        assert!(current.file_dacl_report.is_empty());
        assert!(queue.retry(&entry.operation_id).is_err());
        assert!(queue
            .acknowledge_unclear_outcome(&entry.operation_id, true)
            .is_err());
        drop(intent);
    }
    #[test]
    fn local_file_failure_does_not_acquire_file_dacl_recovery_without_its_plan() {
        use std::os::unix::fs::PermissionsExt;
        let area = tempfile::tempdir().unwrap();
        let root = area.path().canonicalize().unwrap();
        let queue = OperationQueue::open(root.join("queue.json")).unwrap();
        let entry = queue
            .enqueue_claimed(file_operation("local-failure"))
            .unwrap();
        queue.mark_running(&entry.operation_id).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o770)).unwrap();
        queue
            .fail_coded(
                &entry.operation_id,
                Progress::default(),
                &io::Error::other("lokal"),
            )
            .unwrap();
        assert!(!queue.snapshot().entries[0].file_dacl_recovery);
        std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn directory_dacl_cancel_after_applied_keeps_recovery_and_repairs_legacy_terminal_reload() {
        use crate::local_staging::DirectoryDaclIntentPhase;
        for terminal in [QueueState::Cancelled, QueueState::Completed] {
            let (_temp, queue, entry, intent) = directory_dacl_queue_fixture();
            intent.phase(DirectoryDaclIntentPhase::Applying).unwrap();
            intent.phase(DirectoryDaclIntentPhase::Applied).unwrap();
            let report = intent.report();
            let paths = vec![
                "/pane/folder".to_string(),
                intent.path().to_string_lossy().into_owned(),
            ];
            let progress = Progress {
                phase: "metadata".into(),
                directory_dacl_report: report.clone(),
                ..Default::default()
            };
            // Der synchrone Fortschrittscheckpoint liegt vor dem Cancel und dem
            // noch ausstehenden Intentfinish, genau wie beim echten Queuecallback.
            queue
                .update_progress(&entry.operation_id, &progress)
                .unwrap();
            queue
                .finish_with_directory_stream_report(
                    &entry.operation_id,
                    terminal,
                    progress,
                    None,
                    &paths,
                    &Default::default(),
                    &report,
                )
                .unwrap();
            let current = &queue.snapshot().entries[0];
            assert_eq!(current.state, QueueState::Interrupted);
            assert!(current.directory_dacl_recovery);
            assert_eq!(current.error_code, Some(crate::ErrorCode::OutcomeUnclear));
            assert_eq!(current.directory_dacl_report, report);
            assert_eq!(current.temp_recovery_paths, paths);
            assert!(queue.retry(&entry.operation_id).is_err());
            assert!(queue
                .acknowledge_unclear_outcome(&entry.operation_id, true)
                .is_err());
            // Ein bereits von einem älteren Stand gespeichertes Cancelled/Completed
            // muss beim Neustart denselben explizit prüfbaren Zustand zurückerhalten.
            queue
                .update(&entry.operation_id, |entry| {
                    entry.state = terminal;
                    entry.directory_dacl_recovery = false;
                    entry.error_code = None;
                    Ok(())
                })
                .unwrap();
            let path = queue.path.clone();
            drop(intent);
            drop(queue);
            let reopened = OperationQueue::open(path).unwrap();
            let current = &reopened.snapshot().entries[0];
            assert_eq!(current.state, QueueState::Interrupted);
            assert!(current.directory_dacl_recovery);
            assert_eq!(current.directory_dacl_report, report);
            assert_eq!(current.progress.directory_dacl_report, report);
            assert_eq!(current.temp_recovery_paths, paths);
            assert!(reopened.ftps_owner(Some(&entry.operation_id)).is_ok());
        }
    }

    #[test]
    fn directory_dacl_prepared_empty_failure_cannot_retry_ack_or_discard_before_fresh_recovery() {
        let (_temp, queue, entry, intent) = directory_dacl_queue_fixture();
        assert!(intent.report().is_empty());
        queue
            .fail_coded(
                &entry.operation_id,
                Progress::default(),
                &crate::coded_error(
                    io::ErrorKind::InvalidInput,
                    crate::ErrorCode::ReplanRequired,
                    "Validierung vor SET fehlgeschlagen",
                ),
            )
            .unwrap();
        let current = &queue.snapshot().entries[0];
        assert!(current.directory_dacl_recovery);
        assert!(current.directory_dacl_report.is_empty());
        assert!(queue.retry(&entry.operation_id).is_err());
        assert!(queue
            .acknowledge_unclear_outcome(&entry.operation_id, true)
            .is_err());
        assert!(queue.discard_replan_required(&entry.operation_id).is_err());
        let path = queue.path.clone();
        drop(intent);
        drop(queue);
        let reopened = OperationQueue::open(path).unwrap();
        let current = &reopened.snapshot().entries[0];
        assert_eq!(current.state, QueueState::Interrupted);
        assert!(current.directory_dacl_recovery);
        assert!(current.directory_dacl_report.is_empty());
        assert!(reopened.ftps_owner(Some(&entry.operation_id)).is_ok());
    }

    fn directory_stream_test_report() -> crate::directory_streams::DirectoryStreamReport {
        use crate::directory_streams::{
            DirectoryStreamEffect, DirectoryStreamOutcome, DirectoryStreamReport,
        };
        DirectoryStreamReport {
            completed: vec![DirectoryStreamOutcome {
                directory: "ordner".into(),
                effect: DirectoryStreamEffect::Remove {
                    before: crate::metadata::NamedBlobSummary {
                        name: b"alt".to_vec(),
                        value: crate::metadata::BlobSummary::from_bytes(b"inhalt"),
                    },
                },
            }],
            uncertain: vec![],
        }
    }
