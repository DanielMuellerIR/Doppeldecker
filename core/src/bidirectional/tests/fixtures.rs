    fn fixture_queue(baseline: &Path) -> crate::OperationQueue {
        strict_test_queue(baseline)
    }

    fn prepare_local_bidirectional(
        pair_id: PairId,
        pair_name: &str,
        left: &Path,
        right: &Path,
        baseline_path: &Path,
    ) -> io::Result<PreparedLocalBidirectionalRun> {
        super::prepare_local_bidirectional_with_decisions_bound_for_queue(
            &fixture_queue(baseline_path),
            pair_id,
            pair_name,
            left,
            right,
            baseline_path,
            &[],
            None,
        )
    }
    fn prepare_local_bidirectional_with_decisions(
        pair_id: PairId,
        pair_name: &str,
        left: &Path,
        right: &Path,
        baseline_path: &Path,
        resolutions: &[ConflictResolution],
    ) -> io::Result<PreparedLocalBidirectionalRun> {
        super::prepare_local_bidirectional_with_decisions_bound_for_queue(
            &fixture_queue(baseline_path),
            pair_id,
            pair_name,
            left,
            right,
            baseline_path,
            resolutions,
            None,
        )
    }
    fn prepare_local_bidirectional_with_decisions_bound(
        pair_id: PairId,
        pair_name: &str,
        left: &Path,
        right: &Path,
        baseline_path: &Path,
        resolutions: &[ConflictResolution],
        expected_unresolved_digest: Option<[u8; 32]>,
    ) -> io::Result<PreparedLocalBidirectionalRun> {
        super::prepare_local_bidirectional_with_decisions_bound_for_queue(
            &fixture_queue(baseline_path),
            pair_id,
            pair_name,
            left,
            right,
            baseline_path,
            resolutions,
            expected_unresolved_digest,
        )
    }
    fn prepare_provider_bidirectional_with_decisions(
        pair_id: PairId,
        pair_name: &str,
        left: crate::ProviderEndpoint,
        right: crate::ProviderEndpoint,
        baseline_path: &Path,
        resolutions: &[ConflictResolution],
    ) -> io::Result<PreparedProviderBidirectionalRun> {
        super::prepare_provider_bidirectional_with_decisions_bound_for_queue(
            &fixture_queue(baseline_path),
            pair_id,
            pair_name,
            left,
            right,
            baseline_path,
            resolutions,
            None,
        )
    }

    fn plan_provider_bidirectional(
        pair_id: PairId,
        left: &crate::ProviderEndpoint,
        right: &crate::ProviderEndpoint,
        baseline_path: &Path,
        resolutions: &[ConflictResolution],
    ) -> io::Result<ProviderBidirectionalPlanPreview> {
        super::plan_provider_bidirectional_for_queue(
            &fixture_queue(baseline_path),
            pair_id,
            left,
            right,
            baseline_path,
            resolutions,
        )
    }
    fn prepare_resume_local_bidirectional(
        pair_name: &str,
        left: &Path,
        right: &Path,
        baseline_path: &Path,
    ) -> io::Result<PreparedLocalBidirectionalRun> {
        super::prepare_resume_local_bidirectional_for_queue(
            &fixture_queue(baseline_path),
            pair_name,
            left,
            right,
            baseline_path,
        )
    }
    fn prepare_resume_provider_bidirectional(
        pair_name: &str,
        left: crate::ProviderEndpoint,
        right: crate::ProviderEndpoint,
        baseline_path: &Path,
    ) -> io::Result<PreparedProviderBidirectionalRun> {
        super::prepare_resume_provider_bidirectional_for_queue(
            &fixture_queue(baseline_path),
            pair_name,
            left,
            right,
            baseline_path,
        )
    }
    fn prepare_local_bidirectional_rollback(
        pair_name: &str,
        left: &Path,
        right: &Path,
        baseline_path: &Path,
    ) -> io::Result<PreparedLocalBidirectionalRollback> {
        super::prepare_local_bidirectional_rollback_for_queue(
            &fixture_queue(baseline_path),
            pair_name,
            left,
            right,
            baseline_path,
        )
    }
    fn prepare_provider_bidirectional_rollback(
        pair_name: &str,
        left: crate::ProviderEndpoint,
        right: crate::ProviderEndpoint,
        baseline_path: &Path,
    ) -> io::Result<PreparedProviderBidirectionalRollback> {
        super::prepare_provider_bidirectional_rollback_for_queue(
            &fixture_queue(baseline_path),
            pair_name,
            left,
            right,
            baseline_path,
        )
    }
    fn prepare_sftp_bidirectional_with_decisions(
        pair_id: PairId,
        pair_name: &str,
        left: crate::ProviderEndpoint,
        right: crate::ProviderEndpoint,
        baseline_path: &Path,
        resolutions: &[ConflictResolution],
    ) -> io::Result<PreparedProviderBidirectionalRun> {
        super::prepare_provider_bidirectional_with_decisions_bound_for_queue(
            &fixture_queue(baseline_path),
            pair_id,
            pair_name,
            left,
            right,
            baseline_path,
            resolutions,
            None,
        )
    }
    fn prepare_resume_sftp_bidirectional(
        pair_name: &str,
        left: crate::ProviderEndpoint,
        right: crate::ProviderEndpoint,
        baseline_path: &Path,
    ) -> io::Result<PreparedProviderBidirectionalRun> {
        super::prepare_resume_provider_bidirectional_for_queue(
            &fixture_queue(baseline_path),
            pair_name,
            left,
            right,
            baseline_path,
        )
    }
    fn prepare_sftp_bidirectional_rollback(
        pair_name: &str,
        left: crate::ProviderEndpoint,
        right: crate::ProviderEndpoint,
        baseline_path: &Path,
    ) -> io::Result<PreparedProviderBidirectionalRollback> {
        super::prepare_provider_bidirectional_rollback_for_queue(
            &fixture_queue(baseline_path),
            pair_name,
            left,
            right,
            baseline_path,
        )
    }
    use crate::remote::{SftpHostKeyPin, SftpRootIdentity, SftpServerIdentity};
    use crate::vfs::LocalVfs;
    use std::os::unix::fs::PermissionsExt;
    use tempfile::TempDir;

    struct SnapshotFaultVfs {
        inner: LocalVfs,
        payload: Option<Vec<u8>>,
        bytes_read: Arc<std::sync::atomic::AtomicUsize>,
        failed_sync: Option<PathBuf>,
        scan_failure: Option<&'static str>,
        on_root: Option<Arc<dyn Fn() + Send + Sync>>,
    }

    struct CountedReader {
        reader: std::io::Cursor<Vec<u8>>,
        bytes_read: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl Read for CountedReader {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let count = self.reader.read(buffer)?;
            self.bytes_read
                .fetch_add(count, std::sync::atomic::Ordering::SeqCst);
            Ok(count)
        }
    }

    impl Vfs for SnapshotFaultVfs {
        fn exists(&self, path: &Path) -> bool {
            self.inner.exists(path)
        }
        fn is_local(&self) -> bool {
            true
        }
        fn open_read(&self, path: &Path) -> io::Result<Box<dyn Read + Send>> {
            match &self.payload {
                Some(payload) => Ok(Box::new(CountedReader {
                    reader: std::io::Cursor::new(payload.clone()),
                    bytes_read: self.bytes_read.clone(),
                })),
                None => self.inner.open_read(path),
            }
        }
        fn sync_dir(&self, path: &Path) -> io::Result<()> {
            if self.failed_sync.as_deref() == Some(path) {
                return Err(io::Error::other("erzwungener Namespace-fsync-Fehler"));
            }
            self.inner.sync_dir(path)
        }
        fn list(&self, path: &Path) -> io::Result<Vec<Entry>> {
            self.inner.list(path)
        }
        fn list_complete(&self, path: &Path) -> io::Result<CompleteDirectoryListing> {
            if self.scan_failure == Some("listing") {
                return Err(crate::error::with_recovery_paths(
                    crate::coded_error(
                        io::ErrorKind::UnexpectedEof,
                        crate::ErrorCode::ConnectionLost,
                        "Testverbindung abgebrochen",
                    ),
                    &["fixture/recovery".to_owned()],
                ));
            }
            self.inner.list_complete(path)
        }
        fn stat(&self, path: &Path) -> io::Result<Entry> {
            self.inner.stat(path)
        }
        fn create_dir_all(&self, path: &Path) -> io::Result<()> {
            self.inner.create_dir_all(path)
        }
        fn create_dir(&self, path: &Path) -> io::Result<()> {
            self.inner.create_dir(path)
        }
        fn open_write(&self, path: &Path) -> io::Result<Box<dyn Write + Send>> {
            self.inner.open_write(path)
        }
        fn open_write_new(&self, path: &Path) -> io::Result<Box<dyn Write + Send>> {
            self.inner.open_write_new(path)
        }
        fn sync_file(&self, path: &Path) -> io::Result<()> {
            if self.failed_sync.as_deref() == Some(path) {
                return Err(io::Error::other("erzwungener Datei-fsync-Fehler"));
            }
            self.inner.sync_file(path)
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
        fn remove_dir(&self, path: &Path) -> io::Result<()> {
            self.inner.remove_dir(path)
        }
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            self.inner.rename(from, to)
        }
        fn rename_noreplace(&self, from: &Path, to: &Path) -> io::Result<()> {
            self.inner.rename_noreplace(from, to)
        }
        fn root_identity(&self, path: &Path) -> io::Result<RootIdentity> {
            if let Some(hook) = &self.on_root {
                hook();
            }
            if self.scan_failure == Some("root") {
                return Err(crate::error::with_recovery_paths(
                    crate::coded_error(
                        io::ErrorKind::UnexpectedEof,
                        crate::ErrorCode::ConnectionLost,
                        "Testverbindung abgebrochen",
                    ),
                    &["fixture/recovery".to_owned()],
                ));
            }
            self.inner.root_identity(path)
        }
        fn local_root_identity(&self, path: &Path) -> io::Result<LocalRootIdentity> {
            self.inner.local_root_identity(path)
        }
    }
