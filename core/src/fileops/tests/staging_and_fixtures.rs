    #[test]
    fn review_best_effort_recovery_erreicht_die_operationsbilanz() {
        let directory = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(directory.path()).unwrap();
        let source = root.join("quelle");
        let destination = root.join("ziel");
        std::fs::write(&source, b"Inhalt").unwrap();
        std::fs::create_dir(&destination).unwrap();
        let vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        vfs.best_effort_commit.store(true, Ordering::SeqCst);
        vfs.fail_plain_after_rename.store(true, Ordering::SeqCst);
        let mut actuals = FileOperationActuals::default();
        let error = copy_items_inner(
            FileOperationRequest {
                src: &vfs,
                dst: &vfs,
                items: std::slice::from_ref(&source),
                dst_dir: &destination,
                policy: OverwritePolicy::Overwrite,
                sandbox: &None,
            },
            FileTransferBindings::default(),
            &Cancel::new(),
            &mut |_| {},
            &mut actuals,
        )
        .unwrap_err();
        assert_eq!(error_code(&error), ErrorCode::OutcomeUnclear);
        assert_eq!(
            std::fs::read(destination.join("quelle")).unwrap(),
            b"Inhalt"
        );
        let paths = crate::error::recovery_paths(&error);
        assert!(paths.contains(&destination.join("quelle").to_string_lossy().into_owned()));
        assert!(paths.contains(&"provider-recovery".to_owned()));
        assert!(paths.iter().any(|p| p.contains("fileop-tmp")));
        for path in paths {
            assert!(actuals.temp_recovery_paths.contains(&path));
        }
    }

    /// Derselbe Vorrang gilt im Rücklese-Listing. Ohne ihn stufte ein
    /// case-sensitives Dateisystem eine vollzogene, korrekte Ersetzung als unklaren
    /// Ausgang ein — belegt am 2026-09-03 auf dem Linux-Testhost, wo
    /// `ersetzen_funktioniert_neben_einem_namen_mit_anderer_schreibweise` genau daran
    /// scheiterte, während macOS den Fall gar nicht herstellen konnte.
    #[test]
    fn rueckleseziel_bevorzugt_den_exakten_namen() {
        fn eintrag(name: &str) -> ProofListEntry {
            ProofListEntry {
                entry: Entry {
                    name: name.into(),
                    is_dir: false,
                    is_file: true,
                    is_symlink: false,
                    size: 3,
                    mtime: None,
                    created: None,
                    owner: None,
                    group: None,
                    extension: None,
                    mode: None,
                    device: None,
                    inode: None,
                    inode_high: None,
                    hard_links: None,
                },
                raw_name: name.as_bytes().to_vec(),
                safely_decoded: true,
                provider_token: Some(vec![9]),
            }
        }

        let listing = CompleteDirectoryListing {
            entries: vec![eintrag("datei.txt"), eintrag("Datei.txt")],
            provider_token: None,
            complete: true,
        };
        let (treffer, eindeutig) = readback_target(&listing, ".temp", "datei.txt", true);
        assert!(eindeutig);
        assert_eq!(treffer.unwrap().entry.name, "datei.txt");

        // Ohne exakten Treffer bleibt die konservative Äquivalenz die Schranke.
        let (_, eindeutig) = readback_target(&listing, ".temp", "DATEI.TXT", true);
        assert!(!eindeutig, "zwei Aequivalenztreffer sind mehrdeutig");

        // Die Temp-Datei zaehlt nie als Ziel.
        let mit_temp = CompleteDirectoryListing {
            entries: vec![eintrag("datei.txt"), eintrag(".temp")],
            provider_token: None,
            complete: true,
        };
        let (treffer, eindeutig) = readback_target(&mit_temp, ".temp", "datei.txt", true);
        assert!(eindeutig);
        assert_eq!(treffer.unwrap().entry.name, "datei.txt");

        // Ohne die Fähigkeit bleibt es bei der konservativen Schranke: Ein Server, der
        // beim Schreiben normalisiert und trotzdem beide Schreibweisen listet, macht
        // den exakten Treffer wertlos — welches Objekt die Mutation traf, ist offen.
        let (_, eindeutig) = readback_target(&listing, ".temp", "datei.txt", false);
        assert!(
            !eindeutig,
            "ohne Exaktnamen-Zusage darf ein exakter Treffer nicht als Beleg gelten"
        );
    }

    /// Ein byte-exakter Treffer ist eindeutig, auch wenn daneben ein Name liegt, den
    /// ein normalisierender Server gleichsetzen würde. Ohne diesen Vorrang brach eine
    /// gewöhnliche lokale Kopie auf einem case-sensitiven Dateisystem mit „Name nicht
    /// eindeutig" ab — für die gesamte Auswahl, bevor irgendetwas passierte. Der Test
    /// prüft das plattformunabhängig am Providerbestand selbst; das Verhalten auf
    /// einem echten case-sensitiven Volume ist damit nicht mehr nötig, um den Fall zu
    /// belegen.
    #[test]
    fn exakter_name_schlaegt_die_konservative_aequivalenz() {
        fn eintrag(name: &str) -> ProofListEntry {
            ProofListEntry {
                entry: Entry {
                    name: name.into(),
                    is_dir: false,
                    is_file: true,
                    is_symlink: false,
                    size: 3,
                    mtime: None,
                    created: None,
                    owner: None,
                    group: None,
                    extension: None,
                    mode: None,
                    device: None,
                    inode: None,
                    inode_high: None,
                    hard_links: None,
                },
                raw_name: name.as_bytes().to_vec(),
                safely_decoded: true,
                provider_token: Some(vec![1, 2, 3]),
            }
        }

        let listing = CompleteDirectoryListing {
            entries: vec![eintrag("datei.txt"), eintrag("Datei.txt")],
            provider_token: None,
            complete: true,
        };
        let treffer = unique_named_proof(&listing, "datei.txt", None)
            .expect("Ein exakter Treffer ist eindeutig");
        assert_eq!(treffer.entry.name, "datei.txt");
        let anderer = unique_named_proof(&listing, "Datei.txt", None)
            .expect("Auch die andere Schreibweise ist für sich eindeutig");
        assert_eq!(anderer.entry.name, "Datei.txt");

        // Ohne exakten Treffer bleibt die konservative Äquivalenz die Schranke: Ein
        // normalisierender Server, der zwei Schreibweisen zusammenfallen lässt, darf
        // nicht geraten werden.
        let mehrdeutig = unique_named_proof(&listing, "DATEI.TXT", None).unwrap_err();
        assert_eq!(crate::error_code(&mehrdeutig), ErrorCode::InvalidData);
    }

    use super::*;
    use crate::vfs::{CompleteDirectoryListing, Entry, ProofListEntry};
    use std::collections::HashMap;
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Mutex;

    // Der Fehler liegt ausdrücklich NACH dem erfolgreichen Unlink: Eine bloß
    // fehlgeschlagene Cleanupantwort beweist keine erhaltene Sicherung.
    struct ErrorAfterPrivateCleanup {
        inner: Box<dyn Vfs>,
    }
    impl Vfs for ErrorAfterPrivateCleanup {
        fn list(&self, path: &Path) -> io::Result<Vec<Entry>> {
            self.inner.list(path)
        }
        fn stat(&self, path: &Path) -> io::Result<Entry> {
            self.inner.stat(path)
        }
        fn exists(&self, path: &Path) -> bool {
            self.inner.exists(path)
        }
        fn create_dir_all(&self, path: &Path) -> io::Result<()> {
            self.inner.create_dir_all(path)
        }
        fn create_dir(&self, path: &Path) -> io::Result<()> {
            self.inner.create_dir(path)
        }
        fn open_read(&self, path: &Path) -> io::Result<Box<dyn Read + Send>> {
            self.inner.open_read(path)
        }
        fn open_write(&self, path: &Path) -> io::Result<Box<dyn Write + Send>> {
            self.inner.open_write(path)
        }
        fn open_write_new(&self, path: &Path) -> io::Result<Box<dyn Write + Send>> {
            self.inner.open_write_new(path)
        }
        fn sync_file(&self, path: &Path) -> io::Result<()> {
            self.inner.sync_file(path)
        }
        fn sync_dir(&self, path: &Path) -> io::Result<()> {
            self.inner.sync_dir(path)
        }
        fn remove_file(&self, path: &Path) -> io::Result<()> {
            self.inner.remove_file(path)
        }
        fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
            self.inner.remove_dir_all(path)
        }
        fn list_complete(&self, path: &Path) -> io::Result<CompleteDirectoryListing> {
            self.inner.list_complete(path)
        }
        fn metadata_manifest(&self, path: &Path) -> io::Result<crate::metadata::MetadataManifest> {
            self.inner.metadata_manifest(path)
        }
        fn set_mtime(&self, path: &Path, mtime: i64) -> io::Result<()> {
            self.inner.set_mtime(path, mtime)
        }
        fn set_mode(&self, path: &Path, mode: u32) -> io::Result<()> {
            self.inner.set_mode(path, mode)
        }
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            self.inner.rename(from, to)
        }
        fn rename_noreplace(&self, from: &Path, to: &Path) -> io::Result<()> {
            self.inner.rename_noreplace(from, to)
        }
        fn has_private_staging(&self) -> bool {
            true
        }
        fn staging_candidate(&self, target: &Path, role: &str) -> io::Result<PathBuf> {
            self.inner.staging_candidate(target, role)
        }
        fn rename_noreplace_with_removal_proof(
            &self,
            from: &Path,
            to: &Path,
        ) -> Result<Option<ProofListEntry>, MutationFailure> {
            self.inner.rename_noreplace_with_removal_proof(from, to)
        }
        fn cleanup_staged_backup(&self, path: &Path, proof: &ProofListEntry) -> io::Result<bool> {
            assert!(self.inner.cleanup_staged_backup(path, proof)?);
            Err(io::Error::other(
                "erzwungener Fehler nach Sicherungs-Unlink",
            ))
        }
        fn staged_backup_is_retained(
            &self,
            path: &Path,
            proof: &ProofListEntry,
        ) -> io::Result<bool> {
            self.inner.staged_backup_is_retained(path, proof)
        }
    }

    #[test]
    fn c2_cleanupfehler_nach_unlink_behauptet_keine_erhaltene_sicherung() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        crate::local_fs::write_acl_exact(&root, None).unwrap();
        std::fs::write(
            root.join(crate::TEST_SANDBOX_MARKER),
            crate::TEST_SANDBOX_MARKER_CONTENT,
        )
        .unwrap();
        let target = root.join("datei");
        std::fs::write(&target, b"alt").unwrap();
        let local = crate::LocalVfs::rooted(&root).unwrap();
        let proof =
            capture_file_conflict_proofs(&local, &[target.to_string_lossy().into_owned()]).unwrap();
        let scoped = local.staging_scope(&target, Some(&root)).unwrap().unwrap();
        let candidate = scoped.staging_candidate(&target, "tmp").unwrap();
        scoped
            .open_write_new(&candidate)
            .unwrap()
            .write_all(b"neu")
            .unwrap();
        scoped.sync_file(&candidate).unwrap();
        let fault = ErrorAfterPrivateCleanup { inner: scoped };
        let result = commit_temp_file_with_phase(
            TempFileCommitRequest {
                dst: &fault,
                temp_path: &candidate,
                dst_path: &target,
                sandbox: &Some(root.clone()),
                replace_existing: true,
                expected_replacement: Some(&proof[0]),
                expected_size: Some(3),
                expected_hash: Some(*blake3::hash(b"neu").as_bytes()),
            },
            None,
        );
        match result {
            Err(TempCommitFailure::ParkedBackupCleanup(error, path)) => {
                assert_eq!(crate::error_code(&error), ErrorCode::OutcomeUnclear);
                assert!(!Path::new(&path).exists());
            }
            _ => panic!("Gelöschte Sicherung darf nicht als erhalten bilanziert werden"),
        }
        assert_eq!(std::fs::read(target).unwrap(), b"neu");
    }

    #[test]
    fn c2_frueher_lesefehler_schliesst_staging_oder_bilanziert_reste() {
        use crate::atomic_file::staging_fault_tests::{fixture, stages, FaultVfs};
        for finish_error in [false, true] {
            let (_temp, root, source, target, local) = fixture();
            let fault_source = FaultVfs {
                inner: Box::new(crate::LocalVfs::rooted(&root).unwrap()),
                read_error: true,
                cancel_on_read: None,
                finish_error: false,
            };
            let fault_target = FaultVfs {
                inner: Box::new(local),
                read_error: false,
                cancel_on_read: None,
                finish_error,
            };
            let mut actuals = FileOperationActuals::default();
            let error = copy_items_inner(
                FileOperationRequest {
                    src: &fault_source,
                    dst: &fault_target,
                    items: std::slice::from_ref(&source),
                    dst_dir: &target,
                    policy: OverwritePolicy::Overwrite,
                    sandbox: &Some(root.clone()),
                },
                FileTransferBindings::default(),
                &Cancel::new(),
                &mut |_| {},
                &mut actuals,
            )
            .unwrap_err();
            assert_eq!(crate::error_code(&error), ErrorCode::PermissionDenied);
            assert_eq!(std::fs::read(source).unwrap(), b"Quelle bleibt erhalten");
            assert!(!target.join("datei").exists());
            let retained = stages(&root);
            if finish_error {
                assert_eq!(retained.len(), 1);
                let path = retained[0].to_string_lossy().into_owned();
                assert!(error.to_string().contains(&path));
                assert!(crate::error::recovery_paths(&error).contains(&path));
                assert!(actuals.temp_recovery_paths.contains(&path));
                assert_eq!(
                    std::fs::read(retained[0].join("erhaltener-datenrest")).unwrap(),
                    b"erhalten"
                );
            } else {
                assert!(retained.is_empty());
                assert!(actuals.temp_recovery_paths.is_empty());
            }
        }
    }

    #[test]
    fn c2_abbruch_schliesst_leeres_staging() {
        use crate::atomic_file::staging_fault_tests::{fixture, stages, FaultVfs};
        let (_temp, root, source, target, local) = fixture();
        let cancel = Cancel::new();
        let source_vfs = FaultVfs {
            inner: Box::new(crate::LocalVfs::rooted(&root).unwrap()),
            read_error: false,
            cancel_on_read: Some(cancel.clone()),
            finish_error: false,
        };
        let stats = copy_items(
            FileOperationRequest {
                src: &source_vfs,
                dst: &local,
                items: std::slice::from_ref(&source),
                dst_dir: &target,
                policy: OverwritePolicy::Overwrite,
                sandbox: &Some(root.clone()),
            },
            &cancel,
            &mut |_| {},
        )
        .unwrap();
        assert!(stats.cancelled);
        assert!(stats.temp_recovery_paths.is_empty());
        assert!(stages(&root).is_empty());
        assert_eq!(std::fs::read(source).unwrap(), b"Quelle bleibt erhalten");
        assert!(!target.join("datei").exists());
    }

    #[test]
    fn c2_erfolgreiche_kopie_bleibt_bei_staging_cleanupfehler_bilanziert() {
        use crate::atomic_file::staging_fault_tests::{fixture, stages, FaultVfs};
        let (_temp, root, source, target, local) = fixture();
        let source_vfs = crate::LocalVfs::rooted(&root).unwrap();
        let target_vfs = FaultVfs {
            inner: Box::new(local),
            read_error: false,
            cancel_on_read: None,
            finish_error: true,
        };
        let mut actuals = FileOperationActuals::default();
        let stats = copy_items_inner(
            FileOperationRequest {
                src: &source_vfs,
                dst: &target_vfs,
                items: std::slice::from_ref(&source),
                dst_dir: &target,
                policy: OverwritePolicy::Overwrite,
                sandbox: &Some(root.clone()),
            },
            FileTransferBindings::default(),
            &Cancel::new(),
            &mut |_| {},
            &mut actuals,
        )
        .unwrap();
        assert_eq!(stats.files, 1);
        assert_eq!(
            std::fs::read(target.join("datei")).unwrap(),
            b"Quelle bleibt erhalten"
        );
        assert_eq!(std::fs::read(source).unwrap(), b"Quelle bleibt erhalten");
        let retained = stages(&root);
        assert_eq!(retained.len(), 1);
        let path = retained[0].to_string_lossy().into_owned();
        assert!(stats.temp_recovery_paths.contains(&path));
        assert!(actuals.temp_recovery_paths.contains(&path));
        assert_eq!(
            std::fs::read(retained[0].join("erhaltener-datenrest")).unwrap(),
            b"erhalten"
        );
    }

    #[test]
    fn c2_rekursiver_kindfehler_erhaelt_alle_staging_recoverypfade() {
        use crate::atomic_file::staging_fault_tests::{fixture, stages, FaultVfs};
        let (_temp, root, source, target, local) = fixture();
        let source_directory = source.parent().unwrap().to_path_buf();
        let source_vfs = FaultVfs {
            inner: Box::new(crate::LocalVfs::rooted(&root).unwrap()),
            read_error: true,
            cancel_on_read: None,
            finish_error: false,
        };
        let target_vfs = FaultVfs {
            inner: Box::new(local),
            read_error: false,
            cancel_on_read: None,
            finish_error: true,
        };
        let mut actuals = FileOperationActuals::default();
        let error = copy_items_inner(
            FileOperationRequest {
                src: &source_vfs,
                dst: &target_vfs,
                items: &[source_directory],
                dst_dir: &target,
                policy: OverwritePolicy::Overwrite,
                sandbox: &Some(root.clone()),
            },
            FileTransferBindings::default(),
            &Cancel::new(),
            &mut |_| {},
            &mut actuals,
        )
        .unwrap_err();
        assert_eq!(crate::error_code(&error), ErrorCode::OutcomeUnclear);
        assert_eq!(std::fs::read(source).unwrap(), b"Quelle bleibt erhalten");
        let retained = stages(&root);
        assert_eq!(retained.len(), 2);
        let structured = crate::error::recovery_paths(&error);
        for stage in retained {
            let path = stage.to_string_lossy().into_owned();
            assert!(structured.contains(&path), "Kindpfad fehlt: {path}");
            assert!(actuals.temp_recovery_paths.contains(&path));
            assert!(error.to_string().contains(&path));
            assert!(stage.join("journal.json").is_file());
        }
        assert!(stages(&root).iter().any(|stage| {
            std::fs::read(stage.join("erhaltener-datenrest"))
                .is_ok_and(|bytes| bytes == b"erhalten")
        }));
    }

    #[test]
    fn c2_staging_anlagefehler_erhaelt_recovery_in_actuals() {
        use crate::atomic_file::staging_fault_tests::{fixture, stages, FaultVfs};
        let (_temp, root, source, target, local) = fixture();
        let source_vfs = crate::LocalVfs::rooted(&root).unwrap();
        let target_vfs = FaultVfs {
            inner: Box::new(local),
            read_error: true,
            cancel_on_read: None,
            finish_error: true,
        };
        let mut actuals = FileOperationActuals::default();
        let error = copy_items_inner(
            FileOperationRequest {
                src: &source_vfs,
                dst: &target_vfs,
                items: std::slice::from_ref(&source),
                dst_dir: &target,
                policy: OverwritePolicy::Overwrite,
                sandbox: &Some(root.clone()),
            },
            FileTransferBindings::default(),
            &Cancel::new(),
            &mut |_| {},
            &mut actuals,
        )
        .unwrap_err();
        assert_eq!(crate::error_code(&error), ErrorCode::StorageFull);
        let retained = stages(&root);
        assert_eq!(retained.len(), 1);
        let path = retained[0].to_string_lossy().into_owned();
        assert_eq!(actuals.temp_recovery_paths, vec![path.clone()]);
        assert_eq!(crate::error::recovery_paths(&error), vec![path.clone()]);
        assert!(error.to_string().contains(&path));
        assert!(retained[0].join("journal.json").is_file());
        assert_eq!(std::fs::read(source).unwrap(), b"Quelle bleibt erhalten");
        assert!(!target.join("datei").exists());
    }

    #[derive(Clone, Copy)]
    enum ForeignReplacementKind {
        File,
        Directory,
    }

    struct ErrorAfterFirstRead {
        content: std::io::Cursor<Vec<u8>>,
        first_read_done: bool,
        recovery_paths: Vec<String>,
    }

    impl Read for ErrorAfterFirstRead {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            if self.first_read_done {
                return Err(crate::error::with_recovery_paths(
                    io::Error::other("erzwungener Lesefehler"),
                    &self.recovery_paths,
                ));
            }
            self.first_read_done = true;
            self.content.read(buffer)
        }
    }

    /// Erzeugt die kurzen Wettläufe und Sync-Fehler an einer exakt festgelegten
    /// Sicherheitsgrenze. So bleiben die Regressionstests deterministisch.
    struct FileopsRaceVfs {
        inner: crate::LocalVfs,
        creation_read_override: Option<crate::vfs::FileCreationTime>,
        creation_write_error: Option<io::ErrorKind>,
        mtime_write_error: Option<io::ErrorKind>,
        fail_copy_finish: bool,
        creation_write_calls: AtomicUsize,
        replacement: ForeignReplacementKind,
        swapped: AtomicBool,
        attacked_path: Mutex<Option<PathBuf>>,
        displaced_path: Mutex<Option<PathBuf>>,
        rollback_target: Mutex<Option<PathBuf>>,
        rollback_swapped: AtomicBool,
        rollback_displaced_path: Mutex<Option<PathBuf>>,
        observed_backup_path: Mutex<Option<PathBuf>>,
        failing_create_dir: Mutex<Option<PathBuf>>,
        fail_next_sync: AtomicBool,
        sync_calls: AtomicUsize,
        fail_sync_on_call: AtomicUsize,
        failing_read_path: Mutex<Option<PathBuf>>,
        read_recovery_paths: Mutex<Vec<String>>,
        exchange_attack_target: Mutex<Option<PathBuf>>,
        exchange_attack_done: AtomicBool,
        exchange_displaced_path: Mutex<Option<PathBuf>>,
        exchange_calls: AtomicUsize,
        conditional_remove_calls: AtomicUsize,
        restore_attack_target: Mutex<Option<PathBuf>>,
        restore_attack_done: AtomicBool,
        restore_displaced_path: Mutex<Option<PathBuf>>,
        move_attack_path: Mutex<Option<PathBuf>>,
        move_attack_done: AtomicBool,
        move_displaced_path: Mutex<Option<PathBuf>>,
        fail_create_after_mutation: Mutex<Option<PathBuf>>,
        fail_open_after_mutation: AtomicBool,
        fail_park_after_mutation: AtomicBool,
        proof_at_calls: AtomicUsize,
        bound_tokens: Mutex<HashMap<PathBuf, Vec<u8>>>,
        next_bound_token: AtomicUsize,
        coded_sync_error: Mutex<Option<ErrorCode>>,
        namespace_lock: Mutex<()>,
        proof_window_attack_path: Mutex<Option<PathBuf>>,
        proof_window_attack_done: AtomicBool,
        proof_window_displaced_path: Mutex<Option<PathBuf>>,
        move_destination_mode_attack: Mutex<Option<PathBuf>>,
        move_destination_mode_attack_done: AtomicBool,
        temp_cleanup_without_proof: AtomicBool,
        unproved_temp_path: Mutex<Option<PathBuf>>,
        best_effort_commit: AtomicBool,
        plain_rename_calls: AtomicUsize,
        fail_plain_after_rename: AtomicBool,
        fail_plain_rename_on_call: AtomicUsize,
        replace_plain_rename_calls: AtomicUsize,
        fail_replace_plain_rename_on_call: AtomicUsize,
        fail_best_effort_remove_path: Mutex<Option<PathBuf>>,
        fail_stat_on_call: AtomicUsize,
        stat_calls: AtomicUsize,
        fail_stat_after_rename_at: Mutex<Option<PathBuf>>,
        completed_rename_target: Mutex<Option<PathBuf>>,
        unsafe_listing_path: Mutex<Option<PathBuf>>,
        traversal_listing_path: Mutex<Option<PathBuf>>,
        failing_stat_path: Mutex<Option<PathBuf>>,
        pretend_remote: bool,
    }

    impl FileopsRaceVfs {
        fn new(replacement: ForeignReplacementKind) -> Self {
            Self {
                inner: crate::LocalVfs::new(),
                creation_read_override: None,
                creation_write_error: None,
                mtime_write_error: None,
                fail_copy_finish: false,
                creation_write_calls: AtomicUsize::new(0),
                replacement,
                swapped: AtomicBool::new(false),
                attacked_path: Mutex::new(None),
                displaced_path: Mutex::new(None),
                rollback_target: Mutex::new(None),
                rollback_swapped: AtomicBool::new(false),
                rollback_displaced_path: Mutex::new(None),
                observed_backup_path: Mutex::new(None),
                failing_create_dir: Mutex::new(None),
                fail_next_sync: AtomicBool::new(false),
                sync_calls: AtomicUsize::new(0),
                fail_sync_on_call: AtomicUsize::new(0),
                failing_read_path: Mutex::new(None),
                read_recovery_paths: Mutex::new(Vec::new()),
                exchange_attack_target: Mutex::new(None),
                exchange_attack_done: AtomicBool::new(false),
                exchange_displaced_path: Mutex::new(None),
                exchange_calls: AtomicUsize::new(0),
                conditional_remove_calls: AtomicUsize::new(0),
                restore_attack_target: Mutex::new(None),
                restore_attack_done: AtomicBool::new(false),
                restore_displaced_path: Mutex::new(None),
                move_attack_path: Mutex::new(None),
                move_attack_done: AtomicBool::new(false),
                move_displaced_path: Mutex::new(None),
                fail_create_after_mutation: Mutex::new(None),
                fail_open_after_mutation: AtomicBool::new(false),
                fail_park_after_mutation: AtomicBool::new(false),
                proof_at_calls: AtomicUsize::new(0),
                bound_tokens: Mutex::new(HashMap::new()),
                next_bound_token: AtomicUsize::new(1),
                coded_sync_error: Mutex::new(None),
                namespace_lock: Mutex::new(()),
                proof_window_attack_path: Mutex::new(None),
                proof_window_attack_done: AtomicBool::new(false),
                proof_window_displaced_path: Mutex::new(None),
                move_destination_mode_attack: Mutex::new(None),
                move_destination_mode_attack_done: AtomicBool::new(false),
                temp_cleanup_without_proof: AtomicBool::new(false),
                unproved_temp_path: Mutex::new(None),
                best_effort_commit: AtomicBool::new(false),
                plain_rename_calls: AtomicUsize::new(0),
                fail_plain_after_rename: AtomicBool::new(false),
                fail_plain_rename_on_call: AtomicUsize::new(0),
                replace_plain_rename_calls: AtomicUsize::new(0),
                fail_replace_plain_rename_on_call: AtomicUsize::new(0),
                fail_best_effort_remove_path: Mutex::new(None),
                fail_stat_on_call: AtomicUsize::new(0),
                stat_calls: AtomicUsize::new(0),
                fail_stat_after_rename_at: Mutex::new(None),
                completed_rename_target: Mutex::new(None),
                unsafe_listing_path: Mutex::new(None),
                traversal_listing_path: Mutex::new(None),
                failing_stat_path: Mutex::new(None),
                pretend_remote: false,
            }
        }

        fn swapping_created_target(target: &Path) -> Self {
            let vfs = Self::new(ForeignReplacementKind::Directory);
            *vfs.rollback_target.lock().unwrap() = Some(target.to_path_buf());
            vfs
        }

        fn different_remote_namespace() -> Self {
            let mut vfs = Self::new(ForeignReplacementKind::File);
            vfs.pretend_remote = true;
            vfs
        }

        fn failing_create_dir(target: &Path) -> Self {
            let vfs = Self::new(ForeignReplacementKind::File);
            *vfs.failing_create_dir.lock().unwrap() = Some(target.to_path_buf());
            vfs
        }

        fn arm_sync_failure(&self) {
            self.fail_next_sync.store(true, Ordering::SeqCst);
        }

        fn fail_sync_on_call(&self, call: usize) {
            self.fail_sync_on_call.store(call, Ordering::SeqCst);
        }

        fn fail_read_at(&self, path: &Path) {
            *self.failing_read_path.lock().unwrap() = Some(path.to_path_buf());
        }

        fn attack_target_before_exchange(&self, path: &Path) {
            *self.exchange_attack_target.lock().unwrap() = Some(path.to_path_buf());
        }

        fn attack_backup_before_restore_to(&self, path: &Path) {
            *self.restore_attack_target.lock().unwrap() = Some(path.to_path_buf());
        }

        fn attack_move_source_before_remove(&self, path: &Path) {
            *self.move_attack_path.lock().unwrap() = Some(path.to_path_buf());
        }

        fn fail_create_after_mutation_at(&self, path: &Path) {
            *self.fail_create_after_mutation.lock().unwrap() = Some(path.to_path_buf());
        }

        fn fail_next_open_after_mutation(&self) {
            self.fail_open_after_mutation.store(true, Ordering::SeqCst);
        }

        fn fail_next_park_after_mutation(&self) {
            self.fail_park_after_mutation.store(true, Ordering::SeqCst);
        }

        fn attack_between_mutation_and_proof_at(&self, path: &Path) {
            *self.proof_window_attack_path.lock().unwrap() = Some(path.to_path_buf());
        }

        fn attack_move_destination_mode_before_readback(&self, path: &Path) {
            *self.move_destination_mode_attack.lock().unwrap() = Some(path.to_path_buf());
        }

        fn attack_unproved_temp_before_remove(&self) {
            self.temp_cleanup_without_proof
                .store(true, Ordering::SeqCst);
        }

        fn use_best_effort_commit(&self) {
            self.best_effort_commit.store(true, Ordering::SeqCst);
        }

        fn fail_plain_rename_on_call(&self, call: usize) {
            self.fail_plain_rename_on_call.store(call, Ordering::SeqCst);
        }

        fn fail_replace_plain_rename_on_call(&self, call: usize) {
            self.fail_replace_plain_rename_on_call
                .store(call, Ordering::SeqCst);
        }

        fn fail_best_effort_remove_at(&self, path: &Path) {
            *self.fail_best_effort_remove_path.lock().unwrap() = Some(path.to_path_buf());
        }

        fn fail_stat_on_call(&self, call: usize) {
            self.fail_stat_on_call.store(call, Ordering::SeqCst);
        }

        fn fail_stat_after_rename_at(&self, path: &Path) {
            *self.fail_stat_after_rename_at.lock().unwrap() = Some(path.to_path_buf());
        }

        fn return_unsafe_listing_at(&self, path: &Path) {
            *self.unsafe_listing_path.lock().unwrap() = Some(path.to_path_buf());
        }

        fn return_traversal_listing_at(&self, path: &Path) {
            *self.traversal_listing_path.lock().unwrap() = Some(path.to_path_buf());
        }

        fn fail_stat_at(&self, path: &Path) {
            *self.failing_stat_path.lock().unwrap() = Some(path.to_path_buf());
        }

        fn arm_coded_sync_failure(&self, code: ErrorCode) {
            *self.coded_sync_error.lock().unwrap() = Some(code);
            self.arm_sync_failure();
        }

        fn attack_before_first_exchange(&self, path: &Path) {
            let target_matches = self
                .exchange_attack_target
                .lock()
                .unwrap()
                .as_deref()
                .is_some_and(|target| target == path);
            if !target_matches || self.exchange_attack_done.swap(true, Ordering::SeqCst) {
                return;
            }
            let displaced = path.parent().unwrap().join(".altziel-vor-exchange-rennen");
            std::fs::rename(path, &displaced).unwrap();
            std::fs::write(path, b"fremdes-ziel").unwrap();
            *self.exchange_displaced_path.lock().unwrap() = Some(displaced);
        }

        fn remember_backup_next_to(&self, path: &Path) {
            let Some(parent) = path.parent() else {
                return;
            };
            let backup = std::fs::read_dir(parent)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .find(|entry| {
                    entry.file_name().is_some_and(|name| {
                        name.to_string_lossy().contains("doppeldecker-replaced")
                    })
                });
            *self.observed_backup_path.lock().unwrap() = backup;
        }

        fn is_rollback_target(&self, path: &Path) -> bool {
            self.rollback_target
                .lock()
                .unwrap()
                .as_deref()
                .is_some_and(|target| target == path)
        }

        fn proof_at(&self, path: &Path) -> io::Result<ProofListEntry> {
            self.proof_at_calls.fetch_add(1, Ordering::SeqCst);
            let parent = path
                .parent()
                .ok_or_else(|| io::Error::other("Testpfad ohne Elternordner"))?;
            let name =
                file_name(path).ok_or_else(|| io::Error::other("Testpfad ohne sicheren Namen"))?;
            self.inner
                .list_complete(parent)?
                .entries
                .into_iter()
                .find(|entry| entry.entry.name == name)
                .ok_or_else(|| io::Error::other("Testbeleg fehlt"))
        }

        /// Das Testdouble erzeugt seinen unveränderlichen Provider-Token innerhalb
        /// derselben simulierten Mutationsaktion. `inner.stat` füllt nur die
        /// Anzeigefelder; die Sicherheitsbindung stammt ausschließlich aus dem Token
        /// und nicht aus einem nachträglichen Listing.
        fn bound_proof_under_namespace_lock(&self, path: &Path) -> io::Result<ProofListEntry> {
            let mut entry = self.inner.stat(path)?;
            entry.name =
                file_name(path).ok_or_else(|| io::Error::other("Testpfad ohne sicheren Namen"))?;
            let token = self
                .next_bound_token
                .fetch_add(1, Ordering::SeqCst)
                .to_le_bytes()
                .to_vec();
            self.bound_tokens
                .lock()
                .unwrap()
                .insert(path.to_path_buf(), token.clone());
            Ok(ProofListEntry {
                raw_name: entry.name.as_bytes().to_vec(),
                entry,
                safely_decoded: true,
                provider_token: Some(token),
            })
        }

        fn atomic_bound_proof(&self, path: &Path) -> io::Result<ProofListEntry> {
            let _namespace = self.namespace_lock.lock().unwrap();
            self.bound_proof_under_namespace_lock(path)
        }

        fn swap_in_old_proof_window(&self, path: &Path) -> bool {
            let target_matches = self
                .proof_window_attack_path
                .lock()
                .unwrap()
                .as_deref()
                .is_some_and(|target| target == path);
            if !target_matches
                || !path.exists()
                || self.proof_window_attack_done.swap(true, Ordering::SeqCst)
            {
                return false;
            }
            let _namespace = self.namespace_lock.lock().unwrap();
            let displaced = path
                .parent()
                .unwrap()
                .join(".vor-proof-ausgetauschter-eintrag");
            std::fs::rename(path, &displaced).unwrap();
            std::fs::write(path, b"fremd-im-proof-fenster").unwrap();
            self.invalidate_bound_token(path);
            *self.proof_window_displaced_path.lock().unwrap() = Some(displaced);
            true
        }

        fn invalidate_bound_token(&self, path: &Path) {
            self.bound_tokens.lock().unwrap().remove(path);
        }

        fn bound_token_matches(&self, path: &Path, expected: &[u8]) -> bool {
            self.bound_tokens
                .lock()
                .unwrap()
                .get(path)
                .is_some_and(|actual| actual.as_slice() == expected)
        }

        fn swap_backup_before_restore(&self, from: &Path, to: &Path) -> bool {
            let target_matches = self
                .restore_attack_target
                .lock()
                .unwrap()
                .as_deref()
                .is_some_and(|target| target == to);
            if !target_matches
                || !from.exists()
                || self.restore_attack_done.swap(true, Ordering::SeqCst)
            {
                return false;
            }
            let displaced = from.parent().unwrap().join(".altes-backup-vor-restore");
            std::fs::rename(from, &displaced).unwrap();
            std::fs::write(from, b"fremde-sicherung").unwrap();
            self.invalidate_bound_token(from);
            *self.restore_displaced_path.lock().unwrap() = Some(displaced);
            true
        }

        fn swap_move_source_before_remove(&self, path: &Path) -> bool {
            let configured_source = self.move_attack_path.lock().unwrap().clone();
            let source_matches = configured_source
                .as_deref()
                .is_some_and(|source| path == source || path.starts_with(source));
            if !source_matches || self.move_attack_done.swap(true, Ordering::SeqCst) {
                return false;
            }
            let source = configured_source.unwrap();
            if !source.exists() {
                return false;
            }
            let displaced = source.parent().unwrap().join(".move-quelle-vor-remove");
            std::fs::rename(&source, &displaced).unwrap();
            self.invalidate_bound_token(&source);
            match self.replacement {
                ForeignReplacementKind::File => {
                    std::fs::write(&source, b"fremde-quelle").unwrap();
                }
                ForeignReplacementKind::Directory => {
                    std::fs::create_dir(&source).unwrap();
                    std::fs::write(source.join("fremd.txt"), b"fremder-baum").unwrap();
                }
            }
            *self.move_displaced_path.lock().unwrap() = Some(displaced);
            true
        }

        fn swap_created_target_before_rollback(&self, path: &Path) -> bool {
            if !self.is_rollback_target(path) || self.rollback_swapped.swap(true, Ordering::SeqCst)
            {
                return false;
            }
            let displaced = path
                .parent()
                .unwrap()
                .join(".angelegter-zielbaum-nach-rennen");
            std::fs::rename(path, &displaced).unwrap();
            self.invalidate_bound_token(path);
            std::fs::create_dir(path).unwrap();
            std::fs::write(path.join("fremd.txt"), b"fremd").unwrap();
            *self.rollback_displaced_path.lock().unwrap() = Some(displaced);
            true
        }

        fn swap_if_backup(&self, path: &Path) -> bool {
            let is_verified_recovery_name = path.file_name().is_some_and(|name| {
                let name = name.to_string_lossy();
                name.contains("doppeldecker-replaced") || name.contains("doppeldecker-fileop-tmp")
            });
            if !is_verified_recovery_name
                || !path.exists()
                || self.swapped.swap(true, Ordering::SeqCst)
            {
                return false;
            }
            let parent = path.parent().unwrap();
            let displaced = parent.join(".gepruefte-sicherung-nach-rennen");
            std::fs::rename(path, &displaced).unwrap();
            self.invalidate_bound_token(path);
            match self.replacement {
                ForeignReplacementKind::File => std::fs::write(path, b"fremd").unwrap(),
                ForeignReplacementKind::Directory => {
                    std::fs::create_dir(path).unwrap();
                    std::fs::write(path.join("fremd.txt"), b"fremd").unwrap();
                }
            }
            *self.attacked_path.lock().unwrap() = Some(path.to_path_buf());
            *self.displaced_path.lock().unwrap() = Some(displaced);
            true
        }

        fn attacked_path(&self) -> PathBuf {
            self.attacked_path.lock().unwrap().clone().unwrap()
        }

        fn displaced_path(&self) -> PathBuf {
            self.displaced_path.lock().unwrap().clone().unwrap()
        }

        fn rollback_displaced_path(&self) -> PathBuf {
            self.rollback_displaced_path
                .lock()
                .unwrap()
                .clone()
                .unwrap()
        }

        fn observed_backup_path(&self) -> PathBuf {
            self.observed_backup_path.lock().unwrap().clone().unwrap()
        }

        fn exchange_displaced_path(&self) -> PathBuf {
            self.exchange_displaced_path
                .lock()
                .unwrap()
                .clone()
                .unwrap()
        }

        fn restore_displaced_path(&self) -> PathBuf {
            self.restore_displaced_path.lock().unwrap().clone().unwrap()
        }

        fn move_displaced_path(&self) -> PathBuf {
            self.move_displaced_path.lock().unwrap().clone().unwrap()
        }

        fn proof_window_displaced_path(&self) -> PathBuf {
            self.proof_window_displaced_path
                .lock()
                .unwrap()
                .clone()
                .unwrap()
        }

        fn exchange_count(&self) -> usize {
            self.exchange_calls.load(Ordering::SeqCst)
        }

        fn proof_at_count(&self) -> usize {
            self.proof_at_calls.load(Ordering::SeqCst)
        }

        fn conditional_remove_count(&self) -> usize {
            self.conditional_remove_calls.load(Ordering::SeqCst)
        }
    }

    impl Vfs for FileopsRaceVfs {
        fn is_local(&self) -> bool {
            !self.pretend_remote
        }

        fn list(&self, path: &Path) -> io::Result<Vec<Entry>> {
            self.inner.list(path)
        }

        fn list_complete(&self, path: &Path) -> io::Result<CompleteDirectoryListing> {
            let mut listing = self.inner.list_complete(path)?;
            if self.unsafe_listing_path.lock().unwrap().as_deref() == Some(path) {
                // Der Provider meldet denselben Anzeigenamen, aber ausdrücklich
                // unsicher dekodierte Rohbytes. Fileops darf daraus niemals einen
                // mutierbaren Pfad erfinden.
                listing.entries.push(ProofListEntry {
                    entry: Entry {
                        name: "nicht-verwendbarer-anzeigename".into(),
                        is_dir: false,
                        is_file: true,
                        is_symlink: false,
                        size: 3,
                        mtime: None,
                        created: None,
                        owner: None,
                        group: None,
                        extension: None,
                        mode: None,
                        device: None,
                        inode: None,
                        inode_high: None,
                        hard_links: None,
                    },
                    raw_name: vec![b'r', b'a', b'w', 0xff],
                    safely_decoded: false,
                    provider_token: None,
                });
            }
            if self.traversal_listing_path.lock().unwrap().as_deref() == Some(path) {
                // Der Provider behauptet fälschlich, ein Elternpfad sei ein normaler,
                // sicher dekodierter Kindname. Fileops darf den Namen nie an den
                // ausgewählten Quell- oder Zielpfad hängen.
                listing.entries.push(ProofListEntry {
                    entry: Entry {
                        name: "../ausbruch.txt".into(),
                        is_dir: false,
                        is_file: true,
                        is_symlink: false,
                        size: 8,
                        mtime: None,
                        created: None,
                        owner: None,
                        group: None,
                        extension: Some("txt".into()),
                        mode: None,
                        device: None,
                        inode: None,
                        inode_high: None,
                        hard_links: None,
                    },
                    raw_name: b"../ausbruch.txt".to_vec(),
                    safely_decoded: true,
                    provider_token: None,
                });
            }
            Ok(listing)
        }

        fn stat(&self, path: &Path) -> io::Result<Entry> {
            if self.failing_stat_path.lock().unwrap().as_deref() == Some(path) {
                return Err(io::Error::new(
                    io::ErrorKind::ConnectionAborted,
                    "erzwungener pfadgebundener stat-Fehler",
                ));
            }
            let call = self.stat_calls.fetch_add(1, Ordering::SeqCst) + 1;
            if self.fail_stat_on_call.load(Ordering::SeqCst) == call {
                return Err(io::Error::other(format!(
                    "erzwungener rein lesender stat-Fehler bei Aufruf {call}"
                )));
            }
            if self.fail_stat_after_rename_at.lock().unwrap().as_deref() == Some(path)
                && self.completed_rename_target.lock().unwrap().as_deref() == Some(path)
            {
                return Err(io::Error::other(
                    "erzwungener Zielzählfehler nach vollzogenem Move-Rename",
                ));
            }
            let attack_mode = self
                .move_destination_mode_attack
                .lock()
                .unwrap()
                .as_deref()
                .is_some_and(|target| target == path);
            if attack_mode
                && path.exists()
                && !self
                    .move_destination_mode_attack_done
                    .swap(true, Ordering::SeqCst)
            {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
                }
            }
            self.inner.stat(path)
        }

        fn exists(&self, path: &Path) -> bool {
            self.inner.exists(path)
        }

        fn create_dir_all(&self, path: &Path) -> io::Result<()> {
            self.inner.create_dir_all(path)
        }

        fn create_dir(&self, path: &Path) -> io::Result<()> {
            let must_fail = self
                .failing_create_dir
                .lock()
                .unwrap()
                .as_deref()
                .is_some_and(|target| target == path);
            if must_fail {
                self.remember_backup_next_to(path);
                self.arm_sync_failure();
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "erzwungener create_dir-Fehler",
                ));
            }
            self.inner.create_dir(path)
        }

        fn create_dir_with_removal_proof(
            &self,
            path: &Path,
        ) -> Result<Option<ProofListEntry>, MutationFailure> {
            let namespace = self.namespace_lock.lock().unwrap();
            self.create_dir(path).map_err(MutationFailure::Unchanged)?;
            let fail_after_mutation = self
                .fail_create_after_mutation
                .lock()
                .unwrap()
                .as_deref()
                .is_some_and(|target| target == path);
            if fail_after_mutation {
                return Err(MutationFailure::OutcomeUnclear(io::Error::new(
                    io::ErrorKind::ConnectionAborted,
                    "erzwungener Fehler nach create_dir",
                )));
            }
            let proof = self
                .bound_proof_under_namespace_lock(path)
                .map_err(MutationFailure::OutcomeUnclear)?;
            drop(namespace);
            // Das Rennen liegt nun NACH der atomaren Fake-Aktion. Der bereits
            // ausgegebene Token bleibt unverändert und muss den Austausch erkennen.
            self.swap_in_old_proof_window(path);
            Ok(Some(proof))
        }

        fn open_read(&self, path: &Path) -> io::Result<Box<dyn Read + Send>> {
            let must_fail = self
                .failing_read_path
                .lock()
                .unwrap()
                .as_deref()
                .is_some_and(|source| source == path);
            if must_fail {
                if let Some(temp) = self.unproved_temp_path.lock().unwrap().take() {
                    self.swap_if_backup(&temp);
                }
                return Ok(Box::new(ErrorAfterFirstRead {
                    content: std::io::Cursor::new(std::fs::read(path)?),
                    first_read_done: false,
                    recovery_paths: self.read_recovery_paths.lock().unwrap().clone(),
                }));
            }
            self.inner.open_read(path)
        }

        fn open_write(&self, path: &Path) -> io::Result<Box<dyn Write + Send>> {
            self.inner.open_write(path)
        }

        fn open_write_new(&self, path: &Path) -> io::Result<Box<dyn Write + Send>> {
            self.inner.open_write_new(path)
        }

        fn open_write_new_with_removal_proof(
            &self,
            path: &Path,
        ) -> Result<(Box<dyn Write + Send>, Option<ProofListEntry>), MutationFailure> {
            let namespace = self.namespace_lock.lock().unwrap();
            let writer = self
                .open_write_new(path)
                .map_err(MutationFailure::Unchanged)?;
            if self.fail_open_after_mutation.swap(false, Ordering::SeqCst) {
                drop(writer);
                return Err(MutationFailure::OutcomeUnclear(io::Error::new(
                    io::ErrorKind::ConnectionAborted,
                    "erzwungener Fehler nach open_write_new",
                )));
            }
            let proof = self
                .bound_proof_under_namespace_lock(path)
                .map_err(MutationFailure::OutcomeUnclear)?;
            drop(namespace);
            self.swap_in_old_proof_window(path);
            if self.temp_cleanup_without_proof.load(Ordering::SeqCst) {
                self.invalidate_bound_token(path);
                *self.unproved_temp_path.lock().unwrap() = Some(path.to_path_buf());
                // Der fremde Name wird unmittelbar nach der exklusiven Anlage
                // eingesetzt, während der offene Writer weiterhin die beiseite
                // verschobene eigene Datei beschreibt. So prüft der Test genau den
                // Cleanup ohne Anlagebeleg und nicht ein nachträgliches Listing.
                self.swap_if_backup(path);
                Ok((writer, None))
            } else {
                Ok((writer, Some(proof)))
            }
        }

        fn open_write_new_for_copy(
            &self,
            path: &Path,
            metadata: bool,
        ) -> Result<crate::vfs::FileCopyWriter, MutationFailure> {
            if self.fail_copy_finish {
                return self.inner.open_write_new_for_copy(path, metadata);
            }
            self.open_write_new_with_removal_proof(path)
                .map(|(writer, removal_proof)| crate::vfs::FileCopyWriter {
                    writer,
                    removal_proof,
                    metadata: None,
                })
        }
        fn finish_copy_metadata(
            &self,
            _path: &Path,
            source: &crate::vfs::FileCopyMetadataSource,
            _target: &crate::vfs::FileCopyMetadataTarget,
        ) -> io::Result<crate::vfs::FileCopyMetadataReport> {
            if self.fail_copy_finish {
                return Err(io::Error::other(
                    "Gezielter Fehler nach dem sichtbaren Inhaltscommit",
                ));
            }
            Ok(source.omitted_flags_report())
        }

        fn sync_file(&self, path: &Path) -> io::Result<()> {
            self.inner.sync_file(path)
        }

        fn sync_dir(&self, path: &Path) -> io::Result<()> {
            let call = self.sync_calls.fetch_add(1, Ordering::SeqCst) + 1;
            let scheduled = self.fail_sync_on_call.load(Ordering::SeqCst);
            if self.fail_next_sync.swap(false, Ordering::SeqCst)
                || (scheduled != 0 && scheduled == call)
            {
                let code = self.coded_sync_error.lock().unwrap().take();
                return Err(match code {
                    Some(code) => coded_error(
                        io::ErrorKind::ConnectionAborted,
                        code,
                        "erzwungener codierter Verzeichnis-Sync-Fehler",
                    ),
                    None => io::Error::other("erzwungener Verzeichnis-Sync-Fehler"),
                });
            }
            self.inner.sync_dir(path)
        }

        fn set_mtime(&self, path: &Path, mtime: i64) -> io::Result<()> {
            self.inner.set_mtime(path, mtime)
        }

        fn set_copy_mtime(&self, path: &Path, time: crate::vfs::FileTimestamp) -> io::Result<()> {
            if let Some(kind) = self.mtime_write_error {
                return Err(io::Error::new(kind, "Erzwungener Änderungszeitfehler"));
            }
            self.set_mtime(path, time.seconds)
        }

        fn read_copy_creation_time(
            &self,
            path: &Path,
            entry: &Entry,
        ) -> io::Result<Option<crate::vfs::FileCreationTime>> {
            if let Some(time) = self.creation_read_override {
                return Ok(Some(time));
            }
            self.inner.read_copy_creation_time(path, entry)
        }

        fn set_creation_time(
            &self,
            path: &Path,
            time: crate::vfs::FileCreationTime,
        ) -> io::Result<()> {
            self.creation_write_calls.fetch_add(1, Ordering::SeqCst);
            if let Some(kind) = self.creation_write_error {
                return Err(io::Error::new(kind, "Erzwungener Erstellungszeitfehler"));
            }
            self.inner.set_creation_time(path, time)
        }

        fn set_mode(&self, path: &Path, mode: u32) -> io::Result<()> {
            if self.is_rollback_target(path) {
                self.remember_backup_next_to(path);
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "erzwungener set_mode-Fehler vor Zielaustausch",
                ));
            }
            self.inner.set_mode(path, mode)
        }

        fn remove_file(&self, path: &Path) -> io::Result<()> {
            self.swap_move_source_before_remove(path);
            self.swap_if_backup(path);
            self.inner.remove_file(path)
        }

        fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
            self.swap_move_source_before_remove(path);
            self.swap_if_backup(path);
            self.inner.remove_dir_all(path)
        }

        fn remove_dir(&self, path: &Path) -> io::Result<()> {
            self.swap_move_source_before_remove(path);
            self.swap_if_backup(path);
            self.inner.remove_dir(path)
        }

        fn remove_move_leaf_best_effort(&self, path: &Path) -> io::Result<()> {
            if self.fail_best_effort_remove_path.lock().unwrap().as_deref() == Some(path) {
                return Err(io::Error::new(
                    io::ErrorKind::ConnectionAborted,
                    "erzwungener Fehler beim begrenzten Quellabbau",
                ));
            }
            self.remove_file(path)
        }

        fn remove_move_empty_dir_best_effort(&self, path: &Path) -> io::Result<()> {
            self.remove_dir(path)
        }

        fn remove_if_matches(&self, path: &Path, expected: &ProofListEntry) -> io::Result<()> {
            self.conditional_remove_calls.fetch_add(1, Ordering::SeqCst);
            // Das Double tauscht den Namen exakt NACH dem erfolgreichen
            // `verify_parked_replacement` aus. Ein Provider ohne atomare Bedingung
            // muss jetzt ablehnen, statt auf `remove_file`/`remove_dir_all`
            // zurückzufallen und den fremden Eintrag zu löschen.
            let swapped =
                self.swap_created_target_before_rollback(path) || self.swap_if_backup(path);
            if swapped {
                let actual = self.proof_at(path)?;
                assert!(
                    !same_proof(&actual, expected),
                    "Das Testdouble muss vor der bedingten Entfernung eine andere Identität einsetzen"
                );
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "erzwungener Identitätswechsel vor bedingter Entfernung",
                ));
            }
            let _namespace = self.namespace_lock.lock().unwrap();
            if expected
                .provider_token
                .as_deref()
                .is_some_and(|token| self.bound_token_matches(path, token))
            {
                let metadata = self.inner.stat(path)?;
                return if metadata.is_dir && !metadata.is_symlink {
                    let listing = self.inner.list_complete(path)?;
                    require_complete_safe_listing(&listing, "bedingte Testentfernung")?;
                    if !listing.entries.is_empty() {
                        return Err(io::Error::new(
                            io::ErrorKind::DirectoryNotEmpty,
                            "Ein Root-Beleg darf keinen nichtleeren Baum rekursiv entfernen",
                        ));
                    }
                    self.invalidate_bound_token(path);
                    self.inner.remove_dir(path)
                } else {
                    self.invalidate_bound_token(path);
                    self.inner.remove_file(path)
                };
            }
            if expected.provider_token.is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "Testtoken stimmt nicht mehr mit dem sichtbaren Eintrag überein",
                ));
            }
            self.inner.remove_if_matches(path, expected)
        }

        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            self.inner.rename(from, to)
        }

        fn rename_noreplace(&self, from: &Path, to: &Path) -> io::Result<()> {
            let force_fallback = self
                .move_attack_path
                .lock()
                .unwrap()
                .as_deref()
                .is_some_and(|source| source == from);
            if force_fallback {
                return Err(io::Error::from(io::ErrorKind::CrossesDevices));
            }
            self.swap_backup_before_restore(from, to);
            let result = self.inner.rename_noreplace(from, to);
            if result.is_ok() {
                *self.completed_rename_target.lock().unwrap() = Some(to.to_path_buf());
            }
            result
        }

        fn rename_noreplace_with_removal_proof(
            &self,
            from: &Path,
            to: &Path,
        ) -> Result<Option<ProofListEntry>, MutationFailure> {
            let namespace = self.namespace_lock.lock().unwrap();
            self.rename_noreplace(from, to)
                .map_err(MutationFailure::Unchanged)?;
            if self.fail_park_after_mutation.swap(false, Ordering::SeqCst) {
                *self.observed_backup_path.lock().unwrap() = Some(to.to_path_buf());
                return Err(MutationFailure::OutcomeUnclear(io::Error::new(
                    io::ErrorKind::ConnectionAborted,
                    "erzwungener Fehler nach rename_noreplace",
                )));
            }
            let proof = self
                .bound_proof_under_namespace_lock(to)
                .map_err(MutationFailure::OutcomeUnclear)?;
            drop(namespace);
            self.swap_in_old_proof_window(to);
            Ok(Some(proof))
        }

        fn rename_noreplace_if_matches(
            &self,
            from: &Path,
            to: &Path,
            expected: &ProofListEntry,
        ) -> io::Result<()> {
            self.swap_backup_before_restore(from, to);
            let _namespace = self.namespace_lock.lock().unwrap();
            let matches = match expected.provider_token.as_deref() {
                Some(token) => self.bound_token_matches(from, token),
                None => same_proof(&self.proof_at(from)?, expected),
            };
            if !matches {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "erzwungener Identitätswechsel vor gebundenem Restore",
                ));
            }
            self.inner.rename_noreplace(from, to)?;
            let moved_token = self.bound_tokens.lock().unwrap().remove(from);
            if let Some(token) = moved_token {
                self.bound_tokens
                    .lock()
                    .unwrap()
                    .insert(to.to_path_buf(), token);
            }
            Ok(())
        }

        fn bind_move_source_for_removal(
            &self,
            path: &Path,
            content_digest: [u8; 32],
            recursive: bool,
        ) -> io::Result<Option<MoveSourceRemovalProof>> {
            if self.fail_best_effort_remove_path.lock().unwrap().is_some() {
                return Ok(None);
            }
            if recursive {
                return Ok(None);
            }
            let _namespace = self.namespace_lock.lock().unwrap();
            let metadata = self.inner.stat(path)?;
            if !metadata.is_file || metadata.is_symlink {
                return Ok(None);
            }
            let mut digest = blake3::Hasher::new();
            digest.update(&0_u64.to_le_bytes());
            digest.update(&[0]);
            digest.update(&metadata.size.to_le_bytes());
            digest.update(&metadata.mtime.unwrap_or(i64::MIN).to_le_bytes());
            digest.update(&metadata.mode.unwrap_or(u32::MAX).to_le_bytes());
            digest.update(hash_vfs_file(&self.inner, path)?.as_bytes());
            if let Some(time) = self.read_copy_mtime(path, &metadata)? {
                digest.update(&time.seconds.to_le_bytes());
                digest.update(&time.nanoseconds.to_le_bytes());
            }
            if *digest.finalize().as_bytes() != content_digest {
                return Ok(None);
            }
            let proof = self.bound_proof_under_namespace_lock(path)?;
            Ok(Some(MoveSourceRemovalProof {
                provider_token: proof.provider_token.unwrap(),
                content_digest,
                recursive,
            }))
        }

        fn remove_move_source_if_matches(
            &self,
            path: &Path,
            expected: &MoveSourceRemovalProof,
        ) -> io::Result<()> {
            self.swap_move_source_before_remove(path);
            let _namespace = self.namespace_lock.lock().unwrap();
            if !self.bound_token_matches(path, &expected.provider_token) {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "erzwungener Move-Quellwechsel vor bedingter Entfernung",
                ));
            }
            if expected.recursive {
                Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "Ein Root-Token ist kein atomarer Beleg für rekursives Entfernen",
                ))
            } else {
                self.invalidate_bound_token(path);
                self.inner.remove_file(path)
            }
        }

        fn rename_exchange(&self, left: &Path, right: &Path) -> io::Result<()> {
            self.exchange_calls.fetch_add(1, Ordering::SeqCst);
            self.attack_before_first_exchange(right);
            self.inner.rename_exchange(left, right)
        }

        fn rename_plain_once(&self, from: &Path, to: &Path) -> io::Result<()> {
            let call = self.plain_rename_calls.fetch_add(1, Ordering::SeqCst) + 1;
            if self.fail_plain_rename_on_call.load(Ordering::SeqCst) == call {
                return Err(io::Error::other(format!(
                    "erzwungene unklare Commit-Antwort bei Aufruf {call}"
                )));
            }
            self.inner.rename(from, to)?;
            if self.fail_plain_after_rename.load(Ordering::SeqCst) {
                return Err(with_recovery_context(
                    coded_error(
                        io::ErrorKind::Other,
                        ErrorCode::OutcomeUnclear,
                        "injizierter Fehler nach Rename",
                    ),
                    &[],
                    &[Path::new("provider-recovery")],
                ));
            }
            Ok(())
        }

        fn rename_replace_plain_once(&self, from: &Path, to: &Path) -> io::Result<()> {
            let call = self
                .replace_plain_rename_calls
                .fetch_add(1, Ordering::SeqCst)
                + 1;
            if self
                .fail_replace_plain_rename_on_call
                .load(Ordering::SeqCst)
                == call
            {
                return Err(io::Error::other(format!(
                    "erzwungene unklare Ersetzungsantwort bei Aufruf {call}"
                )));
            }
            self.inner.rename(from, to)
        }

        fn file_commit_class(&self) -> FileCommitClass {
            if self.best_effort_commit.load(Ordering::SeqCst) {
                FileCommitClass::BestEffort
            } else {
                FileCommitClass::Assured
            }
        }

        fn file_replace_class(&self) -> FileReplaceClass {
            if self.best_effort_commit.load(Ordering::SeqCst) {
                FileReplaceClass::BestEffort
            } else {
                FileReplaceClass::Assured
            }
        }
    }
