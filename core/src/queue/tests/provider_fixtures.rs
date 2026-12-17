    struct QueueConflictRaceVfs {
        inner: LocalVfs,
        namespace: Mutex<()>,
        attack: bool,
        attack_path: Mutex<Option<PathBuf>>,
        conditional_calls: AtomicUsize,
        two_parent_support: AtomicBool,
        manifest_attack_before_rename: AtomicBool,
        displaced: Mutex<Option<PathBuf>>,
        cancel_after_rename: Mutex<Option<Cancel>>,
        cancel_during_proof: Mutex<Option<Cancel>>,
        quarantine_base_create_failure: Mutex<Option<QuarantineRunCreateFailure>>,
        quarantine_run_create_failure: Mutex<Option<QuarantineRunCreateFailure>>,
        fail_sync_path: Mutex<Option<PathBuf>>,
        parent_attack: Mutex<Option<QuarantineParentAttack>>,
        parent_displaced_path: Mutex<Option<PathBuf>>,
        parent_replacement_path: Mutex<Option<PathBuf>>,
    }

    impl QueueConflictRaceVfs {
        fn new(attack: bool) -> Self {
            Self {
                inner: LocalVfs::new(),
                namespace: Mutex::new(()),
                attack,
                attack_path: Mutex::new(None),
                conditional_calls: AtomicUsize::new(0),
                two_parent_support: AtomicBool::new(true),
                manifest_attack_before_rename: AtomicBool::new(false),
                displaced: Mutex::new(None),
                cancel_after_rename: Mutex::new(None),
                cancel_during_proof: Mutex::new(None),
                quarantine_base_create_failure: Mutex::new(None),
                quarantine_run_create_failure: Mutex::new(None),
                fail_sync_path: Mutex::new(None),
                parent_attack: Mutex::new(None),
                parent_displaced_path: Mutex::new(None),
                parent_replacement_path: Mutex::new(None),
            }
        }

        fn arm_attack(&self, path: &Path) {
            *self.attack_path.lock().unwrap() = Some(path.to_path_buf());
        }

        fn disable_two_parent_contract(&self) {
            self.two_parent_support.store(false, Ordering::SeqCst);
        }

        fn attack_manifest_before_next_rename(&self) {
            self.manifest_attack_before_rename
                .store(true, Ordering::SeqCst);
        }

        fn cancel_after_next_rename(&self, cancel: &Cancel) {
            *self.cancel_after_rename.lock().unwrap() = Some(cancel.clone());
        }

        fn cancel_while_hashing_proof(&self, cancel: &Cancel) {
            *self.cancel_during_proof.lock().unwrap() = Some(cancel.clone());
        }

        fn fail_quarantine_run_create(&self, failure: QuarantineRunCreateFailure) {
            *self.quarantine_run_create_failure.lock().unwrap() = Some(failure);
        }

        fn fail_quarantine_base_create(&self, failure: QuarantineRunCreateFailure) {
            *self.quarantine_base_create_failure.lock().unwrap() = Some(failure);
        }

        fn fail_sync_at(&self, path: &Path) {
            *self.fail_sync_path.lock().unwrap() = Some(path.to_path_buf());
        }

        fn arm_parent_attack(&self, attack: QuarantineParentAttack) {
            *self.parent_attack.lock().unwrap() = Some(attack);
        }

        fn swap_armed_parent(&self, bound_parent: &Path) {
            let Some(attack) = self.parent_attack.lock().unwrap().take() else {
                return;
            };
            let components = bound_parent.components().collect::<Vec<_>>();
            let base_index = components
                .iter()
                .position(|component| {
                    component.as_os_str() == std::ffi::OsStr::new(".doppeldecker-quarantine")
                })
                .expect("gebundener Testparent muss unter der Quarantänebasis liegen");
            let path = match attack {
                QuarantineParentAttack::Base => components[..=base_index].iter().collect(),
                QuarantineParentAttack::Run => components[..=(base_index + 1)].iter().collect(),
                QuarantineParentAttack::BoundParent => bound_parent.to_path_buf(),
                QuarantineParentAttack::SourceParent => {
                    panic!("Quell-Elternangriff braucht beide gebundenen Eltern")
                }
            };
            let displaced = path.with_extension("gebundener-elternordner");
            std::fs::rename(&path, &displaced).unwrap();
            std::fs::create_dir(&path).unwrap();
            std::fs::write(path.join("fremd.txt"), b"fremder-elternordner").unwrap();
            *self.parent_replacement_path.lock().unwrap() = Some(path.clone());
            *self.parent_displaced_path.lock().unwrap() = Some(displaced);
        }

        fn swap_armed_parents(&self, source_parent: &Path, parked_parent: &Path) {
            let Some(attack) = self.parent_attack.lock().unwrap().take() else {
                return;
            };
            let path = if matches!(attack, QuarantineParentAttack::SourceParent) {
                source_parent.to_path_buf()
            } else {
                let components = parked_parent.components().collect::<Vec<_>>();
                let base_index = components
                    .iter()
                    .position(|component| {
                        component.as_os_str() == std::ffi::OsStr::new(".doppeldecker-quarantine")
                    })
                    .expect("Park-Elternordner muss unter der Quarantänebasis liegen");
                match attack {
                    QuarantineParentAttack::Base => components[..=base_index].iter().collect(),
                    QuarantineParentAttack::Run => components[..=(base_index + 1)].iter().collect(),
                    QuarantineParentAttack::BoundParent => parked_parent.to_path_buf(),
                    QuarantineParentAttack::SourceParent => unreachable!(),
                }
            };
            let displaced = path.with_extension("gebundener-elternordner");
            std::fs::rename(&path, &displaced).unwrap();
            std::fs::create_dir(&path).unwrap();
            std::fs::write(path.join("fremd.txt"), b"fremder-elternordner").unwrap();
            *self.parent_replacement_path.lock().unwrap() = Some(path.clone());
            *self.parent_displaced_path.lock().unwrap() = Some(displaced);
        }

        fn listed_proof(&self, path: &Path) -> io::Result<ProofListEntry> {
            let parent = path.parent().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Testpfad besitzt keinen Parent",
                )
            })?;
            let name = path.file_name().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "Testpfad besitzt keinen Namen")
            })?;
            self.inner
                .list_complete(parent)?
                .entries
                .into_iter()
                .find(|entry| entry.raw_name == name.as_encoded_bytes())
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Testbeleg fehlt"))
        }

        fn proof_matches(&self, path: &Path, expected: &ProofListEntry) -> bool {
            self.listed_proof(path).is_ok_and(|current| {
                current.provider_token == expected.provider_token
                    && current.entry.is_dir == expected.entry.is_dir
                    && current.entry.is_file == expected.entry.is_file
                    && current.entry.is_symlink == expected.entry.is_symlink
                    && current.entry.device == expected.entry.device
                    && current.entry.inode == expected.entry.inode
            })
        }

        fn is_quarantine_run(path: &Path) -> bool {
            path.parent().and_then(Path::file_name)
                == Some(std::ffi::OsStr::new(".doppeldecker-quarantine"))
        }

        fn create_quarantine_run_with_phase(
            &self,
            path: &Path,
        ) -> Option<Result<(), MutationFailure>> {
            let failure =
                if path.file_name() == Some(std::ffi::OsStr::new(".doppeldecker-quarantine")) {
                    self.quarantine_base_create_failure.lock().unwrap().take()
                } else if Self::is_quarantine_run(path) {
                    self.quarantine_run_create_failure.lock().unwrap().take()
                } else {
                    None
                }?;
            Some(match failure {
                QuarantineRunCreateFailure::Unchanged => {
                    Err(MutationFailure::Unchanged(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "erzwungene mutationsfreie Quarantänelauf-Absage",
                    )))
                }
                QuarantineRunCreateFailure::OutcomeUnclear => match self.inner.create_dir(path) {
                    Ok(()) => Err(MutationFailure::OutcomeUnclear(io::Error::new(
                        io::ErrorKind::ConnectionAborted,
                        "erzwungener Fehler nach sichtbarer Quarantänelauf-Anlage",
                    ))),
                    Err(error) => Err(MutationFailure::OutcomeUnclear(error)),
                },
            })
        }

        fn swap_conflict(&self, path: &Path) {
            if !self.attack
                || self
                    .attack_path
                    .lock()
                    .unwrap()
                    .as_deref()
                    .is_none_or(|target| target != path)
                || self.displaced.lock().unwrap().is_some()
            {
                return;
            }
            let displaced = path.parent().unwrap().join(".konflikt-vor-queue-rename");
            std::fs::rename(path, &displaced).unwrap();
            std::fs::write(path, b"fremder-konflikt").unwrap();
            *self.displaced.lock().unwrap() = Some(displaced);
        }
    }

    impl Vfs for QueueConflictRaceVfs {
        fn is_local(&self) -> bool {
            true
        }
        fn list(&self, path: &Path) -> io::Result<Vec<crate::Entry>> {
            self.inner.list(path)
        }
        fn list_complete(&self, path: &Path) -> io::Result<CompleteDirectoryListing> {
            let _namespace = self.namespace.lock().unwrap();
            self.inner.list_complete(path)
        }
        fn stat(&self, path: &Path) -> io::Result<crate::Entry> {
            self.inner.stat(path)
        }
        fn exists(&self, path: &Path) -> bool {
            self.inner.exists(path)
        }
        fn create_dir_all(&self, path: &Path) -> io::Result<()> {
            self.inner.create_dir_all(path)
        }
        fn create_dir(&self, path: &Path) -> io::Result<()> {
            if let Some(result) = self.create_quarantine_run_with_phase(path) {
                return result.map_err(|failure| match failure {
                    MutationFailure::Unchanged(error) | MutationFailure::OutcomeUnclear(error) => {
                        error
                    }
                });
            }
            self.inner.create_dir(path)
        }
        fn create_dir_with_removal_proof(
            &self,
            path: &Path,
        ) -> Result<Option<ProofListEntry>, MutationFailure> {
            let _namespace = self.namespace.lock().unwrap();
            if let Some(result) = self.create_quarantine_run_with_phase(path) {
                return result.map(|()| None);
            }
            self.inner
                .create_dir(path)
                .map_err(MutationFailure::Unchanged)?;
            self.listed_proof(path)
                .map(Some)
                .map_err(MutationFailure::OutcomeUnclear)
        }
        fn open_read(&self, path: &Path) -> io::Result<Box<dyn Read + Send>> {
            if let Some(cancel) = self.cancel_during_proof.lock().unwrap().take() {
                cancel.cancel();
            }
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
            if self.fail_sync_path.lock().unwrap().as_deref() == Some(path) {
                return Err(io::Error::other("erzwungener Quarantäne-Parent-Syncfehler"));
            }
            self.inner.sync_dir(path)
        }
        fn set_mtime(&self, path: &Path, mtime: i64) -> io::Result<()> {
            self.inner.set_mtime(path, mtime)
        }
        fn set_mode(&self, path: &Path, mode: u32) -> io::Result<()> {
            self.inner.set_mode(path, mode)
        }
        fn remove_file(&self, path: &Path) -> io::Result<()> {
            self.inner.remove_file(path)
        }
        fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
            self.inner.remove_dir_all(path)
        }
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            self.inner.rename(from, to)
        }
        fn rename_noreplace(&self, from: &Path, to: &Path) -> io::Result<()> {
            let _namespace = self.namespace.lock().unwrap();
            self.swap_conflict(from);
            let result = self.inner.rename_noreplace(from, to);
            if result.is_ok() {
                if let Some(cancel) = self.cancel_after_rename.lock().unwrap().take() {
                    cancel.cancel();
                }
            }
            result
        }
        fn rename_noreplace_if_matches(
            &self,
            from: &Path,
            to: &Path,
            expected: &ProofListEntry,
        ) -> io::Result<()> {
            let _namespace = self.namespace.lock().unwrap();
            self.conditional_calls.fetch_add(1, Ordering::SeqCst);
            // Austausch und Vergleich liegen in derselben simulierten
            // Provider-Namespace-Sperre. Der Test erfindet den Beleg damit nicht
            // erst nach der Mutation, sondern prüft genau den zuvor gebundenen
            // Eintrag unmittelbar vor der bedingten Wirkung.
            self.swap_conflict(from);
            let parent = from.parent().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Konflikt besitzt keinen Elternordner",
                )
            })?;
            let current = self
                .inner
                .list_complete(parent)?
                .entries
                .into_iter()
                .find(|entry| entry.raw_name == expected.raw_name);
            let matches = current.as_ref().is_some_and(|current| {
                current.provider_token == expected.provider_token
                    && current.entry.is_dir == expected.entry.is_dir
                    && current.entry.is_file == expected.entry.is_file
                    && current.entry.is_symlink == expected.entry.is_symlink
                    && current.entry.size == expected.entry.size
                    && current.entry.mtime == expected.entry.mtime
                    && current.entry.mode == expected.entry.mode
                    && current.entry.device == expected.entry.device
                    && current.entry.inode == expected.entry.inode
            });
            if !matches {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "Konfliktidentität änderte sich vor dem gebundenen Rename",
                ));
            }
            self.inner.rename_noreplace(from, to)
        }
        fn supports_rename_noreplace_if_matches(&self) -> bool {
            true
        }
        fn rename_noreplace_if_matches_in_bound_parent(
            &self,
            from: &Path,
            to: &Path,
            expected: &ProofListEntry,
            bound_parent: &Path,
            expected_parent: &ProofListEntry,
        ) -> io::Result<()> {
            let _namespace = self.namespace.lock().unwrap();
            self.conditional_calls.fetch_add(1, Ordering::SeqCst);
            self.swap_conflict(from);
            self.swap_armed_parent(bound_parent);
            if to.parent() != Some(bound_parent)
                || !self.proof_matches(from, expected)
                || !self.proof_matches(bound_parent, expected_parent)
            {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "Konflikt oder gebundener Quarantäne-Elternordner wurde ausgetauscht",
                ));
            }
            let result = self.inner.rename_noreplace(from, to);
            if result.is_ok() {
                if let Some(cancel) = self.cancel_after_rename.lock().unwrap().take() {
                    cancel.cancel();
                }
            }
            result
        }
        fn supports_rename_noreplace_if_matches_in_bound_parent(&self) -> bool {
            true
        }
        fn rename_noreplace_if_matches_in_bound_parents(
            &self,
            request: BoundParentsRenameRequest<'_>,
        ) -> io::Result<()> {
            let _namespace = self.namespace.lock().unwrap();
            self.conditional_calls.fetch_add(1, Ordering::SeqCst);
            self.swap_conflict(request.from);
            self.swap_armed_parents(request.from_parent, request.to_parent);
            if self
                .manifest_attack_before_rename
                .swap(false, Ordering::SeqCst)
            {
                let required = request
                    .required_content
                    .as_ref()
                    .expect("Manifestangriff braucht einen gebundenen Intent");
                let mut manifest: serde_json::Value =
                    serde_json::from_slice(&std::fs::read(required.path)?)?;
                manifest["records"] = serde_json::json!([]);
                std::fs::write(required.path, serde_json::to_vec_pretty(&manifest)?)?;
            }
            let content_matches = match request.required_content {
                Some(required) => crate::atomic_file::hash_vfs_file(&self.inner, required.path)
                    .is_ok_and(|actual| *actual.as_bytes() == required.digest),
                None => true,
            };
            if request.from.parent() != Some(request.from_parent)
                || request.to.parent() != Some(request.to_parent)
                || !self.proof_matches(request.from, request.expected)
                || self.inner.root_identity(request.from_parent)? != *request.expected_from_parent
                || self.inner.root_identity(request.to_parent)? != *request.expected_to_parent
                || !content_matches
            {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "Konflikt oder einer seiner beiden gebundenen Elternordner wurde ausgetauscht",
                ));
            }
            let result = self.inner.rename_noreplace(request.from, request.to);
            if result.is_ok() {
                if let Some(cancel) = self.cancel_after_rename.lock().unwrap().take() {
                    cancel.cancel();
                }
            }
            result
        }
        fn supports_rename_noreplace_if_matches_in_bound_parents(&self) -> bool {
            self.two_parent_support.load(Ordering::SeqCst)
        }
        fn replace_file_if_content_matches(
            &self,
            request: ConditionalContentReplaceRequest<'_>,
        ) -> Result<(), MutationFailure> {
            let _namespace = self.namespace.lock().unwrap();
            let current = std::fs::read(request.path).map_err(MutationFailure::Unchanged)?;
            if *blake3::hash(&current).as_bytes() != request.expected_digest {
                return Err(MutationFailure::Unchanged(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Manifestdigest änderte sich vor dem bedingten Austausch",
                )));
            }
            std::fs::write(request.path, request.replacement)
                .map_err(MutationFailure::OutcomeUnclear)
        }
        fn supports_replace_file_if_content_matches(&self) -> bool {
            true
        }
        fn supports_create_dir_with_removal_proof(&self) -> bool {
            true
        }
        fn root_identity(&self, path: &Path) -> io::Result<crate::RootIdentity> {
            self.inner.root_identity(path)
        }
    }
