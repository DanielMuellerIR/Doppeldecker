    #[cfg(target_os = "macos")]
    #[test]
    fn native_copy_weak_target_keeps_resource_source_and_allows_other_metadata_omissions() {
        for with_resource in [false, true] {
            let area = tempfile::tempdir().unwrap();
            let root = area.path().canonicalize().unwrap();
            let source = root.join("source");
            let target = root.join("target");
            std::fs::write(&source, b"plain payload").unwrap();
            std::fs::create_dir(&target).unwrap();
            let src = LocalVfs::rooted(&root).unwrap();
            let mut attributes = src.read_xattrs(&source).unwrap();
            attributes.push(crate::XattrValue {
                name: b"com.doppeldecker.test".to_vec(),
                value: b"attribute".to_vec(),
            });
            attributes.sort_by(|left, right| left.name.cmp(&right.name));
            src.write_xattrs_exact(&source, &attributes).unwrap();
            if with_resource {
                let mut fork = src
                    .open_fork_write_new(&source, crate::ForkKind::Resource)
                    .unwrap();
                fork.write_all(b"indispensable resource payload").unwrap();
            }
            // Dieser Adapter kann normalen Inhalt schreiben, besitzt aber keinen
            // nativen Kopieradapter. Genau das ist eine schwächere Zielfähigkeit.
            let dst = FileopsRaceVfs::different_remote_namespace();
            let stats = move_items(
                FileOperationRequest {
                    src: &src,
                    dst: &dst,
                    items: std::slice::from_ref(&source),
                    dst_dir: &target,
                    policy: OverwritePolicy::Skip,
                    sandbox: &Some(root.clone()),
                },
                &Cancel::new(),
                &mut |_| {},
            )
            .unwrap();
            assert_eq!(
                std::fs::read(target.join("source")).unwrap(),
                b"plain payload"
            );
            assert_eq!(stats.files, 1);
            assert!(stats
                .target_write_limitations
                .iter()
                .any(|note| note.contains("xattrs")));
            assert_eq!(stats.incomplete_resource_forks, u64::from(with_resource));
            assert_eq!(source.exists(), with_resource);
            assert_eq!(
                stats.retained_source_paths,
                if with_resource {
                    vec![source.to_string_lossy().into_owned()]
                } else {
                    vec![]
                }
            );
            if with_resource {
                assert_eq!(
                    std::fs::read(source.join("..namedfork/rsrc")).unwrap(),
                    b"indispensable resource payload"
                );
                assert!(stats
                    .target_write_limitations
                    .iter()
                    .any(|note| note.contains("Quelle") && note.contains("behalten")));
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn native_copy_move_rechecks_resource_at_both_ends_before_removal() {
        let area = tempfile::tempdir().unwrap();
        let root = area.path().canonicalize().unwrap();
        let source = root.join("source");
        let target = root.join("target");
        std::fs::write(&source, b"same plain bytes").unwrap();
        std::fs::create_dir(&target).unwrap();
        let vfs = LocalVfs::rooted(&root).unwrap();
        {
            let mut fork = vfs
                .open_fork_write_new(&source, crate::ForkKind::Resource)
                .unwrap();
            fork.write_all(b"original resource").unwrap();
        }
        let cancel = Cancel::new();
        let binding = bind_move_source(&vfs, &source, &cancel).unwrap();
        copy_items(
            FileOperationRequest {
                src: &vfs,
                dst: &vfs,
                items: std::slice::from_ref(&source),
                dst_dir: &target,
                policy: OverwritePolicy::Skip,
                sandbox: &Some(root.clone()),
            },
            &cancel,
            &mut |_| {},
        )
        .unwrap();
        verify_move_source_entry(&vfs, &source, &binding.entries[0], &cancel).unwrap();
        verify_move_destination(&vfs, &target.join("source"), &binding, &cancel).unwrap();
        std::fs::write(target.join("source/..namedfork/rsrc"), b"foreign resource").unwrap();
        assert!(verify_move_destination(&vfs, &target.join("source"), &binding, &cancel).is_err());
        std::fs::write(source.join("..namedfork/rsrc"), b"changed resource").unwrap();
        vfs.set_mtime(&source, binding.entries[0].mtime.unwrap())
            .unwrap();
        assert!(verify_move_source_entry(&vfs, &source, &binding.entries[0], &cancel).is_err());
        assert_eq!(std::fs::read(source).unwrap(), b"same plain bytes");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn move_creation_time_change_is_detected_before_source_removal() {
        let area = tempfile::tempdir().unwrap();
        let root = area.path().canonicalize().unwrap();
        let source = root.join("file");
        std::fs::write(&source, b"unchanged content").unwrap();
        let vfs = LocalVfs::rooted(&root).unwrap();
        let first = crate::vfs::FileCreationTime {
            seconds: 1_000_000_000,
            nanoseconds: 123_456_789,
        };
        vfs.set_creation_time(&source, first).unwrap();
        let binding = bind_move_source(&vfs, &source, &Cancel::new()).unwrap();
        verify_move_source_entry(&vfs, &source, &binding.entries[0], &Cancel::new()).unwrap();
        let before = vfs.stat(&source).unwrap();
        vfs.set_creation_time(
            &source,
            crate::vfs::FileCreationTime {
                nanoseconds: 987_654_321,
                ..first
            },
        )
        .unwrap();
        let after = vfs.stat(&source).unwrap();
        assert_eq!(
            (before.size, before.mtime, before.mode),
            (after.size, after.mtime, after.mode)
        );
        assert!(
            verify_move_source_entry(&vfs, &source, &binding.entries[0], &Cancel::new()).is_err()
        );
        assert_eq!(std::fs::read(&source).unwrap(), b"unchanged content");
    }

    #[test]
    fn copy_creation_time_unsupported_keeps_copy_available_and_reports_class_once() {
        let area = tempfile::tempdir().unwrap();
        let root = area.path().canonicalize().unwrap();
        let target = root.join("target");
        std::fs::create_dir(&target).unwrap();
        let items = [root.join("first"), root.join("second")];
        for item in &items {
            std::fs::write(item, b"synthetic content").unwrap();
        }
        let mut vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        vfs.creation_read_override = Some(crate::vfs::FileCreationTime {
            seconds: 1_000_000_000,
            nanoseconds: 942_123_456,
        });
        vfs.creation_write_error = Some(io::ErrorKind::Unsupported);
        vfs.swapped.store(true, Ordering::SeqCst);
        let mut actuals = FileOperationActuals::default();
        let stats = copy_items_inner(
            FileOperationRequest {
                src: &vfs,
                dst: &vfs,
                items: &items,
                dst_dir: &target,
                policy: OverwritePolicy::Skip,
                sandbox: &Some(root.clone()),
            },
            FileTransferBindings::default(),
            &Cancel::new(),
            &mut |_| {},
            &mut actuals,
        )
        .unwrap();
        assert_eq!(stats.files, 2);
        assert_eq!(vfs.creation_write_calls.load(Ordering::SeqCst), 2);
        for item in &items {
            assert_eq!(
                std::fs::read(item).unwrap(),
                std::fs::read(target.join(item.file_name().unwrap())).unwrap()
            );
        }
        assert_eq!(stats.target_write_limitations.len(), 1);
        assert!(stats.target_write_limitations[0].contains("Erstellungszeiten"));
        assert_eq!(
            actuals.target_write_limitations,
            stats.target_write_limitations
        );
    }

    #[test]
    fn copy_creation_time_failure_preserves_source_and_old_target_without_retry() {
        let area = tempfile::tempdir().unwrap();
        let root = area.path().canonicalize().unwrap();
        let source = root.join("file");
        let target = root.join("target");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(&source, b"new content").unwrap();
        std::fs::write(target.join("file"), b"old content").unwrap();
        let mut vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        vfs.creation_read_override = Some(crate::vfs::FileCreationTime {
            seconds: 1_000_000_000,
            nanoseconds: 942_123_456,
        });
        vfs.creation_write_error = Some(io::ErrorKind::Other);
        vfs.swapped.store(true, Ordering::SeqCst);
        let mut actuals = FileOperationActuals::default();
        let result = copy_items_inner(
            FileOperationRequest {
                src: &vfs,
                dst: &vfs,
                items: std::slice::from_ref(&source),
                dst_dir: &target,
                policy: OverwritePolicy::Overwrite,
                sandbox: &Some(root.clone()),
            },
            FileTransferBindings::default(),
            &Cancel::new(),
            &mut |_| {},
            &mut actuals,
        );
        assert!(result.is_err());
        assert_eq!(vfs.creation_write_calls.load(Ordering::SeqCst), 1);
        assert_eq!(std::fs::read(&source).unwrap(), b"new content");
        assert_eq!(std::fs::read(target.join("file")).unwrap(), b"old content");
        for entry in std::fs::read_dir(&target).unwrap() {
            let path = entry.unwrap().path();
            if path != target.join("file") {
                assert!(
                    actuals
                        .temp_recovery_paths
                        .contains(&path.to_string_lossy().into_owned()),
                    "Unbilanzierter Pfad {path:?}; Actuals {:?}",
                    actuals.temp_recovery_paths
                );
            }
        }
    }

    #[test]
    fn copy_mtime_preserves_nanoseconds_for_files_new_directories_and_merge_roots() {
        use crate::vfs::FileTimestamp;
        use std::os::unix::fs::MetadataExt;
        let area = tempfile::tempdir().unwrap();
        let root = area.path().canonicalize().unwrap();
        let source = root.join("source");
        let target = root.join("target");
        std::fs::create_dir_all(source.join("folder")).unwrap();
        std::fs::create_dir(&target).unwrap();
        std::fs::write(source.join("folder/file"), b"precise dates").unwrap();
        let vfs = LocalVfs::rooted(&root).unwrap();
        let time = FileTimestamp {
            seconds: 1_600_000_000,
            nanoseconds: 215_466_166,
        };
        for path in [source.join("folder/file"), source.join("folder")] {
            vfs.set_copy_mtime(&path, time).unwrap();
        }
        let copy = || {
            copy_items(
                FileOperationRequest {
                    src: &vfs,
                    dst: &vfs,
                    items: &[source.join("folder")],
                    dst_dir: &target,
                    policy: OverwritePolicy::Skip,
                    sandbox: &Some(root.clone()),
                },
                &Cancel::new(),
                &mut |_| {},
            )
            .unwrap()
        };
        assert_eq!(copy().files, 1);
        for path in [target.join("folder/file"), target.join("folder")] {
            let meta = std::fs::metadata(path).unwrap();
            assert_eq!(
                (meta.mtime(), meta.mtime_nsec()),
                (time.seconds, i64::from(time.nanoseconds))
            );
        }
        let own = FileTimestamp {
            seconds: time.seconds - 100,
            nanoseconds: 987_654_321,
        };
        vfs.set_copy_mtime(&target.join("folder"), own).unwrap();
        assert_eq!(copy().skipped, 1);
        assert_eq!(
            vfs.read_copy_mtime(
                &target.join("folder"),
                &vfs.stat(&target.join("folder")).unwrap()
            )
            .unwrap(),
            Some(own)
        );
    }

    #[test]
    fn copy_mtime_seconds_only_target_reports_precision_and_failure_preserves_old_target() {
        let area = tempfile::tempdir().unwrap();
        let root = area.path().canonicalize().unwrap();
        let source = root.join("file");
        let target = root.join("target");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(&source, b"new content").unwrap();
        let src = LocalVfs::rooted(&root).unwrap();
        src.set_copy_mtime(
            &source,
            crate::vfs::FileTimestamp {
                seconds: 1_600_000_000,
                nanoseconds: 942_123_456,
            },
        )
        .unwrap();
        let mut dst = FileopsRaceVfs::new(ForeignReplacementKind::File);
        dst.swapped.store(true, Ordering::SeqCst);
        let stats = copy_items(
            FileOperationRequest {
                src: &src,
                dst: &dst,
                items: std::slice::from_ref(&source),
                dst_dir: &target,
                policy: OverwritePolicy::Skip,
                sandbox: &Some(root.clone()),
            },
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(stats.files, 1);
        assert_eq!(
            stats
                .target_write_limitations
                .iter()
                .filter(|n| n.contains("sekundengenau"))
                .count(),
            1
        );
        std::fs::write(target.join("file"), b"old content").unwrap();
        dst.mtime_write_error = Some(io::ErrorKind::Other);
        assert!(copy_items(
            FileOperationRequest {
                src: &src,
                dst: &dst,
                items: std::slice::from_ref(&source),
                dst_dir: &target,
                policy: OverwritePolicy::Overwrite,
                sandbox: &Some(root.clone())
            },
            &Cancel::new(),
            &mut |_| {}
        )
        .is_err());
        assert_eq!(std::fs::read(&source).unwrap(), b"new content");
        assert_eq!(std::fs::read(target.join("file")).unwrap(), b"old content");
    }

    #[test]
    fn move_mtime_nanosecond_drift_is_detected_at_source_and_target_before_removal() {
        let area = tempfile::tempdir().unwrap();
        let root = area.path().canonicalize().unwrap();
        let source = root.join("file");
        let target = root.join("target");
        std::fs::write(&source, b"unchanged bytes").unwrap();
        std::fs::create_dir(&target).unwrap();
        let vfs = LocalVfs::rooted(&root).unwrap();
        let cancel = Cancel::new();
        let time = crate::vfs::FileTimestamp {
            seconds: 1_600_000_000,
            nanoseconds: 123_456_789,
        };
        vfs.set_copy_mtime(&source, time).unwrap();
        let binding = bind_move_source(&vfs, &source, &cancel).unwrap();
        copy_items(
            FileOperationRequest {
                src: &vfs,
                dst: &vfs,
                items: std::slice::from_ref(&source),
                dst_dir: &target,
                policy: OverwritePolicy::Skip,
                sandbox: &Some(root.clone()),
            },
            &cancel,
            &mut |_| {},
        )
        .unwrap();
        let dest = target.join("file");
        verify_move_source_entry(&vfs, &source, &binding.entries[0], &cancel).unwrap();
        verify_move_destination(&vfs, &dest, &binding, &cancel).unwrap();
        vfs.set_copy_mtime(
            &dest,
            crate::vfs::FileTimestamp {
                nanoseconds: 987_654_321,
                ..time
            },
        )
        .unwrap();
        assert!(verify_move_destination(&vfs, &dest, &binding, &cancel).is_err());
        vfs.set_copy_mtime(
            &source,
            crate::vfs::FileTimestamp {
                nanoseconds: 987_654_321,
                ..time
            },
        )
        .unwrap();
        assert_eq!(vfs.stat(&source).unwrap().mtime, Some(time.seconds));
        assert!(verify_move_source_entry(&vfs, &source, &binding.entries[0], &cancel).is_err());
        assert_eq!(std::fs::read(&source).unwrap(), b"unchanged bytes");
    }

    #[cfg(target_os = "macos")]
    struct UnlockCopies(Vec<PathBuf>);
    #[cfg(target_os = "macos")]
    impl Drop for UnlockCopies {
        fn drop(&mut self) {
            use std::os::fd::AsRawFd;
            for path in &self.0 {
                if let Ok(file) = std::fs::File::open(path) {
                    // SAFETY: file hält den gültigen Deskriptor bis zur Rückkehr.
                    unsafe {
                        libc::fchflags(file.as_raw_fd(), 0);
                    }
                    if file.metadata().is_ok_and(|metadata| metadata.is_dir()) {
                        use std::os::unix::fs::PermissionsExt as _;
                        let _ = file.set_permissions(std::fs::Permissions::from_mode(0o700));
                    }
                }
            }
        }
    }

    #[cfg(target_os = "macos")]
    fn make_test_file_immutable(path: &Path) {
        use std::os::fd::AsRawFd;
        let file = std::fs::File::open(path).unwrap();
        // SAFETY: file hält den gültigen Deskriptor bis zur Rückkehr.
        let result = unsafe { libc::fchflags(file.as_raw_fd(), libc::UF_IMMUTABLE) };
        assert_eq!(result, 0);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn native_copy_locked_files_and_new_directories_finish_after_commit_and_preserve_metadata() {
        use std::os::darwin::fs::MetadataExt as _;
        use std::os::unix::fs::MetadataExt;
        let area = tempfile::tempdir().unwrap();
        let root = area.path().canonicalize().unwrap();
        let folder = root.join("source");
        let target = root.join("target");
        let replacement = root.join("replacement");
        std::fs::create_dir(&folder).unwrap();
        std::fs::create_dir(&target).unwrap();
        std::fs::create_dir(&replacement).unwrap();
        let file = folder.join("file");
        std::fs::write(&file, b"locked source data").unwrap();
        std::fs::write(replacement.join("file"), b"old replaceable data").unwrap();
        let _cleanup = UnlockCopies(vec![
            file.clone(),
            folder.clone(),
            target.join("source/file"),
            target.join("source"),
            replacement.join("file"),
        ]);
        let vfs = LocalVfs::rooted(&root).unwrap();
        {
            let mut fork = vfs
                .open_fork_write_new(&file, crate::ForkKind::Resource)
                .unwrap();
            fork.write_all(b"essential locked resource").unwrap();
        }
        let time = crate::vfs::FileTimestamp {
            seconds: 1_600_000_000,
            nanoseconds: 215_466_166,
        };
        for path in [&file, &folder] {
            vfs.set_copy_mtime(path, time).unwrap();
            vfs.set_mode(path, if path == &file { 0o640 } else { 0o555 })
                .unwrap();
            make_test_file_immutable(path);
        }
        let original = std::fs::metadata(&file).unwrap();
        for (items, destination, policy) in [
            (vec![folder.clone()], target.clone(), OverwritePolicy::Skip),
            (
                vec![file.clone()],
                replacement.clone(),
                OverwritePolicy::Overwrite,
            ),
        ] {
            let stats = copy_items(
                FileOperationRequest {
                    src: &vfs,
                    dst: &vfs,
                    items: &items,
                    dst_dir: &destination,
                    policy,
                    sandbox: &Some(root.clone()),
                },
                &Cancel::new(),
                &mut |_| {},
            )
            .unwrap();
            assert_eq!(stats.files, 1);
            assert!(
                stats.temp_recovery_paths.is_empty(),
                "{:?}",
                stats.temp_recovery_paths
            );
            assert!(
                stats.target_write_limitations.is_empty(),
                "{:?}",
                stats.target_write_limitations
            );
        }
        for path in [target.join("source/file"), replacement.join("file")] {
            let actual = std::fs::metadata(&path).unwrap();
            assert_eq!(actual.st_flags() & libc::UF_IMMUTABLE, libc::UF_IMMUTABLE);
            assert_eq!(
                (
                    actual.mode(),
                    actual.uid(),
                    actual.gid(),
                    actual.mtime(),
                    actual.mtime_nsec()
                ),
                (
                    original.mode(),
                    original.uid(),
                    original.gid(),
                    time.seconds,
                    i64::from(time.nanoseconds)
                )
            );
            assert_eq!(
                (actual.st_birthtime(), actual.st_birthtime_nsec()),
                (original.st_birthtime(), original.st_birthtime_nsec())
            );
            assert_eq!(std::fs::read(&path).unwrap(), b"locked source data");
            assert_eq!(
                std::fs::read(path.join("..namedfork/rsrc")).unwrap(),
                b"essential locked resource"
            );
        }
        let copied_folder = std::fs::metadata(target.join("source")).unwrap();
        assert_eq!(
            copied_folder.st_flags() & libc::UF_IMMUTABLE,
            libc::UF_IMMUTABLE
        );
        assert_eq!(
            (copied_folder.mtime(), copied_folder.mtime_nsec()),
            (time.seconds, i64::from(time.nanoseconds))
        );
        assert_eq!(std::fs::read(file).unwrap(), b"locked source data");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn native_locked_completion_rejects_replaced_pane_root_with_retained_target_parent() {
        use std::os::{darwin::fs::MetadataExt as _, unix::fs::PermissionsExt};
        let area = tempfile::tempdir().unwrap();
        let root = area.path().canonicalize().unwrap();
        let pane = root.join("pane");
        let parent = pane.join("target");
        std::fs::create_dir(&pane).unwrap();
        std::fs::set_permissions(&pane, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::create_dir(&parent).unwrap();
        let source = root.join("source");
        let destination = parent.join("file");
        std::fs::write(&source, b"committed bytes").unwrap();
        let _cleanup = UnlockCopies(vec![source.clone(), destination.clone()]);
        make_test_file_immutable(&source);
        let src = LocalVfs::rooted(&root).unwrap();
        let source_metadata = src
            .read_copy_metadata(&source, &src.stat(&source).unwrap(), &Cancel::new())
            .unwrap()
            .unwrap();
        let dst = LocalVfs::rooted(&pane).unwrap();
        let scoped = dst
            .staging_scope(&destination, Some(&root))
            .unwrap()
            .unwrap();
        assert!(scoped.has_private_staging());
        let staging_name = scoped
            .staging_recovery_path()
            .unwrap()
            .file_name()
            .unwrap()
            .to_owned();
        let sandbox = Some(root.clone());
        let mut created =
            create_fileop_temp_with_metadata(scoped.as_ref(), &destination, &sandbox, true)
                .unwrap_or_else(|failure| panic!("{}", failure.error));
        created.writer.write_all(b"committed bytes").unwrap();
        drop(created.writer);
        commit_temp_file_with_phase(
            TempFileCommitRequest {
                dst: scoped.as_ref(),
                temp_path: &created.path,
                dst_path: &destination,
                sandbox: &sandbox,
                replace_existing: false,
                expected_replacement: None,
                expected_size: Some(15),
                expected_hash: None,
            },
            Some(&Cancel::new()),
        )
        .unwrap_or_else(|_| panic!("Kopiercommit muss vor dem Rootaustausch gelingen"));
        std::fs::rename(&pane, root.join("pane-old")).unwrap();
        std::fs::create_dir(&pane).unwrap();
        std::fs::rename(root.join("pane-old/target"), &parent).unwrap();
        std::fs::rename(
            root.join("pane-old").join(&staging_name),
            pane.join(&staging_name),
        )
        .unwrap();
        assert!(!scoped.anchor_is_current().unwrap());
        let error = scoped
            .finish_copy_metadata(
                &destination,
                &source_metadata,
                created.metadata.as_ref().unwrap(),
            )
            .unwrap_err();
        assert_eq!(error_code(&error), ErrorCode::PlanDrift);
        assert_eq!(
            std::fs::metadata(&destination).unwrap().st_flags() & libc::UF_IMMUTABLE,
            0
        );
        assert_eq!(std::fs::read(&destination).unwrap(), b"committed bytes");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn native_locked_completion_error_keeps_committed_effect_and_move_source_without_temp_cleanup()
    {
        let area = tempfile::tempdir().unwrap();
        let root = area.path().canonicalize().unwrap();
        let source = root.join("file");
        let target = root.join("target");
        std::fs::write(&source, b"already committed content").unwrap();
        std::fs::create_dir(&target).unwrap();
        let _cleanup = UnlockCopies(vec![source.clone()]);
        make_test_file_immutable(&source);
        let src = LocalVfs::rooted(&root).unwrap();
        let mut dst = FileopsRaceVfs::new(ForeignReplacementKind::File);
        dst.fail_copy_finish = true;
        dst.swapped.store(true, Ordering::SeqCst);
        dst.use_best_effort_commit();
        let mut actuals = FileOperationActuals::default();
        let mut files_done = 0;
        let error = move_items_with_conflict_proofs_tracked(
            FileOperationRequest {
                src: &src,
                dst: &dst,
                items: std::slice::from_ref(&source),
                dst_dir: &target,
                policy: OverwritePolicy::Skip,
                sandbox: &Some(root.clone()),
            },
            &[],
            &Cancel::new(),
            &mut |progress| files_done = progress.files_done,
            &mut actuals,
        )
        .unwrap_err();
        assert_eq!(error_code(&error), ErrorCode::OutcomeUnclear);
        assert_eq!(actuals.target_copy_new_best_effort, Some(true));
        assert_eq!(actuals.source_removal_best_effort, Some(false));
        assert_eq!(files_done, 1);
        assert_eq!(
            std::fs::read(&source).unwrap(),
            b"already committed content"
        );
        assert_eq!(
            std::fs::read(target.join("file")).unwrap(),
            b"already committed content"
        );
        assert!(crate::error::recovery_paths(&error)
            .contains(&target.join("file").to_string_lossy().into_owned()));
        assert_eq!(std::fs::read_dir(&target).unwrap().count(), 1);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn native_copy_locked_source_without_target_adapter_keeps_content_and_reports_lock_omission() {
        use std::os::darwin::fs::MetadataExt as _;
        let area = tempfile::tempdir().unwrap();
        let root = area.path().canonicalize().unwrap();
        let source = root.join("file");
        let target = root.join("target");
        std::fs::write(&source, b"locked bytes").unwrap();
        std::fs::create_dir(&target).unwrap();
        let _cleanup = UnlockCopies(vec![source.clone()]);
        make_test_file_immutable(&source);
        let src = LocalVfs::rooted(&root).unwrap();
        let dst = FileopsRaceVfs::new(ForeignReplacementKind::File);
        dst.swapped.store(true, Ordering::SeqCst);
        let stats = copy_items(
            FileOperationRequest {
                src: &src,
                dst: &dst,
                items: std::slice::from_ref(&source),
                dst_dir: &target,
                policy: OverwritePolicy::Skip,
                sandbox: &Some(root.clone()),
            },
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(stats.files, 1);
        assert!(stats
            .target_write_limitations
            .iter()
            .any(|note| note.contains("Dateisperre")));
        assert_eq!(std::fs::read(target.join("file")).unwrap(), b"locked bytes");
        assert_eq!(
            std::fs::metadata(target.join("file")).unwrap().st_flags() & libc::UF_IMMUTABLE,
            0
        );
        assert_eq!(
            std::fs::metadata(&source).unwrap().st_flags() & libc::UF_IMMUTABLE,
            libc::UF_IMMUTABLE
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn copy_creation_time_preserves_native_file_directory_precision_and_existing_merge_root() {
        use crate::vfs::FileCreationTime;
        use std::os::darwin::fs::MetadataExt as DarwinMetadataExt;
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let area = tempfile::tempdir().unwrap();
        let root = area.path().canonicalize().unwrap();
        let source = root.join("source");
        let target = root.join("target");
        std::fs::create_dir_all(source.join("folder")).unwrap();
        std::fs::create_dir(&target).unwrap();
        std::fs::write(source.join("folder/file"), b"content and dates").unwrap();
        let src = LocalVfs::rooted(&source).unwrap();
        let dst = LocalVfs::rooted(&target).unwrap();
        let file_time = FileCreationTime {
            seconds: 1_000_000_000,
            nanoseconds: 942_123_456,
        };
        let dir_time = FileCreationTime {
            seconds: 900_000_000,
            nanoseconds: 123_456_789,
        };
        for (path, time, mode) in [
            (source.join("folder/file"), file_time, 0o640),
            (source.join("folder"), dir_time, 0o555),
        ] {
            src.set_mtime(&path, 1_200_000_000).unwrap();
            src.set_creation_time(&path, time).unwrap();
            src.set_mode(&path, mode).unwrap();
            let actual = std::fs::metadata(&path).unwrap();
            assert_eq!(
                (actual.st_birthtime(), actual.st_birthtime_nsec()),
                (time.seconds, i64::from(time.nanoseconds))
            );
        }
        let items = [source.join("folder")];
        let stats = copy_items(
            FileOperationRequest {
                src: &src,
                dst: &dst,
                items: &items,
                dst_dir: &target,
                policy: OverwritePolicy::Skip,
                sandbox: &Some(root.clone()),
            },
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(stats.files, 1);
        assert!(
            stats.target_write_limitations.is_empty(),
            "{:?}",
            stats.target_write_limitations
        );
        for (path, time, mode) in [
            (target.join("folder/file"), file_time, 0o640),
            (target.join("folder"), dir_time, 0o555),
        ] {
            let actual = std::fs::metadata(path).unwrap();
            assert_eq!(
                (actual.st_birthtime(), actual.st_birthtime_nsec()),
                (time.seconds, i64::from(time.nanoseconds))
            );
            assert_eq!(actual.mtime(), 1_200_000_000);
            assert_eq!(actual.permissions().mode() & 0o777, mode);
        }
        assert_eq!(
            std::fs::read(target.join("folder/file")).unwrap(),
            b"content and dates"
        );
        std::fs::set_permissions(
            source.join("folder"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        std::fs::set_permissions(
            target.join("folder"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        let existing = FileCreationTime {
            seconds: 800_000_000,
            nanoseconds: 876_543_210,
        };
        dst.set_creation_time(&target.join("folder"), existing)
            .unwrap();
        copy_items(
            FileOperationRequest {
                src: &src,
                dst: &dst,
                items: &items,
                dst_dir: &target,
                policy: OverwritePolicy::Overwrite,
                sandbox: &Some(root.clone()),
            },
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap();
        let actual = std::fs::metadata(target.join("folder")).unwrap();
        assert_eq!(
            (actual.st_birthtime(), actual.st_birthtime_nsec()),
            (existing.seconds, i64::from(existing.nanoseconds))
        );
    }
