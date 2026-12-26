    fn proof_entry(name: &str, is_dir: bool) -> ProofListEntry {
        ProofListEntry {
            entry: Entry {
                name: name.into(),
                is_dir,
                is_file: !is_dir,
                is_symlink: false,
                size: 0,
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
            provider_token: None,
        }
    }

    fn commit_listing(names: &[(&str, bool)], complete: bool) -> CompleteDirectoryListing {
        CompleteDirectoryListing {
            entries: names
                .iter()
                .map(|(name, dir)| proof_entry(name, *dir))
                .collect(),
            provider_token: None,
            complete,
        }
    }

    /// Skriptbarer Best-Effort-Provider: Listings in Aufrufreihenfolge, ein
    /// vorbestimmtes Rename-Ergebnis und ein Mutationszähler für den
    /// Exakt-einmal-Beleg des Commits.
    struct ScriptedCommitVfs {
        listings: Mutex<Vec<io::Result<CompleteDirectoryListing>>>,
        mutation: Mutex<Option<io::Result<()>>>,
        mutations_executed: AtomicUsize,
        reclaims: AtomicUsize,
        reclaim_result: Mutex<Option<io::Result<()>>>,
        read_content: Mutex<Option<Vec<u8>>>,
        reset_commit_class_after_reclaim: bool,
        reset_replace_class_after_reclaim: bool,
    }

    impl ScriptedCommitVfs {
        fn new(
            listings: Vec<io::Result<CompleteDirectoryListing>>,
            mutation: io::Result<()>,
        ) -> Self {
            Self {
                listings: Mutex::new(listings),
                mutation: Mutex::new(Some(mutation)),
                mutations_executed: AtomicUsize::new(0),
                reclaims: AtomicUsize::new(0),
                reclaim_result: Mutex::new(None),
                read_content: Mutex::new(None),
                reset_commit_class_after_reclaim: false,
                reset_replace_class_after_reclaim: false,
            }
        }

        fn with_read_content(self, content: &[u8]) -> Self {
            *self.read_content.lock().unwrap() = Some(content.to_vec());
            self
        }

        fn resetting_classes_after_reclaim(mut self) -> Self {
            self.reset_commit_class_after_reclaim = true;
            self.reset_replace_class_after_reclaim = true;
            self
        }

        fn mutation_count(&self) -> usize {
            self.mutations_executed.load(Ordering::SeqCst)
        }
    }

    impl Vfs for ScriptedCommitVfs {
        fn reclaim_verification_session(&self) -> io::Result<()> {
            self.reclaims.fetch_add(1, Ordering::SeqCst);
            self.reclaim_result.lock().unwrap().take().unwrap_or(Ok(()))
        }

        fn list(&self, _path: &Path) -> io::Result<Vec<Entry>> {
            unreachable!("Tests verwenden ausschließlich list_complete")
        }

        fn list_complete(&self, _path: &Path) -> io::Result<CompleteDirectoryListing> {
            self.listings.lock().unwrap().remove(0)
        }

        fn stat(&self, path: &Path) -> io::Result<Entry> {
            Ok(proof_entry(path.file_name().unwrap().to_str().unwrap(), false).entry)
        }

        fn exists(&self, _path: &Path) -> bool {
            false
        }

        fn create_dir_all(&self, _path: &Path) -> io::Result<()> {
            unreachable!()
        }

        fn create_dir(&self, _path: &Path) -> io::Result<()> {
            unreachable!()
        }

        fn open_read(&self, _path: &Path) -> io::Result<Box<dyn Read + Send>> {
            let content = self
                .read_content
                .lock()
                .unwrap()
                .clone()
                .expect("Test muss Rückleseinhalt konfigurieren");
            Ok(Box::new(std::io::Cursor::new(content)))
        }

        fn open_write(&self, _path: &Path) -> io::Result<Box<dyn Write + Send>> {
            unreachable!()
        }

        fn open_write_new(&self, _path: &Path) -> io::Result<Box<dyn Write + Send>> {
            unreachable!()
        }

        fn sync_file(&self, _path: &Path) -> io::Result<()> {
            unreachable!()
        }

        fn sync_dir(&self, _path: &Path) -> io::Result<()> {
            Ok(())
        }

        fn set_mtime(&self, _path: &Path, _mtime: i64) -> io::Result<()> {
            unreachable!()
        }

        fn set_mode(&self, _path: &Path, _mode: u32) -> io::Result<()> {
            unreachable!()
        }

        fn remove_file(&self, _path: &Path) -> io::Result<()> {
            unreachable!()
        }

        fn remove_dir_all(&self, _path: &Path) -> io::Result<()> {
            unreachable!()
        }

        fn rename(&self, _from: &Path, _to: &Path) -> io::Result<()> {
            unreachable!()
        }

        fn rename_noreplace(&self, _from: &Path, _to: &Path) -> io::Result<()> {
            unreachable!("Best-Effort-Commit darf nie den No-Replace-Weg nehmen")
        }

        fn rename_plain_once(&self, _from: &Path, _to: &Path) -> io::Result<()> {
            self.mutations_executed.fetch_add(1, Ordering::SeqCst);
            self.mutation
                .lock()
                .unwrap()
                .take()
                .expect("Commit-Mutation darf höchstens einmal laufen")
        }

        fn rename_replace_plain_once(&self, _from: &Path, _to: &Path) -> io::Result<()> {
            self.mutations_executed.fetch_add(1, Ordering::SeqCst);
            self.mutation
                .lock()
                .unwrap()
                .take()
                .expect("Ersetzungs-Mutation darf höchstens einmal laufen")
        }

        fn file_commit_class(&self) -> FileCommitClass {
            if self.reset_commit_class_after_reclaim && self.reclaims.load(Ordering::SeqCst) > 0 {
                FileCommitClass::Assured
            } else {
                FileCommitClass::BestEffort
            }
        }

        fn file_replace_class(&self) -> FileReplaceClass {
            if self.reset_replace_class_after_reclaim && self.reclaims.load(Ordering::SeqCst) > 0 {
                FileReplaceClass::Assured
            } else {
                FileReplaceClass::BestEffort
            }
        }
    }

    fn assert_recovery_paths(error: &io::Error, expected: &[&Path]) {
        let actual = crate::error::recovery_paths(error);
        for path in expected {
            assert!(
                actual.contains(&path.to_string_lossy().into_owned()),
                "Strukturierter Prüfpfad {} fehlt in {actual:?}",
                path.display()
            );
        }
    }

    fn commit_lost() -> io::Error {
        io::Error::new(io::ErrorKind::UnexpectedEof, "Antwort ging verloren")
    }

    const TEMP: &str = "/pane/.ziel.txt.doppeldecker-fileop-tmp-1-1";

    #[test]
    fn best_effort_klasse_bleibt_nach_reconnect_in_actuals_unklar() {
        let new_name = ScriptedCommitVfs::new(
            vec![
                Ok(commit_listing(
                    &[(".ziel.txt.doppeldecker-fileop-tmp-1-1", false)],
                    true,
                )),
                Ok(commit_listing(&[], true)),
            ],
            Err(commit_lost()),
        )
        .resetting_classes_after_reclaim();
        let new_failure = commit_temp_file_with_phase(
            TempFileCommitRequest {
                dst: &new_name,
                temp_path: Path::new(TEMP),
                dst_path: Path::new("/pane/ziel.txt"),
                sandbox: &None,
                replace_existing: false,
                expected_replacement: None,
                expected_size: Some(0),
                expected_hash: None,
            },
            None,
        )
        .unwrap_err();
        let mut new_actuals = FileOperationActuals::default();
        match new_failure {
            TempCommitFailure::BestEffortMovedOrUnclear(_, effect) => {
                new_actuals.mark_unclear(effect)
            }
            _ => panic!("Neuanlage verlor die vor der Mutation gebundene Klasse"),
        }
        assert_eq!(new_name.file_commit_class(), FileCommitClass::Assured);
        assert_eq!(new_actuals.target_copy_new_best_effort, None);

        let replacement = ScriptedCommitVfs::new(
            vec![
                Ok(commit_listing(
                    &[
                        (".ziel.txt.doppeldecker-fileop-tmp-1-1", false),
                        ("ziel.txt", false),
                    ],
                    true,
                )),
                Ok(commit_listing(&[], true)),
            ],
            Err(commit_lost()),
        )
        .resetting_classes_after_reclaim();
        let replace_failure = commit_temp_file_with_phase(
            TempFileCommitRequest {
                dst: &replacement,
                temp_path: Path::new(TEMP),
                dst_path: Path::new("/pane/ziel.txt"),
                sandbox: &None,
                replace_existing: true,
                expected_replacement: None,
                expected_size: Some(0),
                expected_hash: None,
            },
            None,
        )
        .unwrap_err();
        let mut replace_actuals = FileOperationActuals::default();
        match replace_failure {
            TempCommitFailure::BestEffortMovedOrUnclear(_, effect) => {
                replace_actuals.mark_unclear(effect)
            }
            _ => panic!("Ersetzung verlor die vor der Mutation gebundene Klasse"),
        }
        assert_eq!(replacement.file_replace_class(), FileReplaceClass::Assured);
        assert_eq!(replace_actuals.target_replace_best_effort, None);
    }

    #[test]
    fn best_effort_replace_belegt_erfolg_mit_genau_einer_mutation() {
        let vfs = ScriptedCommitVfs::new(
            vec![
                Ok(commit_listing(
                    &[
                        (".ziel.txt.doppeldecker-fileop-tmp-1-1", false),
                        ("ziel.txt", false),
                    ],
                    true,
                )),
                Ok(commit_listing(&[("ziel.txt", false)], true)),
            ],
            Ok(()),
        );
        best_effort_replace_file(
            &vfs,
            Path::new(TEMP),
            Path::new("/pane/ziel.txt"),
            None,
            Some(0),
            None,
        )
        .unwrap();
        assert_eq!(vfs.mutation_count(), 1);
    }

    #[test]
    fn best_effort_replace_klaert_verbindungsverlust_ohne_retry() {
        let committed = ScriptedCommitVfs::new(
            vec![
                Ok(commit_listing(
                    &[
                        (".ziel.txt.doppeldecker-fileop-tmp-1-1", false),
                        ("ziel.txt", false),
                    ],
                    true,
                )),
                Ok(commit_listing(&[("ziel.txt", false)], true)),
            ],
            Err(commit_lost()),
        );
        best_effort_replace_file(
            &committed,
            Path::new(TEMP),
            Path::new("/pane/ziel.txt"),
            None,
            Some(0),
            None,
        )
        .unwrap();
        assert_eq!(committed.mutation_count(), 1, "keine blinde Wiederholung");
        assert_eq!(committed.reclaims.load(Ordering::SeqCst), 1);

        let unchanged = ScriptedCommitVfs::new(
            vec![
                Ok(commit_listing(
                    &[
                        (".ziel.txt.doppeldecker-fileop-tmp-1-1", false),
                        ("ziel.txt", false),
                    ],
                    true,
                )),
                Ok(commit_listing(
                    &[
                        (".ziel.txt.doppeldecker-fileop-tmp-1-1", false),
                        ("ziel.txt", false),
                    ],
                    true,
                )),
            ],
            Err(commit_lost()),
        );
        let error = best_effort_replace_file(
            &unchanged,
            Path::new(TEMP),
            Path::new("/pane/ziel.txt"),
            None,
            Some(0),
            None,
        )
        .unwrap_err();
        assert_eq!(error_code(&error), ErrorCode::ConnectionLost);
        assert_eq!(unchanged.mutation_count(), 1);
        assert_eq!(unchanged.reclaims.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn best_effort_replace_verweigert_ordner_und_drift_vor_der_mutation() {
        let directory = ScriptedCommitVfs::new(
            vec![Ok(commit_listing(
                &[
                    (".ziel.txt.doppeldecker-fileop-tmp-1-1", false),
                    ("ziel.txt", true),
                ],
                true,
            ))],
            Ok(()),
        );
        let error = best_effort_replace_file(
            &directory,
            Path::new(TEMP),
            Path::new("/pane/ziel.txt"),
            None,
            Some(0),
            None,
        )
        .unwrap_err();
        assert_eq!(error_code(&error), ErrorCode::Unsupported);
        assert_eq!(directory.mutation_count(), 0);

        let wrong_size = ScriptedCommitVfs::new(
            vec![Ok(commit_listing(
                &[
                    (".ziel.txt.doppeldecker-fileop-tmp-1-1", false),
                    ("ziel.txt", false),
                ],
                true,
            ))],
            Ok(()),
        );
        let error = best_effort_replace_file(
            &wrong_size,
            Path::new(TEMP),
            Path::new("/pane/ziel.txt"),
            None,
            Some(11),
            None,
        )
        .unwrap_err();
        assert_eq!(error_code(&error), ErrorCode::InvalidData);
        assert_eq!(wrong_size.mutation_count(), 0);
    }

    #[test]
    fn best_effort_replace_bindet_das_bestaetigte_providerziel_bis_zur_mutation() {
        let vfs = ScriptedCommitVfs::new(
            vec![Ok(commit_listing(
                &[
                    (".ziel.txt.doppeldecker-fileop-tmp-1-1", false),
                    ("ziel.txt", false),
                ],
                true,
            ))],
            Ok(()),
        );
        let expected = FileConflictProof {
            path: "/pane/ziel.txt".into(),
            raw_name: b"ziel.txt".to_vec(),
            // Das frische Listing liefert bewusst kein Token mehr: Der Eintrag
            // wurde nach der Bestätigung ausgetauscht, obwohl Name und Typ gleich
            // aussehen. Vor der einzigen Provider-Mutation muss das stoppen.
            provider_token: Some(b"bestaetigte-version".to_vec()),
            is_dir: false,
            is_file: true,
            is_symlink: false,
            size: 0,
            mtime: None,
            mode: None,
            device: None,
            inode: None,
            inode_high: None,
            content_hash: None,
            parent_inheritance: None,
        };
        let error = best_effort_replace_file(
            &vfs,
            Path::new(TEMP),
            Path::new("/pane/ziel.txt"),
            Some(&expected),
            Some(0),
            None,
        )
        .unwrap_err();
        assert_eq!(error_code(&error), ErrorCode::PlanDrift);
        assert_eq!(vfs.mutation_count(), 0);
    }

    #[test]
    fn lokales_best_effort_ersetzen_stoppt_bei_drift_vor_der_mutation() {
        let root = tempfile::tempdir().unwrap();
        let root_path = std::fs::canonicalize(root.path()).unwrap();
        let target = root_path.join("ziel.txt");
        let prepared = root_path.join(".ziel.txt.doppeldecker-fileop-tmp-test");
        std::fs::write(&target, b"alt").unwrap();
        let vfs = crate::LocalVfs::new();
        let proof = capture_file_conflict_proofs(&vfs, &[target.to_string_lossy().into_owned()])
            .unwrap()
            .remove(0);

        // Gleicher Pfad und gleicher Typ, aber ein neuer Verzeichniseintrag nach
        // Bestätigung. Der lokale Best-Effort-Weg prüft diesen gebundenen Vorzustand
        // unmittelbar vor seinem einzigen Rename und stoppt hier mutationsfrei.
        std::fs::remove_file(&target).unwrap();
        std::fs::write(&target, b"fremd").unwrap();
        std::fs::write(&prepared, b"neu").unwrap();
        let error = commit_temp_file(TempFileCommitRequest {
            dst: &vfs,
            temp_path: &prepared,
            dst_path: &target,
            sandbox: &None,
            replace_existing: true,
            expected_replacement: Some(&proof),
            expected_size: Some(3),
            expected_hash: Some(*blake3::hash(b"neu").as_bytes()),
        })
        .unwrap_err();
        assert_eq!(error_code(&error), ErrorCode::PlanDrift);
        assert_eq!(std::fs::read(&target).unwrap(), b"fremd");
        assert_eq!(std::fs::read(&prepared).unwrap(), b"neu");
    }

    #[test]
    fn best_effort_replace_meldet_mehrdeutigen_readback_als_unklar() {
        let vfs = ScriptedCommitVfs::new(
            vec![
                Ok(commit_listing(
                    &[
                        (".ziel.txt.doppeldecker-fileop-tmp-1-1", false),
                        ("ziel.txt", false),
                    ],
                    true,
                )),
                Ok(commit_listing(
                    &[
                        (".ziel.txt.doppeldecker-fileop-tmp-1-1", false),
                        ("ZIEL.TXT", false),
                        ("ziel.txt", false),
                    ],
                    true,
                )),
            ],
            Ok(()),
        );
        let error = best_effort_replace_file(
            &vfs,
            Path::new(TEMP),
            Path::new("/pane/ziel.txt"),
            None,
            Some(0),
            None,
        )
        .unwrap_err();
        assert_eq!(error_code(&error), ErrorCode::OutcomeUnclear);
        assert_eq!(vfs.mutation_count(), 1);
    }

    #[test]
    fn best_effort_replace_akzeptiert_ohne_temp_nur_einen_zieltreffer() {
        let vfs = ScriptedCommitVfs::new(
            vec![
                Ok(commit_listing(
                    &[
                        (".ziel.txt.doppeldecker-fileop-tmp-1-1", false),
                        ("ziel.txt", false),
                    ],
                    true,
                )),
                Ok(commit_listing(
                    &[("ZIEL.TXT", false), ("ziel.txt", false)],
                    true,
                )),
            ],
            Ok(()),
        );

        let error = best_effort_replace_file(
            &vfs,
            Path::new(TEMP),
            Path::new("/pane/ziel.txt"),
            None,
            Some(0),
            None,
        )
        .unwrap_err();

        assert_eq!(error_code(&error), ErrorCode::OutcomeUnclear);
        assert_eq!(vfs.mutation_count(), 1);
    }

    #[test]
    fn best_effort_replace_verlangt_den_erwarteten_inhalts_hash() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ziel.txt");
        std::fs::write(&path, b"tatsaechlicher Inhalt").unwrap();
        let vfs = crate::LocalVfs::new();
        let error = verify_replaced_content(
            &vfs,
            &path,
            Some(*blake3::hash(b"erwarteter Inhalt").as_bytes()),
        )
        .unwrap_err();
        assert_eq!(error_code(&error), ErrorCode::OutcomeUnclear);
    }

    #[test]
    fn best_effort_replace_verweigert_typkonflikte_vor_der_ausfuehrung() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source_root = root.join("quelle");
        let target_root = root.join("ziel");
        std::fs::create_dir(&source_root).unwrap();
        std::fs::create_dir(&target_root).unwrap();
        std::fs::create_dir(source_root.join("konflikt")).unwrap();
        std::fs::write(source_root.join("konflikt/kind.txt"), b"neu").unwrap();
        std::fs::write(target_root.join("konflikt"), b"alt").unwrap();
        let vfs = crate::LocalVfs::new();
        let error = validate_best_effort_file_replacements(
            &vfs,
            &vfs,
            &target_root,
            &[source_root.join("konflikt")],
        )
        .unwrap_err();
        assert_eq!(error_code(&error), ErrorCode::Unsupported);
        assert_eq!(std::fs::read(target_root.join("konflikt")).unwrap(), b"alt");
    }

    #[test]
    fn best_effort_merging_ignores_a_skipped_source_symlink() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let source = root.join("source/folder");
        let target = root.join("target/folder");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::create_dir_all(&target).unwrap();
        std::os::unix::fs::symlink("missing.txt", source.join("skipped.txt")).unwrap();
        std::fs::write(target.join("skipped.txt"), b"keep original").unwrap();
        let vfs = crate::LocalVfs::new();

        assert!(find_recursive_conflicts(&vfs, &vfs, target.parent().unwrap(), std::slice::from_ref(&source)).unwrap().is_empty());
        validate_best_effort_file_replacements(&vfs, &vfs, target.parent().unwrap(), &[source]).unwrap();
        assert_eq!(std::fs::read(target.join("skipped.txt")).unwrap(), b"keep original");
    }

    #[test]
    fn best_effort_commit_stoppt_bei_spaeter_kollision_ohne_mutation() {
        let vfs = ScriptedCommitVfs::new(
            vec![Ok(commit_listing(
                &[
                    (".ziel.txt.doppeldecker-fileop-tmp-1-1", false),
                    ("ziel.txt", false),
                ],
                true,
            ))],
            Ok(()),
        );
        let error =
            best_effort_commit_new(&vfs, Path::new(TEMP), Path::new("/pane/ziel.txt"), None)
                .unwrap_err();
        assert_eq!(error_code(&error), ErrorCode::AlreadyExists);
        assert_eq!(vfs.mutation_count(), 0);
    }

    #[test]
    fn best_effort_commit_stoppt_bei_casefold_kollision() {
        let vfs = ScriptedCommitVfs::new(
            vec![Ok(commit_listing(
                &[
                    (".ziel.txt.doppeldecker-fileop-tmp-1-1", false),
                    ("ZIEL.TXT", false),
                ],
                true,
            ))],
            Ok(()),
        );
        let error =
            best_effort_commit_new(&vfs, Path::new(TEMP), Path::new("/pane/ziel.txt"), None)
                .unwrap_err();
        assert_eq!(error_code(&error), ErrorCode::AlreadyExists);
        assert_eq!(vfs.mutation_count(), 0);
    }

    #[test]
    fn best_effort_commit_belegt_erfolg_per_listing_readback() {
        let vfs = ScriptedCommitVfs::new(
            vec![
                Ok(commit_listing(
                    &[(".ziel.txt.doppeldecker-fileop-tmp-1-1", false)],
                    true,
                )),
                Ok(commit_listing(&[("ziel.txt", false)], true)),
            ],
            Ok(()),
        );
        best_effort_commit_new(&vfs, Path::new(TEMP), Path::new("/pane/ziel.txt"), None).unwrap();
        assert_eq!(vfs.mutation_count(), 1);
    }

    #[test]
    fn best_effort_commit_prueft_den_tatsaechlichen_tempelternordner() {
        for temp_remains in [false, true] {
            let temp = Path::new("/private-stage/temp");
            let vfs = ScriptedCommitVfs::new(
                vec![
                    Ok(commit_listing(&[], true)),
                    Ok(commit_listing(&[("temp", false)], true)),
                    Ok(commit_listing(&[("ziel.txt", false)], true)),
                    Ok(commit_listing(
                        if temp_remains {
                            &[("temp", false)]
                        } else {
                            &[]
                        },
                        true,
                    )),
                ],
                Ok(()),
            );
            let result = best_effort_commit_new(&vfs, temp, Path::new("/pane/ziel.txt"), None);
            assert_eq!(vfs.mutation_count(), 1);
            if temp_remains {
                assert_eq!(error_code(&result.unwrap_err()), ErrorCode::OutcomeUnclear);
            } else {
                result.unwrap();
            }
        }
    }

    #[test]
    fn best_effort_ersetzen_prueft_temp_und_ziel_in_getrennten_eltern() {
        let vfs = ScriptedCommitVfs::new(
            vec![
                Ok(commit_listing(&[("ziel.txt", false)], true)),
                Ok(commit_listing(&[("temp", false)], true)),
                Ok(commit_listing(&[("ziel.txt", false)], true)),
                Ok(commit_listing(&[], true)),
            ],
            Ok(()),
        );
        best_effort_replace_file(
            &vfs,
            Path::new("/private-stage/temp"),
            Path::new("/pane/ziel.txt"),
            None,
            Some(0),
            None,
        )
        .unwrap();
        assert_eq!(vfs.mutation_count(), 1);
    }

    #[test]
    fn best_effort_neunamencommit_akzeptiert_keinen_gleich_grossen_fremdinhalt() {
        let mut before = commit_listing(&[(".ziel.txt.doppeldecker-fileop-tmp-1-1", false)], true);
        before.entries[0].entry.size = 4;
        let mut after = commit_listing(&[("ziel.txt", false)], true);
        after.entries[0].entry.size = 4;
        let vfs =
            ScriptedCommitVfs::new(vec![Ok(before), Ok(after)], Ok(())).with_read_content(b"FREMD");

        let error = commit_temp_file(TempFileCommitRequest {
            dst: &vfs,
            temp_path: Path::new(TEMP),
            dst_path: Path::new("/pane/ziel.txt"),
            sandbox: &None,
            replace_existing: false,
            expected_replacement: None,
            expected_size: Some(4),
            expected_hash: Some(*blake3::hash(b"ECHT").as_bytes()),
        })
        .unwrap_err();

        assert_eq!(error_code(&error), ErrorCode::OutcomeUnclear);
        assert_eq!(vfs.mutation_count(), 1);
    }

    #[test]
    fn best_effort_commit_meldet_unveraenderten_bestand_trotz_servermeldung() {
        let vfs = ScriptedCommitVfs::new(
            vec![
                Ok(commit_listing(
                    &[(".ziel.txt.doppeldecker-fileop-tmp-1-1", false)],
                    true,
                )),
                Ok(commit_listing(
                    &[(".ziel.txt.doppeldecker-fileop-tmp-1-1", false)],
                    true,
                )),
            ],
            Ok(()),
        );
        let error =
            best_effort_commit_new(&vfs, Path::new(TEMP), Path::new("/pane/ziel.txt"), None)
                .unwrap_err();
        assert_eq!(error_code(&error), ErrorCode::InvalidData);
        assert_eq!(vfs.mutation_count(), 1);
    }
