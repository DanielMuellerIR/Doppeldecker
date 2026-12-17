fn stream_identity(root: &str) -> crate::RootIdentity {
    crate::RootIdentity::Smb(crate::remote::SmbRootIdentity {
        server: crate::remote::SmbServerIdentity {
            host: "server".into(),
            port: 445,
            server_guid: [1; 16],
            share: "share".into(),
            account_digest: [2; 32],
            canonical_root: "/vault".into(),
            dialect: 0x0311,
            signing_active: true,
            encryption_active: true,
            signing_algorithm: "AES-GMAC".into(),
            encryption_cipher: "AES-128-GCM".into(),
        },
        virtual_root: root.into(),
        root_file_id: 1,
        tree_id: 1,
        session_generation: 1,
    })
}
fn stream_binding() -> super::NamedStreamIntentBinding {
    super::NamedStreamIntentBinding {
        base_directory: "/pane/folder".into(),
        temporary_name: Some(b"temporary".to_vec()),
        final_name: b"final".to_vec(),
        effect: crate::directory_streams::DirectoryStreamEffect::Add {
            after: crate::metadata::NamedBlobSummary {
                name: b"final".to_vec(),
                value: crate::metadata::BlobSummary::from_bytes(b"data"),
            },
        },
        phase: super::NamedStreamIntentPhase::Prepared,
    }
}

#[test]
fn sparse_commit_intent_survives_handle_drop_and_blocks_missing_temp() {
    use super::*;
    let (_fixture, config) = sandbox();
    let owner = StagingOwner {
        queue: config.join("queue.json"),
        operation: "a".repeat(32),
    };
    let identity = stream_identity("/pane");
    let binding = crate::EndpointBinding::remote(&identity, [2; 32]).unwrap();
    let scopes = [(&binding, Some(&identity), Path::new("/pane"))];
    let intent = RemoteTempIntent::create_bound_with_root(
        &owner,
        Path::new("/pane/final"),
        Path::new("/pane/.partial"),
        &identity,
        [2; 32],
    )
    .unwrap();
    intent.smb_commit_pending().unwrap();
    let index = intent.path().to_path_buf();
    let bytes = std::fs::read(&index).unwrap();
    let record: NeighborRecord = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(record.version, 3);
    assert!(record.candidate.is_none());
    drop(intent);
    let view = namespace_staging_view(&config, &scopes).unwrap();
    assert_eq!(view.candidates.len(), 1);
    assert_eq!(
        view.candidates[0].object,
        StagingObject::Path("/pane/final".into())
    );
    assert!(!view.candidates[0].active);
    assert!(view.candidates[0].unknown);
    assert!(view.candidates[0].requires_absence);
    assert_eq!(std::fs::read(index).unwrap(), bytes);
}

#[test]
fn rejected_sparse_commit_restores_known_candidate_instead_of_unknown_namespace() {
    use super::*;
    let (_fixture, config) = sandbox();
    let owner = StagingOwner {
        queue: config.join("queue.json"),
        operation: "a".repeat(32),
    };
    let identity = stream_identity("/pane");
    let binding = crate::EndpointBinding::remote(&identity, [2; 32]).unwrap();
    let scopes = [(&binding, Some(&identity), Path::new("/pane"))];
    let intent = RemoteTempIntent::create_bound_with_root(
        &owner,
        Path::new("/pane/final"),
        Path::new("/pane/.partial"),
        &identity,
        [2; 32],
    )
    .unwrap();
    assert!(intent
        .smb_commit_rejected(Path::new("/pane/.partial"))
        .is_err());
    intent.smb_commit_pending().unwrap();
    assert!(intent
        .smb_commit_rejected(Path::new("/other/.partial"))
        .is_err());
    intent
        .smb_commit_rejected(Path::new("/pane/.partial"))
        .unwrap();
    drop(intent);
    let view = namespace_staging_view(&config, &scopes).unwrap();
    assert_eq!(view.candidates.len(), 1);
    assert!(!view.candidates[0].unknown);
    assert_eq!(
        view.candidates[0].object,
        StagingObject::Path("/pane/.partial".into())
    );
}

#[test]
fn directory_stream_registry_phases_recovery_and_typed_root_translation() {
    use super::*;
    let (_fixture, config) = sandbox();
    let owner = StagingOwner {
        queue: config.join("queue.json"),
        operation: "a".repeat(32),
    };
    let identity = stream_identity("/pane");
    let binding = crate::EndpointBinding::remote(&identity, [2; 32]).unwrap();
    let scope = [(&binding, Some(&identity), Path::new("/pane"))];
    let intent = RemoteTempIntent::create_named_stream_with_root(
        &owner,
        stream_binding(),
        &identity,
        [2; 32],
    )
    .unwrap();
    let data: serde_json::Value =
        serde_json::from_slice(&std::fs::read(intent.path()).unwrap()).unwrap();
    assert_eq!(data["version"], 4);
    assert!(data["candidate"].is_null());
    let view = namespace_staging_view(&config, &scope).unwrap();
    assert_eq!(view.candidates.len(), 1);
    assert!(
        view.candidates[0].active,
        "Lease muss vor sichtbarer Streamanlage sperren"
    );
    assert_eq!(
        view.candidates[0].object,
        StagingObject::NamedStream {
            base_directory: "/pane/folder".into(),
            name: b"temporary".to_vec()
        }
    );
    let nested = stream_identity("/pane/folder");
    let nested_binding = crate::EndpointBinding::remote(&nested, [2; 32]).unwrap();
    let view = namespace_staging_view(&config, &[(&nested_binding, Some(&nested), Path::new("/"))])
        .unwrap();
    assert_eq!(view.candidates[0].object.base_path(), Path::new("/"));
    let unrelated = stream_identity("/independent");
    let unrelated_binding = crate::EndpointBinding::remote(&unrelated, [2; 32]).unwrap();
    assert!(namespace_staging_view(
        &config,
        &[(&unrelated_binding, Some(&unrelated), Path::new("/"))]
    )
    .unwrap()
    .candidates
    .is_empty());
    let mut other_identity = identity.clone();
    if let crate::RootIdentity::Smb(value) = &mut other_identity {
        value.server.account_digest = [3; 32];
    }
    let other = crate::EndpointBinding::remote(&other_identity, [3; 32]).unwrap();
    assert!(
        namespace_staging_view(&config, &[(&other, Some(&identity), Path::new("/pane"))])
            .unwrap()
            .candidates
            .is_empty()
    );
    assert!(intent
        .named_stream_phase(NamedStreamIntentPhase::Committed)
        .is_err());
    intent
        .named_stream_phase(NamedStreamIntentPhase::Committing)
        .unwrap();
    assert_eq!(
        namespace_staging_view(&config, &scope)
            .unwrap()
            .candidates
            .len(),
        2
    );
    assert_eq!(
        recover_queue(&owner.queue).unwrap()[0]
            .directory_stream_report
            .uncertain
            .len(),
        1
    );
    intent
        .named_stream_phase(NamedStreamIntentPhase::Committed)
        .unwrap();
    let recovery = recover_queue(&owner.queue).unwrap();
    assert_eq!(recovery[0].directory_stream_report.completed.len(), 1);
    assert_eq!(forward_staging_candidates(&owner).unwrap().len(), 2);
    drop(intent);
    assert!(!namespace_staging_view(&config, &scope).unwrap().candidates[0].active);
    assert_eq!(
        recover_queue(&owner.queue).unwrap()[0]
            .directory_stream_report
            .completed
            .len(),
        1
    );
}

#[test]
fn directory_stream_registry_removal_and_legacy_json_remain_separate() {
    use super::*;
    let (_fixture, config) = sandbox();
    let owner = StagingOwner {
        queue: config.join("queue.json"),
        operation: "b".repeat(32),
    };
    let legacy =
        RemoteTempIntent::create(&owner, Path::new("/pane/file"), Path::new("/pane/.temp"))
            .unwrap();
    let bytes = std::fs::read(legacy.path()).unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains("named_stream"));
    legacy.finish().unwrap();
    let identity = stream_identity("/pane");
    let mut binding = stream_binding();
    binding.effect = crate::directory_streams::DirectoryStreamEffect::Remove {
        before: binding.effect.after().unwrap().clone(),
    };
    binding.temporary_name = None;
    let intent =
        RemoteTempIntent::create_named_stream_with_root(&owner, binding, &identity, [2; 32])
            .unwrap();
    intent
        .named_stream_phase(NamedStreamIntentPhase::Removing)
        .unwrap();
    assert_eq!(
        recover_queue(&owner.queue).unwrap()[0]
            .directory_stream_report
            .uncertain
            .len(),
        1
    );
    intent
        .named_stream_phase(NamedStreamIntentPhase::Removed)
        .unwrap();
    let candidates = forward_staging_candidates(&owner).unwrap();
    assert_eq!(candidates.len(), 1);
    assert!(
        matches!(&candidates[0].object, StagingObject::NamedStream { name, .. } if name == b"final")
    );
    assert_eq!(
        recover_queue(&owner.queue).unwrap()[0]
            .directory_stream_report
            .completed
            .len(),
        1
    );
    intent.finish().unwrap();
    assert!(forward_staging_candidates(&owner).unwrap().is_empty());
}

struct StreamObservation {
    local: crate::LocalVfs,
    manifest: Option<crate::metadata::MetadataManifest>,
    identity: crate::RootIdentity,
    stat_error: Option<std::io::ErrorKind>,
}
impl crate::Vfs for StreamObservation {
    fn root_identity(&self, _: &std::path::Path) -> std::io::Result<crate::RootIdentity> {
        Ok(self.identity.clone())
    }
    fn list(&self, _: &std::path::Path) -> std::io::Result<Vec<crate::Entry>> {
        unreachable!()
    }
    fn stat(&self, path: &std::path::Path) -> std::io::Result<crate::Entry> {
        if let Some(kind) = self.stat_error {
            return Err(std::io::Error::new(kind, "Stat nicht verfügbar"));
        }
        crate::Vfs::stat(&self.local, path)
    }
    fn exists(&self, _: &std::path::Path) -> bool {
        unreachable!()
    }
    fn metadata_manifest(
        &self,
        _: &std::path::Path,
    ) -> std::io::Result<crate::metadata::MetadataManifest> {
        self.manifest.clone().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::PermissionDenied, "nicht lesbar")
        })
    }
    fn create_dir_all(&self, _path: &std::path::Path) -> std::io::Result<()> {
        unreachable!()
    }
    fn create_dir(&self, _path: &std::path::Path) -> std::io::Result<()> {
        unreachable!()
    }
    fn sync_file(&self, _path: &std::path::Path) -> std::io::Result<()> {
        unreachable!()
    }
    fn sync_dir(&self, _path: &std::path::Path) -> std::io::Result<()> {
        unreachable!()
    }
    fn set_mtime(&self, _path: &std::path::Path, _mtime: i64) -> std::io::Result<()> {
        unreachable!()
    }
    fn set_mode(&self, _path: &std::path::Path, _mode: u32) -> std::io::Result<()> {
        unreachable!()
    }
    fn remove_file(&self, _path: &std::path::Path) -> std::io::Result<()> {
        unreachable!()
    }
    fn remove_dir_all(&self, _path: &std::path::Path) -> std::io::Result<()> {
        unreachable!()
    }
    fn rename(&self, _from: &std::path::Path, _to: &std::path::Path) -> std::io::Result<()> {
        unreachable!()
    }
    fn rename_noreplace(
        &self,
        _from: &std::path::Path,
        _to: &std::path::Path,
    ) -> std::io::Result<()> {
        unreachable!()
    }
    fn open_read(&self, _path: &std::path::Path) -> std::io::Result<Box<dyn std::io::Read + Send>> {
        unreachable!()
    }
    fn open_write(
        &self,
        _path: &std::path::Path,
    ) -> std::io::Result<Box<dyn std::io::Write + Send>> {
        unreachable!()
    }
    fn open_write_new(
        &self,
        _path: &std::path::Path,
    ) -> std::io::Result<Box<dyn std::io::Write + Send>> {
        unreachable!()
    }
}

#[test]
fn directory_stream_registry_absence_requires_observed_set_and_never_stats_stream_path() {
    use super::*;
    let (_fixture, root) = sandbox();
    let base = root.join("folder");
    std::fs::create_dir(&base).unwrap();
    let object = StagingObject::NamedStream {
        base_directory: base.clone(),
        name: b"final".to_vec(),
    };
    let mut vfs = StreamObservation {
        local: crate::LocalVfs::rooted(&root).unwrap(),
        manifest: None,
        identity: stream_identity("/pane"),
        stat_error: None,
    };
    assert!(object.is_absent(&vfs).is_err());
    let manifest =
        crate::metadata::MetadataManifest::new(None, 0o700, None, vec![], None, None, None)
            .unwrap();
    vfs.manifest = Some(manifest.clone());
    assert!(
        object.is_absent(&vfs).is_err(),
        "None ist keine leere Menge"
    );
    vfs.manifest = Some(manifest.clone().with_named_streams(Some(vec![])).unwrap());
    assert!(
        object.is_absent(&vfs).unwrap(),
        "Der vorhandene Basisordner ist kein Temp"
    );
    vfs.manifest = Some(
        manifest
            .clone()
            .with_named_streams(Some(vec![stream_binding().effect.after().unwrap().clone()]))
            .unwrap(),
    );
    assert!(
        !object.is_absent(&vfs).unwrap(),
        "Finalname muss nach Rename weiter sperren"
    );
    for (requested, observed) in [("final", "FINAL"), ("straße", "STRASSE")] {
        let alias = StagingObject::NamedStream {
            base_directory: base.clone(),
            name: requested.as_bytes().to_vec(),
        };
        vfs.manifest = Some(
            manifest
                .clone()
                .with_named_streams(Some(vec![crate::metadata::NamedBlobSummary {
                    name: observed.as_bytes().to_vec(),
                    value: crate::metadata::BlobSummary::from_bytes(b"erhalten"),
                }]))
                .unwrap(),
        );
        assert!(
            !alias.is_absent(&vfs).unwrap(),
            "SMB-Lookupalias ist keine bewiesene Abwesenheit"
        );
    }
    vfs.manifest.as_mut().unwrap().digest = [0; 32];
    assert!(object.is_absent(&vfs).is_err());
    let file = root.join("file");
    std::fs::write(&file, b"safe").unwrap();
    assert!(object.with_base_path(file).is_absent(&vfs).is_err());
    let link = root.join("link");
    std::os::unix::fs::symlink(&base, &link).unwrap();
    assert!(object.with_base_path(link).is_absent(&vfs).is_err());
    assert!(object
        .with_base_path(root.join("missing"))
        .is_absent(&vfs)
        .unwrap());
    vfs.stat_error = Some(io::ErrorKind::PermissionDenied);
    assert!(object.is_absent(&vfs).is_err());
    assert!(base.is_dir());
}

#[test]
fn directory_stream_registry_guard_blocks_lease_and_final_but_allows_observed_absence() {
    use super::*;
    let (_fixture, root) = sandbox();
    let config = root.join("config");
    let data = root.join("data");
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&config)
        .unwrap();
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(data.join("folder")).unwrap();
    let owner = StagingOwner {
        queue: config.join("queue.json"),
        operation: "c".repeat(32),
    };
    let identity = stream_identity("/pane");
    let binding = crate::EndpointBinding::remote(&identity, [2; 32]).unwrap();
    let empty = crate::metadata::MetadataManifest::new(None, 0o700, None, vec![], None, None, None)
        .unwrap()
        .with_named_streams(Some(vec![]))
        .unwrap();
    let endpoint = |manifest| crate::staging_guard::StagingEndpoint {
        vfs: std::sync::Arc::new(StreamObservation {
            local: crate::LocalVfs::rooted(&data).unwrap(),
            identity: identity.clone(),
            manifest,
            stat_error: None,
        }),
        root: data.clone(),
        binding: binding.clone(),
    };
    let registry = crate::staging_guard::KnownStagingRegistry::at_private_root(&config).unwrap();
    let intent = RemoteTempIntent::create_named_stream_with_root(
        &owner,
        stream_binding(),
        &identity,
        [2; 32],
    )
    .unwrap();
    assert!(
        registry
            .check(&[endpoint(Some(empty.clone()))], None)
            .is_err(),
        "Aktive Lease sperrt vor CREATE"
    );
    intent
        .named_stream_phase(NamedStreamIntentPhase::Committing)
        .unwrap();
    drop(intent);
    let final_set = empty
        .clone()
        .with_named_streams(Some(vec![stream_binding().effect.after().unwrap().clone()]))
        .unwrap();
    assert!(
        registry.check(&[endpoint(Some(final_set))], None).is_err(),
        "Fehlender Temp allein reicht nach Renameversuch nicht"
    );
    assert!(registry.check(&[endpoint(None)], None).is_err());
    assert!(
        registry.check(&[endpoint(Some(empty))], None).is_ok(),
        "Bewusst außerhalb gesicherte Streams erlauben frischen Abgleich"
    );
    assert!(data.join("folder").is_dir());
}

#[test]
fn directory_stream_registry_recovers_durable_event_after_index_write_failure() {
    use super::*;
    let (_fixture, config) = sandbox();
    let owner = StagingOwner {
        queue: config.join("queue.json"),
        operation: "d".repeat(32),
    };
    let identity = stream_identity("/pane");
    let intent = RemoteTempIntent::create_named_stream_with_root(
        &owner,
        stream_binding(),
        &identity,
        [2; 32],
    )
    .unwrap();
    intent
        .named_stream_phase(NamedStreamIntentPhase::Committing)
        .unwrap();
    let mut event = intent.record.lock().unwrap().clone();
    event.named_stream.as_mut().unwrap().phase = NamedStreamIntentPhase::Committed;
    let held = RootHandle::open_nofollow(&config).unwrap();
    {
        let _lock = lock_intent_events(&held).unwrap();
        append_intent_event_locked(&held, &event, "update").unwrap();
    }
    drop(intent);
    let recovery = recover_queue(&owner.queue).unwrap();
    assert_eq!(recovery[0].directory_stream_report.completed.len(), 1);
    assert!(recovery[0].directory_stream_report.uncertain.is_empty());
    assert_eq!(forward_staging_candidates(&owner).unwrap().len(), 2);
    assert_eq!(
        std::fs::read_dir(&config)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry
                .file_name()
                .to_string_lossy()
                .ends_with(".recovery.json"))
            .count(),
        1
    );
}

#[test]
fn directory_stream_registry_repaired_tail_keeps_exact_names_and_independent_roots() {
    use super::*;
    let (_fixture, config) = sandbox();
    let owner = StagingOwner {
        queue: config.join("queue.json"),
        operation: "e".repeat(32),
    };
    let identity = stream_identity("/pane");
    let binding = crate::EndpointBinding::remote(&identity, [2; 32]).unwrap();
    let intent = RemoteTempIntent::create_named_stream_with_root(
        &owner,
        stream_binding(),
        &identity,
        [2; 32],
    )
    .unwrap();
    let mut update = intent.record.lock().unwrap().clone();
    update.named_stream.as_mut().unwrap().phase = NamedStreamIntentPhase::Committing;
    append_partial_event(&config, &update, "update", 180);
    drop(intent);
    let scope = [(&binding, Some(&identity), Path::new("/pane"))];
    let view = namespace_staging_view(&config, &scope).unwrap();
    assert!(view.candidates.iter().all(|candidate| matches!(
        candidate.object,
        StagingObject::NamedStream { .. }
    ) && !candidate.unknown));
    assert!(view.candidates.iter().any(|candidate| matches!(&candidate.object, StagingObject::NamedStream { name, .. } if name == b"final")));
    assert_eq!(forward_staging_candidates(&owner).unwrap().len(), 2);
    assert_eq!(
        recover_queue(&owner.queue).unwrap()[0]
            .directory_stream_report
            .uncertain
            .len(),
        1
    );
    let unrelated = stream_identity("/other");
    let unrelated_binding = crate::EndpointBinding::remote(&unrelated, [2; 32]).unwrap();
    assert!(namespace_staging_view(
        &config,
        &[(&unrelated_binding, Some(&unrelated), Path::new("/"))]
    )
    .unwrap()
    .candidates
    .is_empty());
    let empty = crate::metadata::MetadataManifest::new(None, 0o700, None, vec![], None, None, None)
        .unwrap()
        .with_named_streams(Some(vec![]))
        .unwrap();
    let base = config.join("folder");
    std::fs::create_dir(&base).unwrap();
    let observation = StreamObservation {
        local: crate::LocalVfs::rooted(&config).unwrap(),
        manifest: Some(empty),
        identity,
        stat_error: None,
    };
    assert!(view.candidates.iter().all(|candidate| candidate
        .object
        .with_base_path(base.clone())
        .is_absent(&observation)
        .unwrap()));
}

fn ftps_binding() -> super::FtpsIntentBinding {
    super::FtpsIntentBinding {
        roots: vec![crate::remote::FtpsRootIdentity {
            server: crate::remote::FtpsServerIdentity {
                host: "127.0.0.1".into(),
                port: 2121,
                transport_security: crate::remote::FtpTransportSecurity::Plaintext,
                certificate: None,
                canonical_root: "/server".into(),
                features_digest: [1; 32],
                welcome_digest: [2; 32],
                legacy_welcome_digest: [0; 32],
            },
            virtual_root: "/pane".into(),
            session_generation: 1,
        }],
        account_digest: [3; 32],
        phase: "stou".into(),
        stou_name_unknown: true,
        paths: vec!["/server/pane/target".into()],
    }
}

#[test]
fn remote_intent_recovery_erhaelt_v1_und_bindet_unbekannten_stou_namen() {
    use super::*;
    let (_fixture, root) = sandbox();
    let config = RootHandle::open_nofollow(&root).unwrap();
    let queue = root.join("queue-a.json");
    let owner = StagingOwner {
        queue: queue.clone(),
        operation: "a".repeat(32),
    };
    let legacy = RemoteTempIntent::create(
        &owner,
        Path::new("/old/target"),
        Path::new("/old/candidate"),
    )
    .unwrap();
    let current = RemoteTempIntent::create_ftps(
        &owner,
        &config,
        Path::new("/server/pane/target"),
        ftps_binding(),
    )
    .unwrap();
    let recovered = recover_queue(&queue).unwrap();
    assert_eq!(recovered.len(), 2);
    assert!(recovered.iter().any(
        |record| record.ftps_root.is_none() && record.paths.contains(&"/old/candidate".into())
    ));
    let unknown = recovered
        .iter()
        .find(|record| record.ftps_root.is_some())
        .unwrap();
    assert!(unknown.paths.contains(&"/server/pane".into()));
    assert!(unknown
        .paths
        .contains(&current.path().to_string_lossy().into_owned()));
    assert!(recover_queue(&root.join("queue-b.json"))
        .unwrap()
        .is_empty());
    current
        .ftps_stou_name(Path::new("/server/pane/acknowledged"))
        .unwrap();
    assert!(!current.ftps_recovery().1);
    assert!(current
        .ftps_recovery()
        .0
        .contains(&"/server/pane/acknowledged".into()));
    let before = std::fs::read(current.path()).unwrap();
    assert!(current
        .ftps_stou_name(Path::new("/server/foreign"))
        .is_err());
    assert_eq!(std::fs::read(current.path()).unwrap(), before);
    current.finish().unwrap();
    legacy.finish().unwrap();
    assert!(recover_queue(&queue).unwrap().is_empty());
}

#[test]
fn ftps_intent_recovery_verweigert_vermischte_versionen_und_symlink_index() {
    use super::*;
    let (_fixture, root) = sandbox();
    let config = RootHandle::open_nofollow(&root).unwrap();
    let queue = root.join("queue.json");
    let owner = StagingOwner {
        queue: queue.clone(),
        operation: "b".repeat(32),
    };
    let intent = RemoteTempIntent::create_ftps(
        &owner,
        &config,
        Path::new("/server/pane/target"),
        ftps_binding(),
    )
    .unwrap();
    let valid: serde_json::Value =
        serde_json::from_slice(&std::fs::read(intent.path()).unwrap()).unwrap();
    for (key, value) in [
        ("version", serde_json::json!(3)),
        ("remote", serde_json::json!(false)),
        ("candidate", serde_json::json!("/server/pane/candidate")),
    ] {
        let mut invalid = valid.clone();
        invalid[key] = value;
        std::fs::write(intent.path(), serde_json::to_vec(&invalid).unwrap()).unwrap();
        assert!(recover_queue(&queue).is_err(), "Ungültiger Vertrag: {key}");
    }
    std::fs::remove_file(intent.path()).unwrap();
    let foreign = root.join("foreign.json");
    std::fs::write(&foreign, serde_json::to_vec(&valid).unwrap()).unwrap();
    std::os::unix::fs::symlink(&foreign, intent.path()).unwrap();
    assert!(recover_queue(&queue).is_err());
    assert!(foreign.is_file());
    assert!(std::fs::symlink_metadata(intent.path())
        .unwrap()
        .file_type()
        .is_symlink());
}

#[test]
fn nachbartempindex_bindet_fensterqueue_und_bleibt_nur_nutzerlesbar() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let fixture = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(fixture.path()).unwrap();
    let config = root.join("config");
    let target = root.join("target");
    std::fs::create_dir(&config).unwrap();
    std::fs::create_dir(&target).unwrap();
    std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o755)).unwrap();
    let queue = config.join("queue-window-a.json");
    let stage = super::NeighborStaging::create(
        &super::StagingOwner {
            queue: queue.clone(),
            operation: "op-a".into(),
        },
        &target.join("Datei.txt"),
        None,
    )
    .unwrap()
    .unwrap();
    let temp = target.join(".Datei.txt.doppeldecker-tmp-own");
    stage.candidate(&temp).unwrap();
    assert_eq!(
        std::fs::metadata(stage.path()).unwrap().mode() & 0o777,
        0o600
    );
    assert!(super::recover_queue(&config.join("queue-window-b.json"))
        .unwrap()
        .is_empty());
    let recovery = super::recover_queue(&queue).unwrap();
    assert_eq!(recovery.len(), 1);
    assert_eq!(recovery[0].operation, "op-a");
    assert!(recovery[0]
        .paths
        .contains(&temp.to_string_lossy().into_owned()));
    // Abwesenheit ist nur nach echtem NotFound belegt; eine erhaltene Datei
    // darf der Indexabschluss nicht löschen.
    std::fs::write(&temp, b"erhalten").unwrap();
    assert!(stage.finish().is_err());
    assert_eq!(std::fs::read(&temp).unwrap(), b"erhalten");
    std::fs::remove_file(&temp).unwrap();
    stage.finish().unwrap();
    assert!(super::recover_queue(&queue).unwrap().is_empty());
}

#[test]
fn c2_vorbereitungsfehler_erhaelt_pruefpfad_und_fehlercode() {
    let temp = tempfile::tempdir().unwrap();
    let stage = temp.path().join("private-stage");
    std::fs::create_dir(&stage).unwrap();
    std::fs::write(stage.join("lease"), b"eigener Beleg").unwrap();
    std::fs::create_dir(stage.join("journal.next")).unwrap();
    std::fs::write(stage.join("journal.next/datenrest"), b"erhalten").unwrap();
    // Der echte Journal-Schreibfehler wird nach schon erfolgreicher Leaseanlage
    // durch denselben Vorbereitungswrapper wie im Produktionsweg geführt.
    let error = prepare_with_recovery(&stage, || {
        std::fs::write(stage.join("journal.next"), b"Journal")
    })
    .unwrap_err();
    assert_eq!(crate::error_code(&error), crate::ErrorCode::Io);
    let path = stage.to_string_lossy().into_owned();
    assert!(error.to_string().contains(&path));
    assert_eq!(crate::error::recovery_paths(&error), vec![path.clone()]);
    assert_eq!(
        std::fs::read(stage.join("journal.next/datenrest")).unwrap(),
        b"erhalten"
    );
    let error = prepare_with_recovery::<()>(&stage, || {
        Err(crate::coded_error(
            io::ErrorKind::StorageFull,
            crate::ErrorCode::StorageFull,
            "injizierter Journal-Syncfehler",
        ))
    })
    .unwrap_err();
    assert_eq!(crate::error_code(&error), crate::ErrorCode::StorageFull);
    assert_eq!(error.kind(), io::ErrorKind::StorageFull);
    assert_eq!(crate::error::recovery_paths(&error), vec![path]);
}

use super::*;
use crate::vfs::{LocalVfs, Vfs};
use std::os::unix::fs::PermissionsExt;

fn sandbox() -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(temp.path()).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    crate::local_fs::write_acl_exact(&root, None).unwrap();
    std::fs::write(root.join(".doppeldecker-test-sandbox"), b"C2").unwrap();
    (temp, root)
}

#[test]
fn staging_mit_ungeschuetztem_queueordner_bleibt_ohne_nebenwirkung() {
    let (_temp, root) = sandbox();
    let parent = root.join("ziel");
    let config = root.join("config");
    std::fs::create_dir(&parent).unwrap();
    std::fs::create_dir(&config).unwrap();
    std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o777)).unwrap();
    let vfs = LocalVfs::rooted(&root)
        .unwrap()
        .with_staging_owner(&config.join("operations-queue.json"), "op-test");
    assert!(vfs
        .staging_scope(&parent.join("neu"), Some(&root))
        .unwrap()
        .is_none());
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 3);
    assert_eq!(std::fs::read_dir(config).unwrap().count(), 0);
}

#[test]
fn staging_haelt_namen_bei_eltern_swap_und_entfernt_nur_eigenen_temp() {
    let (_temp, root) = sandbox();
    let parent = root.join("ziel");
    std::fs::create_dir(&parent).unwrap();
    let target = parent.join("fertig");
    let vfs = LocalVfs::rooted(&root).unwrap();
    let scoped = vfs.staging_scope(&target, Some(&root)).unwrap().unwrap();
    assert!(!scoped.supports_remove_if_matches());
    let candidate = scoped.staging_candidate(&target, "tmp").unwrap();
    scoped
        .open_write_new(&candidate)
        .unwrap()
        .write_all(b"eigen")
        .unwrap();
    let stage = candidate.parent().unwrap();
    let moved = root.join("verschobenes-stage");
    std::fs::rename(stage, &moved).unwrap();
    std::fs::create_dir(stage).unwrap();
    let sentinel = stage.join(candidate.file_name().unwrap());
    std::fs::write(&sentinel, b"fremd").unwrap();
    scoped.cleanup_owned_temp(&candidate).unwrap();
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"fremd");
    assert!(!moved.join(candidate.file_name().unwrap()).exists());
    let new_temp = scoped.staging_candidate(&target, "tmp").unwrap();
    scoped
        .open_write_new(&new_temp)
        .unwrap()
        .write_all(b"neu")
        .unwrap();
    std::fs::rename(&parent, root.join("gehaltenes-ziel")).unwrap();
    std::fs::create_dir(&parent).unwrap();
    let error = scoped.rename_noreplace(&new_temp, &target).unwrap_err();
    assert_eq!(crate::error_code(&error), crate::ErrorCode::PlanDrift);
    assert!(!target.exists());
    assert!(!root.join("gehaltenes-ziel/fertig").exists());
    scoped.cleanup_owned_temp(&new_temp).unwrap();
}

#[test]
fn staging_vererbt_wie_direkte_kernelanlage() {
    let (_temp, root) = sandbox();
    let parent = root.join("ziel");
    std::fs::create_dir(&parent).unwrap();
    let target = parent.join("neu");
    #[cfg(target_os = "macos")]
    let acl = Acl::Nfs4(crate::metadata::Nfs4Acl {
        entries: vec![crate::metadata::Nfs4AclEntry {
            qualifier: [0; 16],
            kind: crate::metadata::Nfs4AceKind::Allow,
            permissions: 2,
            flags: 32 | 64,
        }],
        flags: 0,
    });
    #[cfg(target_os = "linux")]
    let acl = {
        use crate::metadata::{PosixAclEntry, PosixAclTag::*};
        let entry = |tag, id, permissions| PosixAclEntry {
            tag,
            id,
            permissions,
        };
        Acl::Posix(PosixAcl {
            access: vec![],
            default: vec![
                entry(UserObject, None, 7),
                entry(User, Some(65534), 7),
                entry(GroupObject, None, 7),
                entry(Mask, None, 5),
                entry(Other, None, 0),
            ],
        })
    };
    crate::local_fs::write_acl_exact(&parent, Some(&acl)).unwrap();
    std::fs::File::create(parent.join("direkt")).unwrap();
    let vfs = LocalVfs::rooted(&root).unwrap();
    let scoped = vfs.staging_scope(&target, Some(&root)).unwrap().unwrap();
    let candidate = scoped.staging_candidate(&target, "tmp").unwrap();
    scoped.open_write_new(&candidate).unwrap();
    let direct = vfs.metadata_manifest(&parent.join("direkt")).unwrap();
    let staged = scoped.metadata_manifest(&candidate).unwrap();
    assert_eq!(
        (staged.acl, staged.mode, staged.owner),
        (direct.acl, direct.mode, direct.owner)
    );
    scoped.cleanup_owned_temp(&candidate).unwrap();
}

#[test]
fn c2_kopiert_beide_typkonflikte_mit_getrennter_erfolgsbilanz() {
    use crate::fileops::{FileOperationRequest, OverwritePolicy};
    for source_directory in [false, true] {
        let (_temp, root) = sandbox();
        let source = root.join("quelle/eintrag");
        let destination = root.join("ziel");
        std::fs::create_dir(root.join("quelle")).unwrap();
        std::fs::create_dir(&destination).unwrap();
        let target = destination.join("eintrag");
        if source_directory {
            std::fs::create_dir(&source).unwrap();
            std::fs::write(source.join("neu.txt"), b"neu").unwrap();
            std::fs::write(&target, b"alt").unwrap();
        } else {
            std::fs::write(&source, b"neu").unwrap();
            std::fs::create_dir(&target).unwrap();
            std::fs::write(target.join("alt.txt"), b"alt").unwrap();
        }
        let vfs = LocalVfs::rooted(&root).unwrap();
        let stats = crate::fileops::copy_items(
            FileOperationRequest {
                src: &vfs,
                dst: &vfs,
                items: std::slice::from_ref(&source),
                dst_dir: &destination,
                policy: OverwritePolicy::Overwrite,
                sandbox: &Some(root.clone()),
            },
            &crate::Cancel::new(),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!((stats.files, stats.bytes, stats.cancelled), (1, 3, false));
        if source_directory {
            assert_eq!(std::fs::read(target.join("neu.txt")).unwrap(), b"neu");
            assert!(stats.retained_backup_paths.is_empty());
            assert!(stats.temp_recovery_paths.is_empty());
            assert!(!std::fs::read_dir(&root).unwrap().any(|entry| entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".stage.doppeldecker-stage-")));
        } else {
            assert_eq!(std::fs::read(&target).unwrap(), b"neu");
            assert_eq!(stats.retained_backup_paths.len(), 1);
            assert_eq!(stats.temp_recovery_paths, stats.retained_backup_paths);
            assert_eq!(
                std::fs::read(Path::new(&stats.retained_backup_paths[0]).join("alt.txt")).unwrap(),
                b"alt"
            );
        }
        assert!(!vfs.supports_remove_if_matches());
    }
}

#[test]
fn c2_abbruch_entfernt_private_temps_und_behaelt_altziel() {
    use crate::fileops::{FileOperationRequest, OverwritePolicy};
    let (_temp, root) = sandbox();
    let source = root.join("quelle/eintrag");
    let destination = root.join("ziel");
    std::fs::create_dir(root.join("quelle")).unwrap();
    std::fs::create_dir(&destination).unwrap();
    std::fs::write(&source, vec![7; 256 * 1024]).unwrap();
    std::fs::write(destination.join("eintrag"), b"alt").unwrap();
    let vfs = LocalVfs::rooted(&root).unwrap();
    let cancel = crate::Cancel::new();
    let stats = crate::fileops::copy_items(
        FileOperationRequest {
            src: &vfs,
            dst: &vfs,
            items: std::slice::from_ref(&source),
            dst_dir: &destination,
            policy: OverwritePolicy::Overwrite,
            sandbox: &Some(root.clone()),
        },
        &cancel,
        &mut |progress| {
            if progress.bytes_done > 0 {
                cancel.cancel();
            }
        },
    )
    .unwrap();
    assert!(stats.cancelled);
    assert_eq!(stats.files, 0);
    assert!(stats.temp_recovery_paths.is_empty());
    assert_eq!(std::fs::read(destination.join("eintrag")).unwrap(), b"alt");
    assert!(!std::fs::read_dir(&root).unwrap().any(|entry| entry
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with(".stage.doppeldecker-stage-")));
}

#[test]
fn c2_vorbereitung_folgt_keinem_getauschten_eltern_symlink() {
    let (_temp, root) = sandbox();
    let (_outside_temp, outside) = sandbox();
    std::os::unix::fs::symlink(&outside, root.join("ziel")).unwrap();
    let before = std::fs::read_dir(&outside).unwrap().count();
    assert!(LocalVfs::new()
        .staging_scope(&root.join("ziel/datei"), None)
        .is_err());
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), before);
}

#[test]
fn c2_acl_drift_stoppt_vor_dem_temp_commit() {
    let (_temp, root) = sandbox();
    std::fs::create_dir(root.join("ziel")).unwrap();
    let target = root.join("ziel/datei");
    let vfs = LocalVfs::rooted(&root).unwrap();
    let scoped = vfs.staging_scope(&target, Some(&root)).unwrap().unwrap();
    let candidate = scoped.staging_candidate(&target, "tmp").unwrap();
    scoped
        .open_write_new(&candidate)
        .unwrap()
        .write_all(b"neu")
        .unwrap();
    std::fs::set_permissions(root.join("ziel"), std::fs::Permissions::from_mode(0o700)).unwrap();
    let error = scoped.rename_noreplace(&candidate, &target).unwrap_err();
    assert_eq!(crate::error_code(&error), crate::ErrorCode::PlanDrift);
    assert!(!target.exists());
    scoped.cleanup_owned_temp(&candidate).unwrap();
    let error = scoped.finish_staging().unwrap_err();
    assert_eq!(crate::error_code(&error), crate::ErrorCode::PlanDrift);
}

#[test]
fn c2_spaeter_eltern_swap_wird_nicht_als_erfolg_bilanziert() {
    let (_temp, root) = sandbox();
    let source = root.join("quelle/datei");
    let parent = root.join("ziel");
    std::fs::create_dir(root.join("quelle")).unwrap();
    std::fs::create_dir(&parent).unwrap();
    std::fs::write(&source, b"neu").unwrap();
    let vfs = LocalVfs::rooted(&root).unwrap();
    let moved = root.join("verschobenes-ziel");
    let mut swapped = false;
    let error = crate::fileops::copy_items(
        crate::FileOperationRequest {
            src: &vfs,
            dst: &vfs,
            items: &[source],
            dst_dir: &parent,
            policy: crate::OverwritePolicy::Overwrite,
            sandbox: &Some(root.clone()),
        },
        &crate::Cancel::new(),
        &mut |progress| {
            if progress.files_done == 1 && !swapped {
                std::fs::rename(&parent, &moved).unwrap();
                std::fs::create_dir(&parent).unwrap();
                std::fs::write(parent.join("sentinel"), b"fremd").unwrap();
                swapped = true;
            }
        },
    )
    .unwrap_err();
    assert!(swapped);
    assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
    assert_eq!(std::fs::read(parent.join("sentinel")).unwrap(), b"fremd");
    assert_eq!(std::fs::read(moved.join("datei")).unwrap(), b"neu");
    assert!(!parent.join("datei").exists());
}

#[cfg(target_os = "macos")]
#[test]
fn c2_macos_acl_matrix_entspricht_kernelanlage() {
    for flags in 0..16 {
        for kind in [
            crate::metadata::Nfs4AceKind::Allow,
            crate::metadata::Nfs4AceKind::Deny,
        ] {
            let (_temp, root) = sandbox();
            let parent = root.join("ziel");
            std::fs::create_dir(&parent).unwrap();
            let acl = Acl::Nfs4(crate::metadata::Nfs4Acl {
                entries: vec![crate::metadata::Nfs4AclEntry {
                    qualifier: [0; 16],
                    kind,
                    permissions: 2,
                    flags: flags << 5,
                }],
                flags: 0,
            });
            crate::local_fs::write_acl_exact(&parent, Some(&acl)).unwrap();
            let vfs = LocalVfs::rooted(&root).unwrap();
            let target = parent.join("datei");
            std::fs::File::create(parent.join("direkt")).unwrap();
            let scoped = vfs.staging_scope(&target, Some(&root)).unwrap().unwrap();
            let candidate = scoped.staging_candidate(&target, "tmp").unwrap();
            scoped.open_write_new(&candidate).unwrap();
            let direct = vfs.metadata_manifest(&parent.join("direkt")).unwrap();
            let staged = scoped.metadata_manifest(&candidate).unwrap();
            assert_eq!(
                (staged.acl, staged.mode, staged.owner),
                (direct.acl, direct.mode, direct.owner),
                "flags={flags}, kind={kind:?}"
            );
        }
    }
}

#[test]
fn c2_recovery_schliesst_aktive_fenster_aus_und_erhaelt_cleanup_luecken() {
    let (_temp, root) = sandbox();
    std::fs::create_dir(root.join("config")).unwrap();
    std::fs::set_permissions(root.join("config"), std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::create_dir(root.join("ziel")).unwrap();
    let queue = root.join("config/operations-queue-eigen.json");
    let owner = StagingOwner {
        queue: queue.clone(),
        operation: "eigen".into(),
    };
    let handle = RootHandle::open(&root).unwrap();
    let stage = LocalStaging::create(
        Some(&handle),
        Some(&handle),
        &root.join("ziel/datei"),
        Some(&root),
        Some(&owner),
        None,
    )
    .unwrap()
    .unwrap();
    let stage_path = stage.directory.path().to_path_buf();
    assert!(recover_queue(&queue).unwrap().is_empty());
    assert!(
        recover_queue(&root.join("config/operations-queue-anderes.json"))
            .unwrap()
            .is_empty()
    );
    stage.record("complete", &stage_path, None).unwrap();
    drop(stage);
    // Echter Zwischenzustand der abschließenden Bereinigung: Journal schon
    // entfernt, Lease noch vorhanden; anschließend auch die Lease entfernt.
    std::fs::remove_file(stage_path.join("journal.json")).unwrap();
    for remove_lease in [false, true] {
        if remove_lease {
            std::fs::remove_file(stage_path.join("lease")).unwrap();
        }
        let recovery = recover_queue(&queue).unwrap();
        assert_eq!(recovery.len(), 1);
        assert_eq!(
            recovery[0].paths,
            vec![stage_path.to_string_lossy().into_owned()]
        );
        assert!(stage_path.is_dir());
    }
}

#[test]
fn c2_crash_child() {
    let Ok(root) = std::env::var("DOPPELDECKER_C2_CRASH_ROOT") else {
        return;
    };
    let root = PathBuf::from(root);
    assert_eq!(
        std::fs::read(root.join(".doppeldecker-test-sandbox")).unwrap(),
        b"C2"
    );
    let operation = std::env::var("DOPPELDECKER_C2_CRASH_OPERATION").unwrap();
    let phase = std::env::var("DOPPELDECKER_C2_CRASH_PHASE").unwrap();
    let queue = root.join("config/operations-queue-crash.json");
    let target = root.join("ziel/eintrag");
    let vfs = LocalVfs::rooted(&root)
        .unwrap()
        .with_staging_owner(&queue, &operation);
    let scoped = vfs.staging_scope(&target, Some(&root)).unwrap().unwrap();
    let temp = scoped.staging_candidate(&target, "tmp").unwrap();
    scoped
        .open_write_new(&temp)
        .unwrap()
        .write_all(b"neu")
        .unwrap();
    scoped.sync_file(&temp).unwrap();
    if phase != "temp" {
        let backup = scoped.staging_candidate(&target, "replaced").unwrap();
        scoped.rename_noreplace(&target, &backup).unwrap();
        scoped.sync_dir(target.parent().unwrap()).unwrap();
        scoped.sync_dir(backup.parent().unwrap()).unwrap();
        if phase == "commit" {
            scoped.rename_noreplace(&temp, &target).unwrap();
            scoped.sync_file(&target).unwrap();
            scoped.sync_dir(target.parent().unwrap()).unwrap();
        }
    }
    // SAFETY: getpid liefert die PID dieses isolierten Testkindes.
    assert_eq!(unsafe { libc::kill(libc::getpid(), libc::SIGKILL) }, 0);
    loop {
        // SIGKILL wird asynchron zugestellt; keine reguläre Destruktorphase.
        // SAFETY: pause benötigt keine Zeiger und wartet im isolierten Testkind auf das Signal.
        unsafe {
            libc::pause();
        }
    }
}

#[test]
fn c2_crash_recovery_bewahrt_daten_und_bindet_die_fensterqueue_frisch() {
    use std::os::unix::process::ExitStatusExt;
    for phase in ["temp", "park", "commit"] {
        let (_temp, root) = sandbox();
        std::fs::create_dir(root.join("config")).unwrap();
        std::fs::set_permissions(root.join("config"), std::fs::Permissions::from_mode(0o700))
            .unwrap();
        std::fs::create_dir(root.join("ziel")).unwrap();
        std::fs::create_dir(root.join("ziel/eintrag")).unwrap();
        std::fs::write(root.join("ziel/eintrag/alt.txt"), b"alt").unwrap();
        let queue_path = root.join("config/operations-queue-crash.json");
        let queue = crate::OperationQueue::open(&queue_path).unwrap();
        let entry = queue
            .enqueue(crate::QueueOperation::File {
                kind: crate::FileQueueKind::Copy,
                items: vec![root.join("quelle").to_string_lossy().into_owned()],
                destination: root.join("ziel").to_string_lossy().into_owned(),
                overwrite: true,
                expected_conflicts: vec![],
                keep_both_targets: Vec::new(),
                expected_conflict_proofs: vec![],
                local_replace_best_effort_expected: Some(false),
                local_copy_new_best_effort_expected: None,
            })
            .unwrap();
        queue.claim_next().unwrap().unwrap();
        queue.mark_running(&entry.operation_id).unwrap();
        drop(queue);
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "local_staging::tests::c2_crash_child",
                "--nocapture",
            ])
            .env("DOPPELDECKER_C2_CRASH_ROOT", &root)
            .env("DOPPELDECKER_C2_CRASH_OPERATION", &entry.operation_id)
            .env("DOPPELDECKER_C2_CRASH_PHASE", phase)
            .status()
            .unwrap();
        assert_eq!(status.signal(), Some(libc::SIGKILL));
        let reopened = crate::OperationQueue::open(&queue_path).unwrap();
        let recovered = &reopened.snapshot().entries[0];
        assert_eq!(recovered.state, crate::QueueState::Interrupted);
        assert_eq!(recovered.error_code, Some(crate::ErrorCode::OutcomeUnclear));
        assert_eq!(
            recovered.temp_recovery_paths.len(),
            if phase == "park" { 2 } else { 1 }
        );
        if phase == "temp" {
            assert_eq!(
                std::fs::read(root.join("ziel/eintrag/alt.txt")).unwrap(),
                b"alt"
            );
        } else {
            let backup = recovered
                .temp_recovery_paths
                .iter()
                .find(|path| path.contains("doppeldecker-replaced"))
                .unwrap();
            assert_eq!(
                std::fs::read(Path::new(backup).join("alt.txt")).unwrap(),
                b"alt"
            );
            if phase == "park" {
                assert!(!root.join("ziel/eintrag").exists());
            } else {
                assert_eq!(std::fs::read(root.join("ziel/eintrag")).unwrap(), b"neu");
            }
        }
    }
}
fn append_partial_event(
    config: &Path,
    record: &NeighborRecord,
    phase: &str,
    length: usize,
) -> Vec<u8> {
    let data = serde_json::to_vec(&(phase, record)).unwrap();
    let tail = data[..length.min(data.len())].to_vec();
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(config.join(INTENT_EVENTS))
        .unwrap();
    file.write_all(&tail).unwrap();
    file.sync_all().unwrap();
    tail
}

#[test]
fn namespace_registry_partial_append_invalidates_permit_but_allows_fresh_independent_sync() {
    for tail_length in [1, 180, usize::MAX] {
        let area = tempfile::tempdir().unwrap();
        let root = area.path().canonicalize().unwrap();
        let source = root.join("source");
        let target = root.join("target");
        let affected = root.join("affected");
        for path in [&source, &target, &affected] {
            std::fs::create_dir(path).unwrap();
        }
        std::fs::write(source.join("file"), b"source").unwrap();
        let queue_path = root.join("config/operations-queue.json");
        let queue = crate::OperationQueue::open(&queue_path).unwrap();
        let (owner, _, _) = queue.ftps_owner(None).unwrap();
        let neighbor = NeighborStaging::create(&owner, &affected.join("file"), None)
            .unwrap()
            .unwrap();
        let prepare = |queue: &crate::OperationQueue| {
            crate::prepare_local_sync_run_for_queue(
                queue,
                &source,
                &target,
                crate::SyncOptions::default(),
                None,
            )
        };
        let prepared = prepare(&queue).unwrap();
        let permitted = prepare(&queue).unwrap().confirm(true).unwrap();
        let record = neighbor.record.lock().unwrap().clone();
        let tail =
            append_partial_event(queue_path.parent().unwrap(), &record, "finish", tail_length);
        let fresh =
            prepare(&queue).expect("Frischer unabhängiger Sync bleibt nach Tail-Recovery möglich");
        assert_eq!(
            crate::error_code(&prepared.confirm(true).err().unwrap()),
            crate::ErrorCode::PlanDrift
        );
        let error = permitted
            .execute(&crate::Cancel::new(), &mut |_| {})
            .unwrap_err();
        assert_eq!(crate::error_code(&error), crate::ErrorCode::PlanDrift);
        assert!(!target.join("file").exists());
        fresh
            .confirm(true)
            .unwrap()
            .execute(&crate::Cancel::new(), &mut |_| {})
            .unwrap();
        assert_eq!(std::fs::read(target.join("file")).unwrap(), b"source");
        // Auch nach bewusstem Abschluss und Entfernung des normalen Index
        // bleibt die beim Teilwrite unklare Wirkung erhalten.
        neighbor.finish().unwrap();
        let binding = crate::EndpointBinding::local(
            &crate::Vfs::root_identity(&crate::LocalVfs::rooted(&affected).unwrap(), &affected)
                .unwrap(),
        )
        .unwrap();
        let view =
            namespace_staging_view(queue_path.parent().unwrap(), &[(&binding, None, &affected)])
                .unwrap();
        assert!(view.candidates.iter().any(|candidate| candidate.unknown));
        let bytes = std::fs::read(queue_path.parent().unwrap().join(INTENT_EVENTS)).unwrap();
        assert!(bytes.ends_with(b"\n"));
        let events = bytes
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_slice::<serde_json::Value>(line).unwrap())
            .collect::<Vec<_>>();
        assert!(events
            .iter()
            .any(|event| event.get("interrupted_tail") == Some(&serde_json::json!(tail))));
        drop(neighbor);
        drop(queue);
        let reopened = crate::OperationQueue::open(&queue_path).unwrap();
        prepare(&reopened).unwrap();
    }
}

#[test]
fn namespace_registry_recovery_keeps_corruption_and_orphaned_tails_fail_closed() {
    for (tail, keep_index) in [
        (b"[not-json".as_slice(), true),
        (b"[\"foreign\",".as_slice(), true),
        (b"invalid\n".as_slice(), true),
        (b"[".as_slice(), false),
    ] {
        let area = tempfile::tempdir().unwrap();
        let root = area.path().canonicalize().unwrap();
        let queue = crate::OperationQueue::open(root.join("config/operations-queue.json")).unwrap();
        let (owner, _, _) = queue.ftps_owner(None).unwrap();
        let neighbor = NeighborStaging::create(&owner, &root.join("file"), None)
            .unwrap()
            .unwrap();
        let config = owner.queue.parent().unwrap();
        if !keep_index {
            std::fs::remove_file(neighbor.path()).unwrap();
        }
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(config.join(INTENT_EVENTS))
            .unwrap();
        file.write_all(tail).unwrap();
        file.sync_all().unwrap();
        let original = std::fs::read(config.join(INTENT_EVENTS)).unwrap();
        let error = namespace_staging_view(config, &[]).err().unwrap();
        if !keep_index {
            assert!(
                crate::error::recovery_paths(&error).iter().any(|path| {
                    Path::new(path)
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .contains("doppeldecker-repair-")
                        && Path::new(path).is_file()
                }),
                "Erhaltener privater Reparaturtemp muss als konkreter Recoverypfad sichtbar sein"
            );
        }
        assert_eq!(std::fs::read(config.join(INTENT_EVENTS)).unwrap(), original);
        let held = RootHandle::open_nofollow(config).unwrap();
        let _lock = lock_intent_events(&held).unwrap();
        assert!(
            append_intent_event_locked(&held, &neighbor.record.lock().unwrap(), "finish").is_err(),
            "Auch der Writer darf Korruption nicht überkleben"
        );
        assert_eq!(std::fs::read(config.join(INTENT_EVENTS)).unwrap(), original);
    }
}

#[test]
fn namespace_registry_tail_repair_preserves_a_streamed_history_byte_for_byte() {
    let area = tempfile::tempdir().unwrap();
    let root = area.path().canonicalize().unwrap();
    let queue = crate::OperationQueue::open(root.join("config/operations-queue.json")).unwrap();
    let (owner, _, _) = queue.ftps_owner(None).unwrap();
    let config = owner.queue.parent().unwrap();
    let neighbor = NeighborStaging::create(&owner, &root.join("file"), None)
        .unwrap()
        .unwrap();
    let record = neighbor.record.lock().unwrap().clone();
    let journal = config.join(INTENT_EVENTS);
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&journal)
        .unwrap();
    let mut historical = record.clone();
    for index in 0..4096 {
        historical.owner.operation = format!("historical-{index}");
        serde_json::to_writer(&mut file, &("neighbor", &historical)).unwrap();
        file.write_all(b"\n").unwrap();
    }
    file.sync_all().unwrap();
    let prefix = std::fs::read(&journal).unwrap();
    assert!(prefix.len() > RECOVERY_EVENT_LIMIT);
    let tail = append_partial_event(config, &record, "finish", 1);
    namespace_staging_view(config, &[]).unwrap();
    let repaired = std::fs::read(&journal).unwrap();
    assert_eq!(&repaired[..prefix.len()], prefix);
    assert!(repaired.ends_with(b"\n"));
    assert!(repaired[prefix.len()..].split(|byte| *byte == b'\n').filter(|line| !line.is_empty()).any(|line| {
        matches!(decode_intent_event(line).unwrap(), IntentEvent::Recovery { interrupted_tail } if interrupted_tail == tail)
    }));
}

#[test]
fn namespace_registry_initial_index_and_event_keep_the_recovery_lock_together() {
    for remote in [false, true] {
        let area = tempfile::tempdir().unwrap();
        let root = area.path().canonicalize().unwrap();
        let affected = root.join("affected");
        let independent = root.join("independent");
        std::fs::create_dir(&affected).unwrap();
        std::fs::create_dir(&independent).unwrap();
        let queue = crate::OperationQueue::open(root.join("config/operations-queue.json")).unwrap();
        let (old_owner, _, _) = queue.ftps_owner(None).unwrap();
        let config = old_owner.queue.parent().unwrap().to_path_buf();
        let old = NeighborStaging::create(&old_owner, &affected.join("file"), None)
            .unwrap()
            .unwrap();
        let old_record = old.record.lock().unwrap().clone();
        let new_owner = StagingOwner {
            queue: config.join("operations-queue-window-b.json"),
            operation: "new-independent".into(),
        };
        let expected_owner = new_owner.clone();
        let (checked_send, checked_receive) = std::sync::mpsc::channel();
        let (continue_send, continue_receive) = std::sync::mpsc::channel();
        let target = independent.join("file");
        let constructor = std::thread::spawn(move || -> Box<dyn FnOnce() + Send> {
            AFTER_INITIAL_INTENT_REGISTRY_CHECK.with(|hook| {
                *hook.borrow_mut() = Some(Box::new(move || {
                    checked_send.send(()).unwrap();
                    continue_receive.recv().unwrap();
                }));
            });
            if remote {
                let intent = RemoteTempIntent::create(
                    &new_owner,
                    &target,
                    &target.with_file_name(".partial"),
                )
                .unwrap();
                Box::new(move || intent.finish().unwrap())
            } else {
                let intent = NeighborStaging::create(&new_owner, &target, None)
                    .unwrap()
                    .unwrap();
                Box::new(move || intent.finish().unwrap())
            }
        });
        checked_receive
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        let (attempt_send, attempt_receive) = std::sync::mpsc::channel();
        let (finished_send, finished_receive) = std::sync::mpsc::channel();
        let writer_config = config.clone();
        let competitor = std::thread::spawn(move || {
            let held = RootHandle::open_nofollow(&writer_config).unwrap();
            let lock =
                crate::local_fs::open_read_beneath(&held, &writer_config.join(INTENT_EVENTS_LOCK))
                    .unwrap();
            let blocked = match rustix::fs::flock(
                &lock,
                rustix::fs::FlockOperation::NonBlockingLockExclusive,
            ) {
                Ok(()) => false,
                Err(error) if error == rustix::io::Errno::WOULDBLOCK => true,
                Err(error) => panic!("Unerwarteter Lockfehler: {error}"),
            };
            if blocked {
                attempt_send.send(true).unwrap();
                // Der Konstruktor hat die Sperre gehalten. Sein unabhängiger
                // Intent wird zuerst sauber abgeschlossen; danach darf der
                // konkurrierende alte Owner den echten Teilwrite hinterlassen.
                finished_receive.recv().unwrap();
                rustix::fs::flock(&lock, rustix::fs::FlockOperation::LockExclusive).unwrap();
                append_partial_event(&writer_config, &old_record, "finish", 1);
            } else {
                // Regression: Der Teilwrite liegt zwischen sauberer erster
                // Prüfung und neuer Indexanlage. Der neue Owner darf dadurch
                // niemals rückwirkend zum unklaren alten Owner werden.
                append_partial_event(&writer_config, &old_record, "finish", 1);
                attempt_send.send(false).unwrap();
            }
        });
        let blocked = attempt_receive
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        continue_send.send(()).unwrap();
        constructor.join().unwrap()();
        if blocked {
            finished_send.send(()).unwrap();
        }
        competitor.join().unwrap();
        namespace_staging_view(&config, &[]).unwrap();
        let events = std::fs::read(config.join(INTENT_EVENTS)).unwrap();
        for line in events
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
        {
            if let IntentEvent::Record((phase, record)) = decode_intent_event(line).unwrap() {
                assert!(
                    !(phase == "interrupted" && record.owner == expected_owner),
                    "Neuer unabhängiger Owner darf nicht als alter Teilwrite markiert werden"
                );
            }
        }
        assert!(
            blocked,
            "Initiale Tailprüfung, Indexanlage und Startevent benötigen dieselbe gehaltene Sperre"
        );
    }
}

#[test]
fn namespace_registry_writer_recovery_and_parallel_windows_share_stable_lock() {
    let area = tempfile::tempdir().unwrap();
    let root = area.path().canonicalize().unwrap();
    let affected = root.join("affected");
    let independent = root.join("independent");
    std::fs::create_dir(&affected).unwrap();
    std::fs::create_dir(&independent).unwrap();
    let queue = crate::OperationQueue::open(root.join("config/operations-queue.json")).unwrap();
    let (owner, _, _) = queue.ftps_owner(None).unwrap();
    let config = owner.queue.parent().unwrap().to_path_buf();
    let crashed = NeighborStaging::create(&owner, &affected.join("file"), None)
        .unwrap()
        .unwrap();
    append_partial_event(&config, &crashed.record.lock().unwrap(), "finish", 1);
    drop(crashed);
    // Der Writer muss vor seinem ersten neuen Index reparieren: Der neue
    // unabhängige Owner kann nicht Urheber eines älteren Teilwrites sein.
    let other = StagingOwner {
        queue: config.join("operations-queue-window-b.json"),
        operation: "b".repeat(32),
    };
    let new = NeighborStaging::create(&other, &independent.join("file"), None)
        .unwrap()
        .unwrap();
    new.finish().unwrap();
    let binding = crate::EndpointBinding::local(
        &crate::Vfs::root_identity(
            &crate::LocalVfs::rooted(&independent).unwrap(),
            &independent,
        )
        .unwrap(),
    )
    .unwrap();
    let before = namespace_staging_view(&config, &[(&binding, None, &independent)])
        .unwrap()
        .epoch;
    std::thread::scope(|scope| {
        for window in 0..2 {
            let config = &config;
            let independent = &independent;
            scope.spawn(move || {
                let owner = StagingOwner {
                    queue: config.join(format!("operations-queue-window-{window}.json")),
                    operation: format!("window-{window}"),
                };
                for _ in 0..12 {
                    let intent = NeighborStaging::create(&owner, &independent.join("file"), None)
                        .unwrap()
                        .unwrap();
                    intent.finish().unwrap();
                }
            });
        }
        for _ in 0..24 {
            namespace_staging_view(&config, &[(&binding, None, &independent)]).unwrap();
        }
    });
    let after = namespace_staging_view(&config, &[(&binding, None, &independent)]).unwrap();
    assert!(after.candidates.is_empty());
    assert_ne!(
        before, after.epoch,
        "Start/End-ABA bleibt auch nach Tail-Recovery sichtbar"
    );
    for line in std::fs::read(config.join(INTENT_EVENTS))
        .unwrap()
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
    {
        serde_json::from_slice::<IntentEvent>(line).unwrap();
    }
}

#[test]
fn namespace_registry_interrupted_remote_update_blocks_whole_bound_root_and_own_owner() {
    let area = tempfile::tempdir().unwrap();
    let root = area.path().canonicalize().unwrap();
    let queue = crate::OperationQueue::open(root.join("config/operations-queue.json")).unwrap();
    let (owner, _, held) = queue.ftps_owner(None).unwrap();
    let mut original = ftps_binding();
    original.stou_name_unknown = false;
    original.phase = "probe".into();
    let intent = RemoteTempIntent::create_ftps(
        &owner,
        &held,
        Path::new("/server/pane/target"),
        original.clone(),
    )
    .unwrap();
    let mut update = intent.record.lock().unwrap().clone();
    update.ftps.as_mut().unwrap().stou_name_unknown = true;
    update.ftps.as_mut().unwrap().phase = "stou".into();
    update
        .ftps
        .as_mut()
        .unwrap()
        .paths
        .push("/server/pane/subdir/new-unknown".into());
    // save() schreibt das Updateereignis vor dem neuen Index. Bei Abbruch
    // enthält der erhaltene Index weder STOU-Phase noch neuen Servernamen.
    append_partial_event(held.path(), &update, "update", 1);
    let mut nested = original.roots[0].clone();
    nested.server.canonical_root = "/server/pane/subdir".into();
    nested.server.features_digest = [9; 32];
    nested.virtual_root = "/".into();
    let nested = crate::RootIdentity::Ftps(nested);
    let binding = crate::EndpointBinding::remote(&nested, original.account_digest).unwrap();
    let view = namespace_staging_view_excluding_both(
        held.path(),
        &[(&binding, Some(&nested), Path::new("/"))],
        Some(&owner),
    )
    .unwrap();
    assert!(
        view.candidates.iter().any(|candidate| candidate.unknown),
        "Auch bisher nicht im Index genannter Unterordner und eigener Owner bleiben unklar"
    );
    let mut other = original.roots[0].clone();
    other.virtual_root = "/independent".into();
    let other = crate::RootIdentity::Ftps(other);
    let other_binding = crate::EndpointBinding::remote(&other, original.account_digest).unwrap();
    assert!(namespace_staging_view(
        held.path(),
        &[(&other_binding, Some(&other), Path::new("/independent"))]
    )
    .unwrap()
    .candidates
    .is_empty());
    let other_account = crate::EndpointBinding::remote(&nested, [8; 32]).unwrap();
    assert!(namespace_staging_view(
        held.path(),
        &[(&other_account, Some(&nested), Path::new("/"))]
    )
    .unwrap()
    .candidates
    .is_empty());
}

#[test]
fn namespace_registry_binds_other_owners_active_leases_and_aba_without_global_block() {
    let area = ::tempfile::Builder::new()
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .tempdir()
        .unwrap();
    let config = &area.path().canonicalize().unwrap();
    let owner = StagingOwner {
        queue: config.join("operations-queue-window-b.json"),
        operation: "b".repeat(32),
    };
    let identity = |port| {
        crate::RootIdentity::Sftp(crate::remote::SftpRootIdentity {
            server: crate::remote::SftpServerIdentity {
                host: "server".into(),
                port,
                host_key: crate::SftpHostKeyPin {
                    algorithm: "ssh-ed25519".into(),
                    sha256: [8; 32],
                },
                canonical_root: "/vault".into(),
                sftp_version: 3,
                extensions_digest: [5; 32],
            },
            virtual_root: "/pane".into(),
            session_generation: 1,
        })
    };
    let identity_a = identity(22);
    let identity_b = identity(23);
    let binding = crate::EndpointBinding::remote(&identity_a, [2; 32]).unwrap();
    let other = crate::EndpointBinding::remote(&identity_b, [2; 32]).unwrap();
    let scopes = [(&binding, Some(&identity_a), Path::new("/pane"))];
    let before = namespace_staging_view(config, &scopes).unwrap();
    let unrelated_before =
        namespace_staging_view(config, &[(&other, Some(&identity_b), Path::new("/pane"))])
            .unwrap()
            .epoch;
    let intent = RemoteTempIntent::create_bound_with_root(
        &owner,
        Path::new("/pane/file"),
        Path::new("/pane/.partial"),
        &identity_a,
        [2; 32],
    )
    .unwrap();
    let active = namespace_staging_view(config, &scopes).unwrap();
    assert_eq!(active.candidates.len(), 1);
    assert!(
        active.candidates[0].active,
        "Aktive Lease sperrt auch vor sichtbarer Remoteanlage"
    );
    assert!(
        namespace_staging_view(config, &[(&other, Some(&identity_b), Path::new("/pane"))])
            .unwrap()
            .candidates
            .is_empty()
    );
    assert_eq!(
        namespace_staging_view(config, &[(&other, Some(&identity_b), Path::new("/pane"))])
            .unwrap()
            .epoch,
        unrelated_before
    );
    let mut independent = identity_a.clone();
    if let crate::RootIdentity::Sftp(value) = &mut independent {
        value.virtual_root = "/independent".into();
    }
    let independent_binding = crate::EndpointBinding::remote(&independent, [2; 32]).unwrap();
    assert!(namespace_staging_view(
        config,
        &[(
            &independent_binding,
            Some(&independent),
            Path::new("/independent")
        )]
    )
    .unwrap()
    .candidates
    .is_empty());
    intent.finish().unwrap();
    drop(intent);
    let after = namespace_staging_view(config, &scopes).unwrap();
    assert!(before.candidates.is_empty() && after.candidates.is_empty());
    assert_ne!(
        before.epoch, after.epoch,
        "Vollständiges Start/End-ABA muss einen laufenden Scan entwerten"
    );
}

#[test]
fn namespace_registry_keeps_crashed_intent_and_events_across_capability_changes() {
    let area = ::tempfile::Builder::new()
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .tempdir()
        .unwrap();
    let config = area.path().canonicalize().unwrap();
    let owner = StagingOwner {
        queue: config.join("operations-queue-window-b.json"),
        operation: "b".repeat(32),
    };
    let old = crate::RootIdentity::Sftp(crate::remote::SftpRootIdentity {
        server: crate::remote::SftpServerIdentity {
            host: "server".into(),
            port: 22,
            host_key: crate::SftpHostKeyPin {
                algorithm: "ssh-ed25519".into(),
                sha256: [8; 32],
            },
            canonical_root: "/vault".into(),
            sftp_version: 3,
            extensions_digest: [5; 32],
        },
        virtual_root: "/pane".into(),
        session_generation: 1,
    });
    let mut fresh = old.clone();
    if let crate::RootIdentity::Sftp(value) = &mut fresh {
        value.server.extensions_digest = [6; 32];
    }
    let binding = crate::EndpointBinding::remote(&fresh, [2; 32]).unwrap();
    let scopes = [(&binding, Some(&fresh), Path::new("/pane"))];
    let before = namespace_staging_view(&config, &scopes).unwrap().epoch;
    let intent = RemoteTempIntent::create_bound_with_root(
        &owner,
        Path::new("/pane/file"),
        Path::new("/pane/.partial"),
        &old,
        [2; 32],
    )
    .unwrap();
    drop(intent);
    let crashed = namespace_staging_view(&config, &scopes).unwrap();
    assert_eq!(crashed.candidates.len(), 1);
    assert_eq!(
        crashed.candidates[0].object,
        StagingObject::Path("/pane/.partial".into())
    );
    assert!(!crashed.candidates[0].active);
    assert_ne!(before, crashed.epoch);
    // Selbst nach bewusstem Entfernen nur des internen Index bleibt das
    // bereits persistierte Start-Ereignis gegenüber dem ersten Scan relevant.
    let index = std::fs::read_dir(&config)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .ends_with(".recovery.json")
        })
        .unwrap();
    std::fs::remove_file(index).unwrap();
    let events_only = namespace_staging_view(&config, &scopes).unwrap();
    assert!(events_only.candidates.is_empty());
    assert_ne!(before, events_only.epoch);
}

#[test]
fn namespace_registry_keeps_other_local_neighbor_out_of_forward_roots() {
    let area = ::tempfile::Builder::new()
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .tempdir()
        .unwrap();
    let root = area.path().canonicalize().unwrap();
    let config = root.join("config");
    let data = root.join("data");
    std::fs::create_dir(&config).unwrap();
    std::fs::create_dir(&data).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o700)).unwrap();
    let owner = StagingOwner {
        queue: config.join("operations-queue-other.json"),
        operation: "c".repeat(32),
    };
    let neighbor = NeighborStaging::create(&owner, &data.join("file"), None)
        .unwrap()
        .unwrap();
    neighbor.candidate(&data.join(".partial")).unwrap();
    let vfs = crate::LocalVfs::rooted(&data).unwrap();
    let binding =
        crate::EndpointBinding::local(&crate::Vfs::root_identity(&vfs, &data).unwrap()).unwrap();
    let view = namespace_staging_view(&config, &[(&binding, None, data.as_path())]).unwrap();
    assert!(view.candidates.iter().any(|candidate| candidate.object
        == StagingObject::Path(data.join(".partial"))
        && candidate.active));
    assert!(!view
        .candidates
        .iter()
        .any(|candidate| candidate.object.base_path().starts_with(&config)));
    drop(neighbor);
    let view = namespace_staging_view(&config, &[(&binding, None, data.as_path())]).unwrap();
    assert!(view.candidates.iter().all(|candidate| !candidate.active));
}
#[test]
fn namespace_registry_maps_nested_profile_roots_of_the_same_account() {
    let area = ::tempfile::Builder::new()
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .tempdir()
        .unwrap();
    let config = area.path().canonicalize().unwrap();
    let owner = StagingOwner {
        queue: config.join("operations-queue-alias.json"),
        operation: "d".repeat(32),
    };
    let identity = |canonical: &str, virtual_root: &str| {
        crate::RootIdentity::Sftp(crate::remote::SftpRootIdentity {
            server: crate::remote::SftpServerIdentity {
                host: "same-server".into(),
                port: 22,
                host_key: crate::SftpHostKeyPin {
                    algorithm: "ssh-ed25519".into(),
                    sha256: [8; 32],
                },
                canonical_root: canonical.into(),
                sftp_version: 3,
                extensions_digest: [5; 32],
            },
            virtual_root: virtual_root.into(),
            session_generation: 1,
        })
    };
    let source = identity("/vault", "/pane");
    let target = identity("/vault/pane", "/");
    let independent = identity("/vault/other", "/");
    let target_binding = crate::EndpointBinding::remote(&target, [2; 32]).unwrap();
    let independent_binding = crate::EndpointBinding::remote(&independent, [2; 32]).unwrap();
    let intent = RemoteTempIntent::create_bound_with_root(
        &owner,
        Path::new("/pane/file"),
        Path::new("/pane/.partial"),
        &source,
        [2; 32],
    )
    .unwrap();
    let view = namespace_staging_view(&config, &[(&target_binding, Some(&target), Path::new("/"))])
        .unwrap();
    assert_eq!(view.candidates.len(), 1);
    assert_eq!(
        view.candidates[0].object,
        StagingObject::Path("/.partial".into())
    );
    assert!(view.candidates[0].active);
    assert!(namespace_staging_view(
        &config,
        &[(&independent_binding, Some(&independent), Path::new("/"))]
    )
    .unwrap()
    .candidates
    .is_empty());
    intent.finish().unwrap();
}
#[test]
fn namespace_private_stage_inside_pair_blocks_active_and_crashed_forward() {
    let area = tempfile::tempdir().unwrap();
    let root = area.path().canonicalize().unwrap();
    let left = root.join("left");
    let right = root.join("right");
    let independent = root.join("independent");
    for path in [&left, &right, &independent] {
        std::fs::create_dir(path).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    for name in ["a", "b", "c"] {
        std::fs::write(left.join(name), name).unwrap();
        std::fs::write(right.join(name), name).unwrap();
    }
    let queue =
        crate::OperationQueue::open(root.join("config/operations-queue-other.json")).unwrap();
    let (owner, _, _) = queue.ftps_owner(None).unwrap();
    let held = RootHandle::open_nofollow(&left).unwrap();
    let stage = LocalStaging::create(
        Some(&held),
        None,
        &left.join("download"),
        None,
        Some(&owner),
        None,
    )
    .unwrap()
    .unwrap();
    let candidate = stage.candidate(&left.join("download"), "copy").unwrap();
    std::fs::write(&candidate, b"real partial data").unwrap();
    let stage_path = stage.directory.path().to_path_buf();
    assert!(stage_path.starts_with(&left));
    let (forward_owner, _, _) = queue.ftps_owner(None).unwrap();
    let baseline = root.join("baseline.json");
    let pair = crate::PairId::generate().unwrap();
    let prepare = |local: &Path, baseline: &Path| {
        crate::bidirectional::forward::prepare_forward_bidirectional_owned(
            pair,
            crate::ProviderEndpoint::local(local).unwrap(),
            crate::ProviderEndpoint::test_sftp_local(&right).unwrap(),
            baseline,
            &[],
            false,
            None,
            &crate::Cancel::new(),
            Some(crate::remote_real_mode::InteractiveFileOwner {
                staging: forward_owner.clone(),
                profiles: Vec::new(),
            }),
        )
    };
    let error = prepare(&left, &baseline)
        .err()
        .expect("Aktiver privater Stagebaum muss frischen Forward vor Planung sperren");
    assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
    assert!(!baseline.exists());
    for (source, target, mode) in [
        (&left, &right, crate::SyncMode::AddOnly),
        (&right, &left, crate::SyncMode::Mirror),
    ] {
        let error = crate::prepare_content_sync_for_queue(
            &queue,
            crate::ProviderEndpoint::local(source).unwrap(),
            crate::ProviderEndpoint::local(target).unwrap(),
            crate::SyncOptions {
                mode,
                compare: crate::Compare::ContentHash,
                ..crate::SyncOptions::default()
            },
            &crate::Cancel::new(),
        )
        .err()
        .expect("Einseitiger Sync darf Stage weder übernehmen noch Mirror-entfernen");
        assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
        assert!(stage_path.exists());
    }

    let unrelated = prepare(&independent, &root.join("independent-baseline.json"))
        .expect("Nicht betroffener lokaler Root bleibt nutzbar");
    unrelated.discard().unwrap();
    drop(stage);
    let error = prepare(&left, &baseline)
        .err()
        .expect("Abgestürzter nichtleerer Stagebaum bleibt gesperrt");
    assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
    std::fs::rename(&stage_path, root.join("user-reviewed-stage")).unwrap();
    let prepared = prepare(&left, &baseline).unwrap();
    let digest = prepared.preview().digest;
    prepared
        .confirm_effects(digest, true)
        .unwrap()
        .execute(&crate::Cancel::new(), &mut |_| {})
        .unwrap();
    let store = crate::BaselineStore::open(&baseline).unwrap();
    let mut paths = store
        .load()
        .unwrap()
        .unwrap()
        .entries
        .into_iter()
        .map(|record| record.path.display_lossy())
        .collect::<Vec<_>>();
    paths.sort();
    assert_eq!(paths, ["a", "b", "c"]);
}
#[test]
fn remote_directory_intents_guard_nested_roots_and_rebound_profile_roots() {
    let area = ::tempfile::Builder::new()
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .tempdir()
        .unwrap();
    let config = RootHandle::open_nofollow(&area.path().canonicalize().unwrap()).unwrap();
    let owner = StagingOwner {
        queue: config.path().join("queue.json"),
        operation: "c".repeat(32),
    };
    let identity = crate::RootIdentity::Sftp(crate::remote::SftpRootIdentity {
        server: crate::remote::SftpServerIdentity {
            host: "server".into(),
            port: 22,
            host_key: crate::SftpHostKeyPin {
                algorithm: "ssh-ed25519".into(),
                sha256: [8; 32],
            },
            canonical_root: "/vault".into(),
            sftp_version: 3,
            extensions_digest: [5; 32],
        },
        virtual_root: "/pane".into(),
        session_generation: 1,
    });
    let intent = RemoteTempIntent::create_bound_with_root(
        &owner,
        Path::new("/pane/dir"),
        Path::new("/pane/.temp"),
        &identity,
        [2; 32],
    )
    .unwrap();
    let check = |path: &str, rebound: bool, expected: bool| {
        let mut nested = identity.clone();
        let crate::RootIdentity::Sftp(value) = &mut nested else {
            unreachable!()
        };
        if rebound {
            value.server.canonical_root = format!("/vault{path}");
            value.virtual_root = "/".into();
        } else {
            value.virtual_root = path.into();
        }
        let root = if rebound {
            Path::new("/")
        } else {
            Path::new(path)
        };
        let binding = crate::EndpointBinding::remote(&nested, [2; 32]).unwrap();
        let view = namespace_staging_view(
            config.path(),
            &[
                (&binding, Some(&nested), root),
                (&binding, Some(&nested), root),
            ],
        )
        .unwrap();
        assert_eq!(
            !view.candidates.is_empty(),
            expected,
            "{path}, rebound={rebound}"
        );
        if expected {
            assert_eq!(view.candidates.len(), 2);
            assert!(view.candidates.iter().all(|candidate| candidate.unknown));
        }
        let other_account = crate::EndpointBinding::remote(&nested, [3; 32]).unwrap();
        assert!(
            namespace_staging_view(config.path(), &[(&other_account, Some(&nested), root)])
                .unwrap()
                .candidates
                .is_empty()
        );
    };
    for rebound in [false, true] {
        check("/pane/.temp/inside", rebound, true);
        check("/pane/independent", rebound, false);
    }
    intent.rename_cycle_pending().unwrap();
    for rebound in [false, true] {
        check("/pane/dir/inside", rebound, true);
    }
    drop(intent);
    acknowledge_rename_cycle_intents_after_review(&owner, &config, Path::new("/pane/.temp"))
        .unwrap();
    for rebound in [false, true] {
        check("/pane/.temp/inside", rebound, true);
        check("/pane/dir/inside", rebound, false);
    }
}
