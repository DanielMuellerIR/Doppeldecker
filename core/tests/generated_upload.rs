//! Erzeugte ZIP-Quellen bleiben über Queue-Neustart und Konfliktpause unverändert.
#[path = "support/webdav_namespace.rs"]
mod server;
use doppeldecker_core::archive_pack::{prepare_archive_pack, ArchivePackOptions};
use doppeldecker_core::generated_source::{GeneratedSourceReference, GeneratedSourceStore};
use doppeldecker_core::{
    BidirectionalQueueEndpoint, Cancel, ErrorCode, KeychainSecretReference, LocalQueueExecution,
    OperationQueue, QueueExecutionResult, QueueState, SecretResolver, SecretString,
};
use std::os::unix::fs::PermissionsExt;
use std::{
    fs, io,
    path::PathBuf,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};

struct CountingSecrets(Arc<AtomicUsize>);
impl SecretResolver for CountingSecrets {
    fn resolve(&self, _: &KeychainSecretReference) -> io::Result<SecretString> {
        self.0.fetch_add(1, Ordering::SeqCst);
        SecretString::new("wertlos".into())
    }
}
fn fixture() -> (
    tempfile::TempDir,
    OperationQueue,
    GeneratedSourceReference,
    PathBuf,
    Vec<u8>,
) {
    let area = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let root = area.path().canonicalize().unwrap();
    let source = root.join("source");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("original"), b"Urspruenglicher Inhalt").unwrap();
    let queue = OperationQueue::open(root.join("config/queue.json")).unwrap();
    let store = GeneratedSourceStore::for_queue(&queue).unwrap();
    let workspace = store.begin().unwrap();
    let generated = prepare_archive_pack(
        &source,
        &[source.join("original")],
        workspace.path(),
        "result.zip",
        ArchivePackOptions::default(),
        None,
        &Cancel::new(),
    )
    .unwrap()
    .execute_generated(None, &mut |_| {})
    .unwrap();
    let path = workspace.path().join("result.zip");
    let bytes = fs::read(&path).unwrap();
    let reference = workspace.seal_archive(generated, &Cancel::new()).unwrap();
    (area, queue, reference, path, bytes)
}
fn target(server: &server::Server) -> BidirectionalQueueEndpoint {
    BidirectionalQueueEndpoint::WebDav {
        connection: Box::new(server.config.clone()),
        root: "/pane".into(),
    }
}
fn inactive_target() -> BidirectionalQueueEndpoint {
    BidirectionalQueueEndpoint::WebDav {
        connection: Box::new(doppeldecker_core::WebDavConnectionConfig {
            origin: "https://fixture.invalid".into(),
            username: "fixture".into(),
            requested_root: "/pane".into(),
            certificate: doppeldecker_core::FtpsCertificatePin { sha256: [4; 32] },
            certificate_policy: doppeldecker_core::FtpsCertificatePolicy::WebPkiAndPin,
            password_reference: KeychainSecretReference::new("fixture", "fixture").unwrap(),
        }),
        root: "/pane".into(),
    }
}
fn execute(queue: &OperationQueue, calls: &Arc<AtomicUsize>) -> io::Result<QueueExecutionResult> {
    doppeldecker_core::execute_provider_file_queue_entry(
        queue,
        queue.claim_next().unwrap().unwrap(),
        &LocalQueueExecution {
            sandbox: None,
            sync_quarantine: None,
            max_delete_entries: 100,
            max_delete_fraction: 0.25,
        },
        Arc::new(CountingSecrets(calls.clone())),
        &Cancel::new(),
        &mut |_| {},
    )
}

fn remote_edit_operation(
    staged: &std::path::Path,
    target: BidirectionalQueueEndpoint,
) -> doppeldecker_core::QueueOperation {
    doppeldecker_core::QueueOperation::ProviderFile {
        kind: doppeldecker_core::FileQueueKind::Copy,
        source: Box::new(BidirectionalQueueEndpoint::Local {
            root: staged.parent().unwrap().to_string_lossy().into_owned(),
        }),
        destination: target.root().to_owned(),
        target: Box::new(target),
        items: vec![staged.to_string_lossy().into_owned()],
        overwrite: false,
        expected_conflicts: Vec::new(),
        expected_conflict_proofs: Vec::new(),
        source_tree_expected: None,
        keep_both_targets: Vec::new(),
        best_effort_commit_expected: None,
        local_copy_new_best_effort_expected: None,
        copy_new_best_effort_expected: Some(true),
        replace_best_effort_expected: Some(false),
        remove_source_best_effort_expected: None,
    }
}

#[test]
fn remote_edit_upload_keeps_prepared_bytes_across_restart_and_cleans_on_success() {
    let server = server::Server::new();
    let area = tempfile::tempdir().unwrap();
    let root = area.path().canonicalize().unwrap();
    let edit = root.join("Editor.html");
    let journal = root.join("config/queue.json");
    fs::write(&edit, b"Bestaetigte Fassung").unwrap();
    let queue = OperationQueue::open(&journal).unwrap();
    let cancel = Cancel::new();
    let upload = queue
        .prepare_remote_edit_upload(&edit, "Seite.html", 0o644, &cancel, |path| {
            remote_edit_operation(path, target(&server))
        })
        .unwrap();
    assert!(queue.snapshot().entries.is_empty());
    let (entry, copy) = upload.enqueue(Vec::new(), &cancel).unwrap();
    assert_eq!(
        copy.path.metadata().unwrap().permissions().mode() & 0o777,
        0o644
    );
    assert_eq!(
        entry.generated_source.unwrap().kind,
        doppeldecker_core::generated_source::GeneratedSourceKind::RemoteEdit
    );
    fs::write(&edit, b"Spaeterer Editorstand").unwrap();
    drop(queue);

    let queue = OperationQueue::open(&journal).unwrap();
    assert_eq!(queue.snapshot().entries[0].operation_id, entry.operation_id);
    let calls = Arc::new(AtomicUsize::new(0));
    let pending = execute(&queue, &calls).unwrap();
    assert!(
        matches!(pending, QueueExecutionResult::AwaitingConfirmation { .. }),
        "{pending:?}"
    );
    let attention = queue.snapshot().entries[0].attention.clone().unwrap();
    assert!(matches!(
        attention,
        doppeldecker_core::QueueAttention::BestEffortCommitDowngrade { .. }
    ));
    queue
        .approve_attention_effects(&entry.operation_id, &attention, true)
        .unwrap();
    let result = execute(&queue, &calls).unwrap();
    assert!(
        matches!(result, QueueExecutionResult::File(_)),
        "{result:?}"
    );
    assert_eq!(
        fs::read(server.root.path().join("pane/Seite.html")).unwrap(),
        b"Bestaetigte Fassung"
    );
    assert_eq!(fs::read(&edit).unwrap(), b"Spaeterer Editorstand");
    assert!(!copy.path.exists());
}

#[test]
fn remote_edit_conflict_cannot_replace_the_changed_original() {
    let server = server::Server::new();
    server.state.lock().unwrap().allow_file_overwrite = true;
    let original = server.root.path().join("pane/Seite.html");
    fs::write(&original, b"Vor der Bearbeitung").unwrap();
    let area = tempfile::tempdir().unwrap();
    let root = area.path().canonicalize().unwrap();
    let edit = root.join("Editor.html");
    fs::write(&edit, b"Bearbeitete Fassung").unwrap();
    let queue = OperationQueue::open(root.join("config/queue.json")).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let remote = doppeldecker_core::webdav::WebDavVfs::connect(
        server.config.clone(),
        Arc::new(CountingSecrets(calls.clone())),
    )
    .unwrap();
    let conflicts = vec!["/pane/Seite.html".to_owned()];
    let proofs =
        doppeldecker_core::fileops::capture_file_conflict_proofs(&remote, &conflicts).unwrap();
    let cancel = Cancel::new();
    let upload = queue
        .prepare_remote_edit_upload(&edit, "Seite.html", 0o600, &cancel, |path| {
            let mut operation = remote_edit_operation(path, target(&server));
            let doppeldecker_core::QueueOperation::ProviderFile {
                overwrite,
                expected_conflicts,
                expected_conflict_proofs,
                replace_best_effort_expected,
                ..
            } = &mut operation
            else {
                unreachable!()
            };
            *overwrite = true;
            *expected_conflicts = conflicts;
            *expected_conflict_proofs = proofs;
            *replace_best_effort_expected = Some(true);
            operation
        })
        .unwrap();
    let (entry, copy) = upload.enqueue(Vec::new(), &cancel).unwrap();
    fs::write(&original, b"Fremde spaetere Fassung").unwrap();

    let result = execute(&queue, &calls).unwrap();
    assert!(matches!(
        result,
        QueueExecutionResult::AwaitingConfirmation { .. }
    ));
    let waiting = queue.snapshot().entries.remove(0);
    let attention = waiting.attention.as_ref().unwrap();
    assert!(matches!(
        attention,
        doppeldecker_core::QueueAttention::ConflictsChanged { .. }
    ));
    assert!(queue
        .prepare_generated_upload(&entry.operation_id, &cancel)
        .is_err());
    assert!(queue
        .resume_generated_upload(&waiting, waiting.operation.clone(), Vec::new(), &cancel)
        .is_err());
    assert!(queue
        .approve_attention_effects(&entry.operation_id, attention, true)
        .is_err());
    assert_eq!(queue.snapshot().entries[0], waiting);
    assert_eq!(fs::read(&original).unwrap(), b"Fremde spaetere Fassung");
    assert_eq!(fs::read(&copy.path).unwrap(), b"Bearbeitete Fassung");
    queue.discard_attention(&entry.operation_id).unwrap();
    assert_eq!(queue.snapshot().entries[0].state, QueueState::Cancelled);
}

#[test]
fn remote_edit_upload_cleans_abandoned_and_cancelled_preparations() {
    let area = tempfile::tempdir().unwrap();
    let root = area.path().canonicalize().unwrap();
    let edit = root.join("Editor.html");
    fs::write(&edit, b"Editorstand").unwrap();
    let queue = OperationQueue::open(root.join("config/queue.json")).unwrap();
    for action in [
        "discard",
        "drop",
        "before_stage",
        "after_seal",
        "cancel",
        "remove",
        "invalid_intent",
    ] {
        let cancel = Cancel::new();
        if action == "before_stage" {
            cancel.cancel();
        }
        let upload =
            queue.prepare_remote_edit_upload(&edit, "Seite.html", 0o600, &cancel, |path| {
                let mut operation = remote_edit_operation(path, inactive_target());
                if action == "after_seal" {
                    cancel.cancel();
                }
                if action == "invalid_intent" {
                    if let doppeldecker_core::QueueOperation::ProviderFile { kind, .. } =
                        &mut operation
                    {
                        *kind = doppeldecker_core::FileQueueKind::Move;
                    }
                }
                operation
            });
        match action {
            "discard" => upload.unwrap().discard().unwrap(),
            "drop" => drop(upload.unwrap()),
            "cancel" => {
                cancel.cancel();
                let error = upload.unwrap().enqueue(Vec::new(), &cancel).err().unwrap();
                assert_eq!(
                    doppeldecker_core::error_code(&error),
                    ErrorCode::Interrupted
                );
                assert!(doppeldecker_core::error::recovery_paths(&error).is_empty());
            }
            "remove" => {
                let (entry, _) = upload.unwrap().enqueue(Vec::new(), &cancel).unwrap();
                queue.remove_pending(&entry.operation_id).unwrap();
            }
            "before_stage" | "after_seal" => {
                let error = upload.err().expect("Vorbereitung wurde abgebrochen");
                assert_eq!(
                    doppeldecker_core::error_code(&error),
                    ErrorCode::Interrupted
                );
                assert!(doppeldecker_core::error::recovery_paths(&error).is_empty());
            }
            "invalid_intent" => assert!(upload.is_err()),
            _ => unreachable!(),
        }
        assert!(queue.snapshot().entries.is_empty());
        assert_eq!(
            fs::read_dir(root.join("config/generated-sources"))
                .unwrap()
                .count(),
            0
        );
        assert_eq!(fs::read(&edit).unwrap(), b"Editorstand");
    }
}

#[test]
fn remote_edit_cancel_reports_the_workspace_when_cleanup_cannot_prove_ownership() {
    let area = tempfile::tempdir().unwrap();
    let root = area.path().canonicalize().unwrap();
    let edit = root.join("Editor.html");
    fs::write(&edit, b"Editorstand").unwrap();
    let queue = OperationQueue::open(root.join("config/queue.json")).unwrap();
    let cancel = Cancel::new();
    let mut staged = PathBuf::new();
    let upload = queue
        .prepare_remote_edit_upload(&edit, "Seite.html", 0o600, &cancel, |path| {
            staged = path.to_path_buf();
            remote_edit_operation(path, inactive_target())
        })
        .unwrap();
    fs::write(&staged, b"andere Fassung").unwrap();
    cancel.cancel();

    let error = upload.enqueue(Vec::new(), &cancel).err().unwrap();
    let workspace = staged.parent().unwrap().parent().unwrap();
    assert_eq!(
        doppeldecker_core::error_code(&error),
        ErrorCode::Interrupted
    );
    assert_eq!(
        doppeldecker_core::error::recovery_paths(&error),
        vec![workspace.to_string_lossy().into_owned()]
    );
    assert_eq!(fs::read(&staged).unwrap(), b"andere Fassung");
    assert!(queue.snapshot().entries.is_empty());
}

#[test]
fn remote_edit_requires_current_journal_and_cannot_be_retried_after_cancel() {
    let area = tempfile::tempdir().unwrap();
    let root = area.path().canonicalize().unwrap();
    let edit = root.join("Editor.html");
    let journal = root.join("config/queue.json");
    fs::write(&edit, b"Editorstand").unwrap();
    let queue = OperationQueue::open(&journal).unwrap();
    let cancel = Cancel::new();
    let (entry, _) = queue
        .prepare_remote_edit_upload(&edit, "Seite.html", 0o600, &cancel, |path| {
            remote_edit_operation(path, inactive_target())
        })
        .unwrap()
        .enqueue(Vec::new(), &cancel)
        .unwrap();
    let claimed = queue.claim_next().unwrap().unwrap();
    assert_eq!(claimed.operation_id, entry.operation_id);
    queue.mark_running(&entry.operation_id).unwrap();
    queue
        .cancel(&entry.operation_id, Default::default())
        .unwrap();
    let error = queue.retry(&entry.operation_id).unwrap_err();
    assert_eq!(
        doppeldecker_core::error_code(&error),
        ErrorCode::ReplanRequired
    );
    assert_eq!(queue.snapshot().entries[0].state, QueueState::Cancelled);
    assert_eq!(
        queue.snapshot().version,
        doppeldecker_core::QUEUE_JOURNAL_VERSION
    );
    drop(queue);
    drop(OperationQueue::open(&journal).unwrap());

    let mut old: serde_json::Value = serde_json::from_slice(&fs::read(&journal).unwrap()).unwrap();
    old["version"] = serde_json::json!(46);
    fs::write(&journal, serde_json::to_vec(&old).unwrap()).unwrap();
    let error = OperationQueue::open(&journal).err().unwrap();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
}

#[test]
fn remote_edit_running_and_legacy_interrupted_recover_to_outcome_unclear_and_unblock_queue() {
    let area = tempfile::tempdir().unwrap();
    let root = area.path().canonicalize().unwrap();
    let edit = root.join("Editor.html");
    let journal = root.join("config/queue.json");
    fs::write(&edit, b"Editorstand").unwrap();
    let cancel = Cancel::new();

    // 1. Prozessende während `Running` mit `overwrite: true` (ohne `!overwrite`-Zweig).
    let queue = OperationQueue::open(&journal).unwrap();
    let (entry, copy) = queue
        .prepare_remote_edit_upload(&edit, "Seite.html", 0o600, &cancel, |path| {
            let mut operation = remote_edit_operation(path, inactive_target());
            if let doppeldecker_core::QueueOperation::ProviderFile { overwrite, .. } =
                &mut operation
            {
                *overwrite = true;
            }
            operation
        })
        .unwrap()
        .enqueue(Vec::new(), &cancel)
        .unwrap();
    let (second, _) = queue
        .prepare_remote_edit_upload(&edit, "Zweite.html", 0o600, &cancel, |path| {
            remote_edit_operation(path, inactive_target())
        })
        .unwrap()
        .enqueue(Vec::new(), &cancel)
        .unwrap();
    let claimed = queue.claim_next().unwrap().unwrap();
    assert_eq!(claimed.operation_id, entry.operation_id);
    queue.mark_running(&entry.operation_id).unwrap();
    drop(queue);

    let queue = OperationQueue::open(&journal).unwrap();
    let recovered = &queue.snapshot().entries[0];
    assert_eq!(recovered.state, QueueState::Interrupted);
    assert_eq!(recovered.error_code, Some(ErrorCode::OutcomeUnclear));
    assert!(queue.claim_next().unwrap().is_none());
    assert_eq!(
        doppeldecker_core::error_code(&queue.retry(&entry.operation_id).unwrap_err()),
        ErrorCode::OutcomeUnclear
    );
    assert!(queue.close_failed_remote_edit(&entry.operation_id).is_err());
    assert!(queue.discard_replan_required(&entry.operation_id).is_err());
    queue
        .acknowledge_unclear_outcome(&entry.operation_id, true)
        .unwrap();
    assert_eq!(queue.snapshot().entries[0].state, QueueState::Cancelled);
    assert_eq!(fs::read(&copy.path).unwrap(), b"Editorstand");
    let next = queue.claim_next().unwrap().unwrap();
    assert_eq!(next.operation_id, second.operation_id);
    drop(queue);

    // 2. Bereits persistierter Altstand (`Interrupted` + `ErrorCode::Interrupted`) wird beim Öffnen
    // konservativ auf `OutcomeUnclear` gehoben und damit manuell schließbar.
    let mut raw: serde_json::Value = serde_json::from_slice(&fs::read(&journal).unwrap()).unwrap();
    raw["entries"][0]["state"] = serde_json::json!("Interrupted");
    raw["entries"][0]["error_code"] = serde_json::json!("interrupted");
    fs::write(&journal, serde_json::to_vec(&raw).unwrap()).unwrap();

    let queue = OperationQueue::open(&journal).unwrap();
    let recovered = &queue.snapshot().entries[0];
    assert_eq!(recovered.state, QueueState::Interrupted);
    assert_eq!(recovered.error_code, Some(ErrorCode::OutcomeUnclear));
    queue
        .acknowledge_unclear_outcome(&entry.operation_id, true)
        .unwrap();
    assert_eq!(queue.snapshot().entries[0].state, QueueState::Cancelled);
}

#[test]
fn remote_edit_validating_interrupt_and_failed_close_without_blocking_or_losing_copy() {
    let area = tempfile::tempdir().unwrap();
    let root = area.path().canonicalize().unwrap();
    let edit = root.join("Editor.html");
    let journal = root.join("config/queue.json");
    fs::write(&edit, b"Editorstand").unwrap();
    let cancel = Cancel::new();

    // 1. Prozessende während `Validating` (vor `mark_running`): keine Mutation, Queue bleibt frei.
    let queue = OperationQueue::open(&journal).unwrap();
    let (entry, copy) = queue
        .prepare_remote_edit_upload(&edit, "Seite.html", 0o600, &cancel, |path| {
            remote_edit_operation(path, inactive_target())
        })
        .unwrap()
        .enqueue(Vec::new(), &cancel)
        .unwrap();
    let (second, second_copy) = queue
        .prepare_remote_edit_upload(&edit, "Zweite.html", 0o600, &cancel, |path| {
            remote_edit_operation(path, inactive_target())
        })
        .unwrap()
        .enqueue(Vec::new(), &cancel)
        .unwrap();
    assert_eq!(
        queue.claim_next().unwrap().unwrap().operation_id,
        entry.operation_id
    );
    drop(queue);

    let queue = OperationQueue::open(&journal).unwrap();
    let recovered = &queue.snapshot().entries[0];
    assert_eq!(recovered.state, QueueState::Failed);
    assert_eq!(recovered.error_code, Some(ErrorCode::ReplanRequired));
    assert!(queue.discard_replan_required(&entry.operation_id).is_err());

    // Nachfolgender Eintrag ist sofort claimbar.
    let claimed_second = queue.claim_next().unwrap().unwrap();
    assert_eq!(claimed_second.operation_id, second.operation_id);

    queue.close_failed_remote_edit(&entry.operation_id).unwrap();
    let closed = &queue.snapshot().entries[0];
    assert_eq!(closed.state, QueueState::Cancelled);
    assert!(closed
        .error
        .as_deref()
        .unwrap()
        .contains("ohne Wiederholung geschlossen"));
    assert_eq!(fs::read(&copy.path).unwrap(), b"Editorstand");

    // 2. Regulär fehlgeschlagener RemoteEdit (`Failed` ohne `OutcomeUnclear`) lässt sich schließen.
    let io_error = io::Error::new(io::ErrorKind::ConnectionReset, "Verbindung getrennt");
    queue
        .fail_coded(&second.operation_id, Default::default(), &io_error)
        .unwrap();
    queue
        .close_failed_remote_edit(&second.operation_id)
        .unwrap();
    assert_eq!(queue.snapshot().entries[1].state, QueueState::Cancelled);
    assert_eq!(fs::read(&second_copy.path).unwrap(), b"Editorstand");

    // 3. `Failed` mit `OutcomeUnclear` bleibt für `close_failed_remote_edit` gesperrt.
    let (third, _) = queue
        .prepare_remote_edit_upload(&edit, "Dritte.html", 0o600, &cancel, |path| {
            remote_edit_operation(path, inactive_target())
        })
        .unwrap()
        .enqueue(Vec::new(), &cancel)
        .unwrap();
    assert_eq!(
        queue.claim_next().unwrap().unwrap().operation_id,
        third.operation_id
    );
    let unclear = doppeldecker_core::coded_error(
        io::ErrorKind::Other,
        ErrorCode::OutcomeUnclear,
        "Unklarer Ausgang",
    );
    queue
        .fail_coded(&third.operation_id, Default::default(), &unclear)
        .unwrap();
    assert!(queue.close_failed_remote_edit(&third.operation_id).is_err());
    queue
        .acknowledge_unclear_outcome(&third.operation_id, true)
        .unwrap();
    assert_eq!(queue.snapshot().entries[2].state, QueueState::Cancelled);

    // 4. `Failed` mit offenen `temp_recovery_paths` (auch ohne `OutcomeUnclear`) verlangt
    // manuelle Prüfbestätigung statt einfachem Schließen.
    let (fourth, _) = queue
        .prepare_remote_edit_upload(&edit, "Vierte.html", 0o600, &cancel, |path| {
            remote_edit_operation(path, inactive_target())
        })
        .unwrap()
        .enqueue(Vec::new(), &cancel)
        .unwrap();
    assert_eq!(
        queue.claim_next().unwrap().unwrap().operation_id,
        fourth.operation_id
    );
    queue
        .fail_file_coded(
            &fourth.operation_id,
            Default::default(),
            &io_error,
            &["/documents/.doppeldecker-tmp-vierte".to_owned()],
        )
        .unwrap();
    assert!(queue
        .close_failed_remote_edit(&fourth.operation_id)
        .is_err());
    assert!(queue
        .acknowledge_unclear_outcome(&fourth.operation_id, false)
        .is_err());
    queue
        .acknowledge_unclear_outcome(&fourth.operation_id, true)
        .unwrap();
    assert_eq!(queue.snapshot().entries[3].state, QueueState::Cancelled);
}

#[test]
fn generated_cleanup_restart_keeps_exact_claim_visible_and_blocks_retry() {
    for completed in [false, true] {
        for partial in [false, true] {
            let server = server::Server::new();
            let (area, queue, reference, path, bytes) = fixture();
            let entry = queue
                .enqueue_generated_upload(
                    reference.clone(),
                    target(&server),
                    vec![],
                    &Cancel::new(),
                )
                .unwrap();
            let workspace = path.parent().unwrap().parent().unwrap();
            if completed {
                // Ein aktiver Leser hält den ersten Completed-Cleanup auf.
                let store = GeneratedSourceStore::for_queue(&queue).unwrap();
                let reader = store.resolve(&reference, &Cancel::new()).unwrap();
                execute(&queue, &Arc::new(AtomicUsize::new(0))).unwrap();
                assert!(queue.snapshot().entries[0]
                    .temp_recovery_paths
                    .contains(&workspace.join("content").to_string_lossy().into_owned()));
                drop(reader);
            }
            let claim = workspace.parent().unwrap().join(format!(
                ".cleanup-{}-{}",
                blake3::hash(b"queue.json").to_hex(),
                workspace.file_name().unwrap().to_str().unwrap()
            ));
            fs::rename(workspace, &claim).unwrap();
            if partial {
                fs::remove_file(claim.join("content/result.zip")).unwrap();
                fs::remove_dir(claim.join("content")).unwrap();
                fs::remove_file(claim.join("manifest.json")).unwrap();
                fs::remove_file(claim.join("queue-owner.json")).unwrap();
                fs::write(claim.join("foreign"), b"Pruefrest").unwrap();
            }
            drop(queue);
            let queue = OperationQueue::open(area.path().join("config/queue.json")).unwrap();
            let recovered = &queue.snapshot().entries[0];
            assert_eq!(recovered.operation_id, entry.operation_id);
            assert_eq!(
                recovered.state,
                if completed {
                    QueueState::Completed
                } else {
                    QueueState::Failed
                }
            );
            assert!(recovered
                .temp_recovery_paths
                .contains(&claim.to_string_lossy().into_owned()));
            assert!(!recovered
                .temp_recovery_paths
                .contains(&workspace.join("content").to_string_lossy().into_owned()));
            assert_eq!(
                queue.generated_source_path(&entry.operation_id).unwrap(),
                claim
            );
            assert!(queue.retry(&entry.operation_id).is_err());
            assert!(queue.claim_next().unwrap().is_none());
            let store = GeneratedSourceStore::for_queue(&queue).unwrap();
            let error = store.resolve(&reference, &Cancel::new()).err().unwrap();
            assert!(
                error.kind() == io::ErrorKind::NotFound || error.kind() == io::ErrorKind::Other
            );
            if partial {
                assert_eq!(fs::read(claim.join("foreign")).unwrap(), b"Pruefrest");
            } else {
                assert_eq!(fs::read(claim.join("content/result.zip")).unwrap(), bytes);
            }
            if !completed {
                queue
                    .acknowledge_unclear_outcome(&entry.operation_id, true)
                    .unwrap();
                drop(store);
                drop(queue);
                let queue = OperationQueue::open(area.path().join("config/queue.json")).unwrap();
                assert_eq!(queue.snapshot().entries[0].state, QueueState::Cancelled);
                assert!(claim.exists());
            } else {
                drop(store);
                drop(queue);
                fs::remove_dir_all(&claim).unwrap();
                let queue = OperationQueue::open(area.path().join("config/queue.json")).unwrap();
                assert!(queue.snapshot().entries[0].temp_recovery_paths.is_empty());
                assert_eq!(queue.snapshot().entries[0].state, QueueState::Completed);
            }
        }
    }
}

#[test]
fn generated_remove_failure_keeps_queue_entry_until_cleanup_succeeds() {
    let server = server::Server::new();
    let (area, queue, reference, path, bytes) = fixture();
    let entry = queue
        .enqueue_generated_upload(reference, target(&server), vec![], &Cancel::new())
        .unwrap();
    let foreign = path.parent().unwrap().parent().unwrap().join("foreign");
    fs::write(&foreign, b"Erhalten").unwrap();
    assert!(queue.remove_pending(&entry.operation_id).is_err());
    assert_eq!(queue.snapshot().entries.len(), 1);
    drop(queue);
    let queue = OperationQueue::open(area.path().join("config/queue.json")).unwrap();
    assert_eq!(queue.snapshot().entries[0].operation_id, entry.operation_id);
    assert_eq!(fs::read(&path).unwrap(), bytes);
    fs::remove_file(&foreign).unwrap();
    queue.remove_pending(&entry.operation_id).unwrap();
    assert!(queue.snapshot().entries.is_empty());
    assert!(!path.parent().unwrap().exists());
}

#[test]
fn generated_zip_upload_uses_exact_bytes_after_queue_restart() {
    let server = server::Server::new();
    let (area, queue, reference, _path, bytes) = fixture();
    let entry = queue
        .enqueue_generated_upload(reference.clone(), target(&server), vec![], &Cancel::new())
        .unwrap();
    assert_eq!(entry.generated_source.as_ref(), Some(&reference));
    fs::write(
        area.path().join("source/original"),
        b"Spaetere Originalfassung",
    )
    .unwrap();
    drop(queue);
    let queue = OperationQueue::open(area.path().join("config/queue.json")).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    assert!(matches!(
        execute(&queue, &calls).unwrap(),
        QueueExecutionResult::AwaitingConfirmation { .. }
    ));
    let attention = queue.snapshot().entries[0].attention.clone().unwrap();
    assert!(matches!(
        attention,
        doppeldecker_core::QueueAttention::BestEffortCommitDowngrade { .. }
    ));
    queue
        .approve_attention_effects(&entry.operation_id, &attention, true)
        .unwrap();
    let result = execute(&queue, &calls).unwrap();
    let QueueExecutionResult::File(stats) = result else {
        panic!("{result:?}")
    };
    assert_eq!(stats.files, 1);
    assert_eq!(stats.bytes, bytes.len() as u64);
    assert_eq!(queue.snapshot().entries[0].state, QueueState::Completed);
    assert_eq!(
        fs::read(server.root.path().join("pane/result.zip")).unwrap(),
        bytes
    );
    assert!(calls.load(Ordering::SeqCst) > 0);
}
#[test]
fn changed_generated_zip_is_rejected_before_credentials_or_provider_requests() {
    for change in ["bytes", "missing"] {
        let server = server::Server::new();
        let (area, queue, reference, path, mut bytes) = fixture();
        let entry = queue
            .enqueue_generated_upload(reference, target(&server), vec![], &Cancel::new())
            .unwrap();
        if change == "bytes" {
            let mtime = fs::metadata(&path).unwrap().modified().unwrap();
            bytes[0] ^= 1;
            fs::write(&path, bytes).unwrap();
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_times(fs::FileTimes::new().set_modified(mtime))
                .unwrap();
        } else {
            fs::remove_file(&path).unwrap();
        }
        drop(queue);
        let queue = OperationQueue::open(area.path().join("config/queue.json")).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let error = execute(&queue, &calls).unwrap_err();
        assert!(
            matches!(
                doppeldecker_core::error_code(&error),
                ErrorCode::PlanDrift | ErrorCode::NotFound
            ),
            "{error}"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert!(server.state.lock().unwrap().requests.is_empty());
        assert!(!server.root.path().join("pane/result.zip").exists());
        queue.retry(&entry.operation_id).unwrap();
        assert!(execute(&queue, &calls).is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert!(server.state.lock().unwrap().requests.is_empty());
    }
}
#[test]
fn generated_source_marker_cannot_be_ignored_by_old_or_edited_journals() {
    let server = server::Server::new();
    let (area, queue, reference, _path, _) = fixture();
    queue
        .enqueue_generated_upload(reference, target(&server), vec![], &Cancel::new())
        .unwrap();
    let journal = area.path().join("config/queue.json");
    drop(queue);
    let original: serde_json::Value = serde_json::from_slice(&fs::read(&journal).unwrap()).unwrap();
    for mutation in ["old_version", "missing_marker", "changed_root", "move"] {
        let mut data = original.clone();
        match mutation {
            "old_version" => data["version"] = serde_json::json!(38),
            "missing_marker" => {
                data["entries"][0]
                    .as_object_mut()
                    .unwrap()
                    .remove("generated_source");
            }
            "changed_root" => {
                data["entries"][0]["operation"]["source"]["root"] =
                    serde_json::json!(area.path().join("source").to_str().unwrap())
            }
            "move" => data["entries"][0]["operation"]["kind"] = serde_json::json!("Move"),
            _ => unreachable!(),
        }
        let path = area
            .path()
            .join("config")
            .join(format!("invalid-{mutation}.json"));
        fs::write(&path, serde_json::to_vec(&data).unwrap()).unwrap();
        let error = match OperationQueue::open(path) {
            Ok(_) => panic!("{mutation} akzeptiert"),
            Err(error) => error,
        };
        assert_eq!(
            error.kind(),
            io::ErrorKind::InvalidData,
            "{mutation}: {error}"
        );
    }
    assert!(server.state.lock().unwrap().requests.is_empty());
}

#[test]
fn class_confirmation_after_restart_does_not_release_changed_generated_bytes() {
    let server = server::Server::new();
    let (area, queue, reference, path, mut bytes) = fixture();
    let entry = queue
        .enqueue_generated_upload(reference.clone(), target(&server), vec![], &Cancel::new())
        .unwrap();
    drop(queue);
    let queue = OperationQueue::open(area.path().join("config/queue.json")).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    assert!(matches!(
        execute(&queue, &calls).unwrap(),
        QueueExecutionResult::AwaitingConfirmation { .. }
    ));
    let attention = queue.snapshot().entries[0].attention.clone().unwrap();
    assert!(matches!(
        attention,
        doppeldecker_core::QueueAttention::BestEffortCommitDowngrade { .. }
    ));
    let mtime = fs::metadata(&path).unwrap().modified().unwrap();
    bytes[0] ^= 1;
    fs::write(&path, bytes).unwrap();
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(mtime))
        .unwrap();
    queue
        .approve_attention_effects(&entry.operation_id, &attention, true)
        .unwrap();
    assert_eq!(
        queue.snapshot().entries[0].generated_source.as_ref(),
        Some(&reference)
    );
    server.state.lock().unwrap().requests.clear();
    calls.store(0, Ordering::SeqCst);
    assert!(execute(&queue, &calls).is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(server.state.lock().unwrap().requests.is_empty());
    assert!(!server.root.path().join("pane/result.zip").exists());
}

#[test]
fn conflict_pause_reuses_the_same_generated_archive_after_the_target_is_freed() {
    let server = server::Server::new();
    let (area, queue, reference, path, bytes) = fixture();
    let target_path = server.root.path().join("pane/result.zip");
    fs::write(&target_path, b"Vorhandenes Archiv").unwrap();
    let entry = queue
        .enqueue_generated_upload(reference.clone(), target(&server), vec![], &Cancel::new())
        .unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    assert!(matches!(
        execute(&queue, &calls).unwrap(),
        QueueExecutionResult::AwaitingConfirmation { .. }
    ));
    let attention = queue.snapshot().entries[0].attention.clone().unwrap();
    assert!(matches!(
        attention,
        doppeldecker_core::QueueAttention::ConflictsChanged { .. }
    ));
    assert_eq!(fs::read(&target_path).unwrap(), b"Vorhandenes Archiv");
    fs::write(
        area.path().join("source/original"),
        b"Original nach Konfliktpause geaendert",
    )
    .unwrap();
    let saved = server.root.path().join("saved-old.zip");
    fs::rename(&target_path, &saved).unwrap();
    queue
        .approve_attention_effects(&entry.operation_id, &attention, true)
        .unwrap();
    assert!(matches!(
        execute(&queue, &calls).unwrap(),
        QueueExecutionResult::AwaitingConfirmation { .. }
    ));
    let fresh = queue.snapshot().entries[0].attention.clone().unwrap();
    assert!(
        matches!(&fresh,doppeldecker_core::QueueAttention::ConflictsChanged {current_conflicts,..} if current_conflicts.is_empty())
    );
    queue
        .approve_attention_effects(&entry.operation_id, &fresh, true)
        .unwrap();
    let result = execute(&queue, &calls).unwrap();
    assert!(
        matches!(result, QueueExecutionResult::File(_)),
        "{result:?}"
    );
    assert_eq!(fs::read(&target_path).unwrap(), bytes);
    assert!(!path.parent().unwrap().exists());
    assert_eq!(fs::read(&saved).unwrap(), b"Vorhandenes Archiv");
    assert_eq!(
        queue.snapshot().entries[0].generated_source.as_ref(),
        Some(&reference)
    );
}

#[test]
fn unclear_generated_upload_keeps_its_source_and_has_no_blind_retry() {
    let server = server::Server::new();
    let (_area, queue, reference, path, bytes) = fixture();
    queue
        .enqueue_generated_upload(reference.clone(), target(&server), vec![], &Cancel::new())
        .unwrap();
    server.state.lock().unwrap().fault = server::Fault::LostAfterPut;
    let calls = Arc::new(AtomicUsize::new(0));
    let error = execute(&queue, &calls).unwrap_err();
    assert_eq!(
        doppeldecker_core::error_code(&error),
        ErrorCode::OutcomeUnclear,
        "{error}"
    );
    let snapshot = queue.snapshot();
    let entry = &snapshot.entries[0];
    assert_eq!(entry.error_code, Some(ErrorCode::OutcomeUnclear));
    assert_eq!(entry.generated_source.as_ref(), Some(&reference));
    assert!(queue.retry(&entry.operation_id).is_err());
    assert_eq!(fs::read(&path).unwrap(), bytes);
    let state = server.state.lock().unwrap();
    assert_eq!(
        state
            .requests
            .iter()
            .filter(|(method, _)| method == "PUT")
            .count(),
        1
    );
    assert_eq!(
        state
            .requests
            .iter()
            .filter(|(method, _)| method == "MOVE")
            .count(),
        0
    );
}

#[test]
fn prepared_overwrite_keeps_the_generated_binding_through_conflict_confirmation() {
    let server = server::Server::new();
    let (_area, queue, reference, path, bytes) = fixture();
    fs::write(server.root.path().join("pane/result.zip"), b"Vorher").unwrap();
    server.state.lock().unwrap().allow_file_overwrite = true;
    let initial = queue
        .enqueue_generated_upload(reference.clone(), target(&server), vec![], &Cancel::new())
        .unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    assert!(matches!(
        execute(&queue, &calls).unwrap(),
        QueueExecutionResult::AwaitingConfirmation { .. }
    ));
    let prepared = queue
        .prepare_generated_upload(&initial.operation_id, &Cancel::new())
        .unwrap();
    let mut operation = prepared.entry.operation.clone();
    let doppeldecker_core::QueueOperation::ProviderFile {
        overwrite,
        replace_best_effort_expected,
        ..
    } = &mut operation
    else {
        unreachable!()
    };
    *overwrite = true;
    *replace_best_effort_expected = Some(true);
    let entry = queue
        .resume_generated_upload(&prepared.entry, operation, vec![], &Cancel::new())
        .unwrap();
    drop(prepared);
    assert!(matches!(
        execute(&queue, &calls).unwrap(),
        QueueExecutionResult::AwaitingConfirmation { .. }
    ));
    let attention = queue.snapshot().entries[0].attention.clone().unwrap();
    assert!(
        matches!(&attention,doppeldecker_core::QueueAttention::ConflictsChanged {current_conflict_proofs,..} if current_conflict_proofs.len()==1)
    );
    queue
        .approve_attention_effects(&entry.operation_id, &attention, true)
        .unwrap();
    let result = execute(&queue, &calls).unwrap();
    let QueueExecutionResult::File(stats) = result else {
        panic!("{result:?}")
    };
    assert_eq!(stats.files, 1);
    assert!(stats.target_replace_best_effort);
    assert_eq!(
        fs::read(server.root.path().join("pane/result.zip")).unwrap(),
        bytes
    );
    assert!(!path.parent().unwrap().exists());
    assert_eq!(
        queue.snapshot().entries[0].generated_source.as_ref(),
        Some(&reference)
    );
}

#[test]
fn prepared_generated_upload_cannot_change_the_source_or_become_a_move() {
    let server = server::Server::new();
    let (_area, queue, reference, path, _) = fixture();
    let initial = queue
        .enqueue_generated_upload(reference.clone(), target(&server), vec![], &Cancel::new())
        .unwrap();
    for mutation in ["move", "source", "selection"] {
        let mut operation = initial.operation.clone();
        let doppeldecker_core::QueueOperation::ProviderFile {
            kind,
            source,
            items,
            ..
        } = &mut operation
        else {
            unreachable!()
        };
        match mutation {
            "move" => *kind = doppeldecker_core::FileQueueKind::Move,
            "source" => {
                **source = BidirectionalQueueEndpoint::Local {
                    root: path
                        .parent()
                        .unwrap()
                        .parent()
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                }
            }
            "selection" => {
                items[0] = path
                    .with_file_name("other.zip")
                    .to_string_lossy()
                    .into_owned()
            }
            _ => unreachable!(),
        }
        assert!(
            queue
                .enqueue_generated_upload_operation(
                    reference.clone(),
                    operation,
                    vec![],
                    &Cancel::new()
                )
                .is_err(),
            "{mutation}"
        );
        let saved = queue.snapshot().entries;
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].operation_id, initial.operation_id);
        GeneratedSourceStore::for_queue(&queue)
            .unwrap()
            .resolve(&reference, &Cancel::new())
            .unwrap();
    }
    assert!(server.state.lock().unwrap().requests.is_empty());
}

#[test]
fn generated_extraction_uploads_all_entry_or_subtree_without_reopening_the_zip() {
    use doppeldecker_core::archive_extract::{ArchiveExtractRequest, ArchiveExtractSelection};
    use doppeldecker_core::archive_read::{ArchiveRead, CatalogBudget};
    for scope in ["all", "entry", "subtree"] {
        let server = server::Server::new();
        let (area, queue, _unused, _path, _) = fixture();
        let source = area.path().canonicalize().unwrap().join("source");
        fs::create_dir_all(source.join("tree/empty")).unwrap();
        fs::write(source.join("tree/leaf"), b"Blatt").unwrap();
        fs::write(source.join("other"), b"Anderes").unwrap();
        let archives = source.parent().unwrap().join("archives");
        fs::create_dir(&archives).unwrap();
        prepare_archive_pack(
            &source,
            &[source.join("tree"), source.join("other")],
            &archives,
            "input.zip",
            ArchivePackOptions::default(),
            None,
            &Cancel::new(),
        )
        .unwrap()
        .execute(None, &mut |_| {})
        .unwrap();
        let selection = match scope {
            "all" => ArchiveExtractSelection::All,
            "subtree" => ArchiveExtractSelection::Subtree {
                prefix: "tree".into(),
            },
            "entry" => {
                let reader = ArchiveRead::open(
                    &archives,
                    std::path::Path::new("input.zip"),
                    CatalogBudget::default(),
                    &Cancel::new(),
                )
                .unwrap();
                let ordinal = reader
                    .entries()
                    .iter()
                    .position(|entry| entry.raw_name == b"other")
                    .unwrap();
                ArchiveExtractSelection::Entry {
                    ordinal,
                    raw_name: b"other".to_vec(),
                }
            }
            _ => unreachable!(),
        };
        let workspace = GeneratedSourceStore::for_queue(&queue)
            .unwrap()
            .begin()
            .unwrap();
        let generated = ArchiveExtractRequest {
            format: Default::default(),
            source_root: archives.clone(),
            source_path: archives.join("input.zip"),
            snapshot: None,
            target_dir: workspace.path().to_path_buf(),
            options: Default::default(),
            selection,
            sandbox: None,
        }
        .prepare(&Cancel::new())
        .unwrap()
        .execute_generated(None, &mut |_| {})
        .unwrap();
        let reference = workspace
            .seal_extraction(generated, "input.zip".into(), &Cancel::new())
            .unwrap();
        fs::remove_file(archives.join("input.zip")).unwrap();
        let entry = queue
            .enqueue_generated_upload(reference.clone(), target(&server), vec![], &Cancel::new())
            .unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let result = execute(&queue, &calls).unwrap();
        let QueueExecutionResult::File(stats) = result else {
            panic!("{scope}: {result:?}")
        };
        assert_eq!(stats.files, if scope == "all" { 2 } else { 1 });
        let pane = server.root.path().join("pane");
        if scope != "subtree" {
            assert_eq!(fs::read(pane.join("other")).unwrap(), b"Anderes");
        }
        if scope != "entry" {
            assert_eq!(fs::read(pane.join("tree/leaf")).unwrap(), b"Blatt");
            assert!(pane.join("tree/empty").is_dir());
        }
        if scope == "entry" {
            assert!(!pane.join("tree").exists());
        }
        if scope == "subtree" {
            assert!(!pane.join("other").exists());
        }
        assert_eq!(queue.snapshot().entries[0].state, QueueState::Completed);
        assert_eq!(queue.snapshot().entries[0].operation_id, entry.operation_id);
    }
}
