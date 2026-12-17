    #[test]
    fn traversalname_im_providerlisting_stoppt_vor_jeder_mutation() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle");
        let selected = source.join("ordner");
        let destination = root.join("ziel");
        std::fs::create_dir_all(&selected).unwrap();
        std::fs::write(source.join("ausbruch.txt"), b"ausbruch").unwrap();
        std::fs::create_dir(&destination).unwrap();
        let source_vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        source_vfs.return_traversal_listing_at(&selected);

        let error = copy_items(
            FileOperationRequest {
                src: &source_vfs,
                dst: &crate::LocalVfs::new(),
                items: std::slice::from_ref(&selected),
                dst_dir: &destination,
                policy: OverwritePolicy::Skip,
                sandbox: &None,
            },
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap_err();

        assert_eq!(error_code(&error), ErrorCode::InvalidData);
        assert_eq!(std::fs::read_dir(&destination).unwrap().count(), 0);
    }

    #[test]
    fn ziel_stat_fehler_stoppt_dateikopie_vor_jeder_mutation() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle.txt");
        let destination = root.join("ziel");
        let target = destination.join("quelle.txt");
        std::fs::write(&source, b"inhalt").unwrap();
        std::fs::create_dir(&destination).unwrap();
        let target_vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        target_vfs.fail_stat_at(&target);

        let error = copy_items(
            FileOperationRequest {
                src: &crate::LocalVfs::new(),
                dst: &target_vfs,
                items: std::slice::from_ref(&source),
                dst_dir: &destination,
                policy: OverwritePolicy::Overwrite,
                sandbox: &None,
            },
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::ConnectionAborted);
        assert!(!target.exists());
        assert_eq!(std::fs::read_dir(&destination).unwrap().count(), 0);
    }

    #[test]
    fn move_prueft_alle_sandbox_quellen_vor_der_ersten_mutation() {
        let sandbox = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let sandbox_root = std::fs::canonicalize(sandbox.path()).unwrap();
        let outside_root = std::fs::canonicalize(outside.path()).unwrap();
        let inside_source = sandbox_root.join("innen.txt");
        let outside_source = outside_root.join("aussen.txt");
        let destination = sandbox_root.join("ziel");
        std::fs::write(&inside_source, b"innen").unwrap();
        std::fs::write(&outside_source, b"aussen").unwrap();
        std::fs::create_dir(&destination).unwrap();
        let vfs = crate::LocalVfs::new();

        let error = move_items(
            FileOperationRequest {
                src: &vfs,
                dst: &vfs,
                items: &[inside_source.clone(), outside_source.clone()],
                dst_dir: &destination,
                policy: OverwritePolicy::Overwrite,
                sandbox: &Some(sandbox_root),
            },
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap_err();

        assert_eq!(error_code(&error), ErrorCode::SandboxViolation);
        assert_eq!(std::fs::read(&inside_source).unwrap(), b"innen");
        assert_eq!(std::fs::read(&outside_source).unwrap(), b"aussen");
        assert_eq!(std::fs::read_dir(&destination).unwrap().count(), 0);
    }

    #[test]
    fn mkdir_und_rename_melden_fehler_nach_sichtbarer_wirkung_als_unklar() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();

        let mkdir_vfs = FileopsRaceVfs::new(ForeignReplacementKind::Directory);
        mkdir_vfs.arm_sync_failure();
        let mkdir_error = create_dir(&mkdir_vfs, &root, "neu", &None).unwrap_err();
        assert_eq!(error_code(&mkdir_error), ErrorCode::OutcomeUnclear);
        assert!(root.join("neu").is_dir());

        let old = root.join("alt.txt");
        let new = root.join("umbenannt.txt");
        std::fs::write(&old, b"inhalt").unwrap();
        let rename_vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        rename_vfs.arm_sync_failure();
        let rename_error = rename(&rename_vfs, &old, "umbenannt.txt", &None).unwrap_err();
        assert_eq!(error_code(&rename_error), ErrorCode::OutcomeUnclear);
        assert!(!old.exists());
        assert_eq!(std::fs::read(new).unwrap(), b"inhalt");
    }

    #[cfg(unix)]
    #[test]
    fn nicht_utf8_auswahlpfad_wird_vor_jeder_mutation_abgelehnt() {
        use std::os::unix::ffi::OsStringExt;

        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("ziel");
        std::fs::create_dir(&destination).unwrap();
        std::fs::write(destination.join("fremd.txt"), b"fremd").unwrap();
        let selected = temp
            .path()
            .join(std::ffi::OsString::from_vec(vec![b'd', b'a', b't', 0xff]));

        let error = copy_items(
            FileOperationRequest {
                src: &crate::LocalVfs::new(),
                dst: &crate::LocalVfs::new(),
                items: &[selected],
                dst_dir: &destination,
                policy: OverwritePolicy::Overwrite,
                sandbox: &None,
            },
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap_err();

        assert_eq!(error_code(&error), ErrorCode::InvalidData);
        assert_eq!(
            std::fs::read(destination.join("fremd.txt")).unwrap(),
            b"fremd"
        );
        assert_eq!(std::fs::read_dir(&destination).unwrap().count(), 1);
    }

    #[test]
    #[cfg(unix)]
    fn move_merge_prueft_vorhandenen_zielordnermodus_statt_quellmodus() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle/ordner");
        let destination = root.join("ziel");
        let target = destination.join("ordner");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(source.join("neu.txt"), b"neu").unwrap();
        std::fs::write(target.join("alt.txt"), b"alt").unwrap();
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o700)).unwrap();
        let vfs = crate::LocalVfs::new();

        let stats = move_items(
            FileOperationRequest {
                src: &vfs,
                dst: &vfs,
                items: std::slice::from_ref(&source),
                dst_dir: &destination,
                policy: OverwritePolicy::Overwrite,
                sandbox: &None,
            },
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap();

        assert_eq!(stats.files, 1);
        assert!(!source.exists());
        assert_eq!(std::fs::read(target.join("neu.txt")).unwrap(), b"neu");
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }

    #[test]
    fn typkonflikt_cleanup_bilanziert_erhaltene_sicherung_in_beiden_richtungen() {
        for source_is_directory in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(temp.path()).unwrap();
            std::fs::write(root.join(".doppeldecker-test-sandbox"), b"Paket 01").unwrap();
            let source = root.join("quelle/eintrag");
            let destination = root.join("ziel");
            let target = destination.join("eintrag");
            std::fs::create_dir(root.join("quelle")).unwrap();
            std::fs::create_dir(&destination).unwrap();
            if source_is_directory {
                std::fs::create_dir(&source).unwrap();
                std::fs::write(source.join("neu.txt"), b"neu").unwrap();
                std::fs::write(&target, b"alt").unwrap();
            } else {
                std::fs::write(&source, b"neu").unwrap();
                std::fs::create_dir(&target).unwrap();
                std::fs::write(target.join("alt.txt"), b"alt").unwrap();
            }
            let vfs = crate::LocalVfs::rooted(&root).unwrap();
            let proofs =
                capture_file_conflict_proofs(&vfs, &[target.to_string_lossy().into_owned()])
                    .unwrap();
            let mut actuals = FileOperationActuals::default();
            let error = copy_items_with_conflict_proofs_tracked(
                FileOperationRequest {
                    src: &vfs,
                    dst: &vfs,
                    items: std::slice::from_ref(&source),
                    dst_dir: &destination,
                    policy: OverwritePolicy::Overwrite,
                    sandbox: &Some(root.clone()),
                },
                &proofs,
                &Cancel::new(),
                &mut |_| {},
                &mut actuals,
            )
            .unwrap_err();

            assert_eq!(error_code(&error), ErrorCode::OutcomeUnclear);
            assert_eq!(actuals.temp_recovery_paths.len(), 1);
            let backup = PathBuf::from(&actuals.temp_recovery_paths[0]);
            assert_eq!(backup.parent(), Some(destination.as_path()));
            assert!(error.to_string().contains(&backup.display().to_string()));
            let (new_content, old_content) = if source_is_directory {
                (target.join("neu.txt"), backup)
            } else {
                (target, backup.join("alt.txt"))
            };
            assert_eq!(std::fs::read(new_content).unwrap(), b"neu");
            assert_eq!(std::fs::read(old_content).unwrap(), b"alt");
        }
    }

    #[test]
    fn gleiche_remote_pfadtexte_in_getrennten_namespaces_sind_keine_selbstkopie() {
        let source = FileopsRaceVfs::different_remote_namespace();
        let target = FileopsRaceVfs::different_remote_namespace();

        validate_transfer_targets(&source, &target, &[PathBuf::from("/foo")], Path::new("/"))
            .unwrap();
    }

    #[test]
    fn localer_temp_cleanup_entfernt_keinen_nach_readback_ausgetauschten_namen() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle.bin");
        let destination = root.join("ziel");
        std::fs::write(&source, vec![b'N'; 32 * 1024]).unwrap();
        std::fs::create_dir(&destination).unwrap();
        let vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        vfs.fail_read_at(&source);
        vfs.attack_unproved_temp_before_remove();
        let mut actuals = FileOperationActuals::default();

        let error = copy_items_with_conflict_proofs_tracked(
            FileOperationRequest {
                src: &vfs,
                dst: &vfs,
                items: std::slice::from_ref(&source),
                dst_dir: &destination,
                policy: OverwritePolicy::Overwrite,
                sandbox: &None,
            },
            &[],
            &Cancel::new(),
            &mut |_| {},
            &mut actuals,
        )
        .unwrap_err();

        assert_eq!(error_code(&error), ErrorCode::Io);
        let foreign = vfs.attacked_path();
        let displaced = vfs.displaced_path();
        assert_eq!(std::fs::read(&foreign).unwrap(), b"fremd");
        assert!(displaced.exists());
        assert!(error.to_string().contains(&foreign.display().to_string()));
        assert!(error
            .to_string()
            .contains("kann inzwischen einen fremden Eintrag bezeichnen"));
        assert_eq!(
            actuals.temp_recovery_paths,
            vec![foreign.to_string_lossy().into_owned()],
            "Der Fehlerpfad muss den Recoverynamen zusätzlich zum Text typisiert behalten"
        );
        assert_eq!(
            vfs.conditional_remove_count(),
            0,
            "Ein erst nach der Anlage gelisteter Tempname ist kein Besitzbeleg und darf die bedingte Entfernung gar nicht erreichen"
        );
    }

    #[test]
    fn lokaler_abbruch_laesst_ungebundene_tempdatei_als_recoverypfad_stehen() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle.bin");
        let destination = root.join("ziel");
        std::fs::write(&source, vec![b'N'; 512 * 1024]).unwrap();
        std::fs::create_dir(&destination).unwrap();
        let vfs = crate::LocalVfs::new();
        let cancel = crate::Cancel::new();
        let callback_cancel = cancel.clone();

        let stats = copy_items(
            FileOperationRequest {
                src: &vfs,
                dst: &vfs,
                items: std::slice::from_ref(&source),
                dst_dir: &destination,
                policy: OverwritePolicy::Overwrite,
                sandbox: &None,
            },
            &cancel,
            &mut |progress| {
                if progress.bytes_done > 0 {
                    callback_cancel.cancel();
                }
            },
        )
        .unwrap();

        assert!(stats.cancelled);
        assert_eq!(stats.temp_recovery_paths.len(), 1);
        let recovery = PathBuf::from(&stats.temp_recovery_paths[0]);
        assert!(recovery.exists());
        assert!(recovery
            .file_name()
            .is_some_and(|name| name.to_string_lossy().contains("doppeldecker-fileop-tmp")));
    }

    #[test]
    fn move_schnellweg_meldet_fehler_nach_sichtbarem_rename_als_unklar() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle.txt");
        let destination = root.join("ziel");
        let target = destination.join("quelle.txt");
        std::fs::write(&source, b"inhalt").unwrap();
        std::fs::create_dir(&destination).unwrap();
        let vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        vfs.fail_next_park_after_mutation();

        let error = move_items(
            FileOperationRequest {
                src: &vfs,
                dst: &vfs,
                items: std::slice::from_ref(&source),
                dst_dir: &destination,
                policy: OverwritePolicy::Overwrite,
                sandbox: &None,
            },
            &crate::Cancel::new(),
            &mut |_| {},
        )
        .unwrap_err();

        assert_eq!(error_code(&error), ErrorCode::OutcomeUnclear);
        assert!(!source.exists());
        assert_eq!(std::fs::read(&target).unwrap(), b"inhalt");
        assert!(error.to_string().contains(&source.display().to_string()));
        assert!(error.to_string().contains(&target.display().to_string()));
    }

    #[test]
    fn rekursiver_rootbeleg_erlaubt_keine_remove_dir_all_sicherung() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let backup = root.join("sicherung");
        std::fs::create_dir(&backup).unwrap();
        std::fs::write(backup.join("kind.txt"), b"wichtig").unwrap();
        let vfs = FileopsRaceVfs::new(ForeignReplacementKind::Directory);
        let proof = vfs.atomic_bound_proof(&backup).unwrap();

        let error = remove_verified_backup(&vfs, &backup, &proof).unwrap_err();

        assert_eq!(error_code(&error), ErrorCode::OutcomeUnclear);
        assert_eq!(std::fs::read(backup.join("kind.txt")).unwrap(), b"wichtig");
    }

    #[test]
    fn testproof_schliesst_das_fenster_zwischen_mutation_und_bindung() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let target = root.join("neu.txt");
        let vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        vfs.attack_between_mutation_and_proof_at(&target);

        let (writer, proof) = vfs.open_write_new_with_removal_proof(&target).unwrap();
        drop(writer);
        let error = vfs
            .remove_if_matches(&target, &proof.expect("atomarer Testbeleg"))
            .unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&target).unwrap(), b"fremd-im-proof-fenster");
        assert!(vfs.proof_window_displaced_path().exists());
    }

    #[test]
    #[cfg(unix)]
    fn move_readback_bindet_unterstuetzten_modus_vor_quellentfernung() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle.txt");
        let destination = root.join("ziel");
        let target = destination.join("quelle.txt");
        std::fs::write(&source, b"inhalt").unwrap();
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o640)).unwrap();
        std::fs::create_dir(&destination).unwrap();
        let source_vfs = crate::LocalVfs::new();
        let destination_vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        destination_vfs.attack_move_destination_mode_before_readback(&target);

        let error = move_items(
            FileOperationRequest {
                src: &source_vfs,
                dst: &destination_vfs,
                items: std::slice::from_ref(&source),
                dst_dir: &destination,
                policy: OverwritePolicy::Overwrite,
                sandbox: &None,
            },
            &crate::Cancel::new(),
            &mut |_| {},
        )
        .unwrap_err();

        assert_eq!(error_code(&error), ErrorCode::OutcomeUnclear);
        assert!(source.exists());
        assert!(error.to_string().contains("Metadaten"));
    }

    #[test]
    fn ordnerziel_sync_nach_abschliessenden_metadaten_ist_pflicht() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle");
        let destination = root.join("ziel");
        let target = destination.join("quelle");
        std::fs::create_dir(&source).unwrap();
        std::fs::create_dir(&destination).unwrap();
        let vfs = FileopsRaceVfs::new(ForeignReplacementKind::Directory);
        vfs.fail_sync_on_call(2);

        let error = copy_items(
            FileOperationRequest {
                src: &vfs,
                dst: &vfs,
                items: std::slice::from_ref(&source),
                dst_dir: &destination,
                policy: OverwritePolicy::Overwrite,
                sandbox: &None,
            },
            &crate::Cancel::new(),
            &mut |_| {},
        )
        .unwrap_err();

        assert_eq!(error_code(&error), ErrorCode::OutcomeUnclear);
        assert!(error.to_string().contains(&source.display().to_string()));
        assert!(error.to_string().contains(&target.display().to_string()));
    }

    #[test]
    fn restore_syncfehler_nennt_das_tatsaechlich_sichtbare_altziel() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let destination = root.join("ziel");
        let backup = root.join(".ziel.doppeldecker-replaced-test");
        std::fs::write(&backup, b"altbestand").unwrap();
        let vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        let backup_proof = vfs.atomic_bound_proof(&backup).unwrap();
        vfs.arm_sync_failure();

        let error = restore_parked_target(
            &vfs,
            &backup,
            &destination,
            Some(&backup_proof),
            coded_error(
                io::ErrorKind::Other,
                ErrorCode::PlanDrift,
                "erzwungene Drift",
            ),
        );

        assert_eq!(error_code(&error), ErrorCode::OutcomeUnclear);
        assert_eq!(std::fs::read(&destination).unwrap(), b"altbestand");
        assert!(!backup.exists());
        assert!(error
            .to_string()
            .contains(&destination.display().to_string()));
        assert!(error.to_string().contains(&backup.display().to_string()));
        assert!(
            error.to_string().contains("sichtbares Altziel"),
            "Nach erfolgreichem Rename darf die Meldung nicht behaupten, die Datei liege noch in der Sicherung: {error}"
        );
        assert_recovery_paths(&error, &[&destination]);
        assert!(
            !crate::error::recovery_paths(&error).contains(&backup.to_string_lossy().into_owned())
        );
    }

    #[test]
    fn create_dir_fehler_mit_restore_syncfehler_meldet_beide_pfade() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle");
        let destination = root.join("ziel");
        std::fs::create_dir_all(source.join("projekt")).unwrap();
        std::fs::write(source.join("projekt/neu.txt"), b"neu").unwrap();
        std::fs::create_dir(&destination).unwrap();
        let conflict = destination.join("projekt");
        std::fs::write(&conflict, b"altbestand").unwrap();

        let vfs = FileopsRaceVfs::failing_create_dir(&conflict);
        let proofs =
            capture_file_conflict_proofs(&vfs, &[conflict.to_string_lossy().into_owned()]).unwrap();
        let error = copy_items_with_conflict_proofs(
            FileOperationRequest {
                src: &vfs,
                dst: &vfs,
                items: &[source.join("projekt")],
                dst_dir: &destination,
                policy: OverwritePolicy::Overwrite,
                sandbox: &None,
            },
            &proofs,
            &crate::Cancel::new(),
            &mut |_| {},
        )
        .unwrap_err();

        let backup = vfs.observed_backup_path();
        assert_eq!(error_code(&error), ErrorCode::OutcomeUnclear);
        assert_eq!(std::fs::read(&conflict).unwrap(), b"altbestand");
        assert!(!backup.exists());
        assert!(error.to_string().contains(&conflict.display().to_string()));
        assert!(error.to_string().contains(&backup.display().to_string()));
        assert!(error.to_string().contains("sichtbares Altziel"));
    }

    #[test]
    fn interaktives_mkdir_unterscheidet_unveraenderte_und_unklare_anlagefehler() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();

        let unchanged_path = root.join("unveraendert");
        let unchanged_vfs = FileopsRaceVfs::failing_create_dir(&unchanged_path);
        let unchanged = create_dir(&unchanged_vfs, &root, "unveraendert", &None).unwrap_err();
        assert_eq!(unchanged.kind(), io::ErrorKind::PermissionDenied);
        assert_ne!(error_code(&unchanged), ErrorCode::OutcomeUnclear);
        assert!(!unchanged_path.exists());

        let unclear_path = root.join("unklar");
        let unclear_vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        unclear_vfs.fail_create_after_mutation_at(&unclear_path);
        let unclear = create_dir(&unclear_vfs, &root, "unklar", &None).unwrap_err();
        assert_eq!(error_code(&unclear), ErrorCode::OutcomeUnclear);
        assert!(
            unclear_path.is_dir(),
            "die mögliche Wirkung bleibt sichtbar"
        );
        assert!(unclear
            .to_string()
            .contains(&unclear_path.display().to_string()));
    }

    #[test]
    fn rename_fallback_gilt_nur_fuer_dateisystemgrenze() {
        assert!(rename_allows_copy_fallback(&io::Error::from(
            io::ErrorKind::CrossesDevices
        )));
        assert!(!rename_allows_copy_fallback(&io::Error::from(
            io::ErrorKind::InvalidInput
        )));
        assert!(!rename_allows_copy_fallback(&io::Error::from(
            io::ErrorKind::PermissionDenied
        )));
    }

    #[test]
    fn lesefehler_und_temp_cleanup_erhalten_fruehere_pruefpfade() {
        let mut failures = Vec::new();
        for unproved in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(temp.path()).unwrap();
            let source = root.join("quelle.bin");
            let destination = root.join("ziel");
            std::fs::write(&source, b"lesbarer-anfang").unwrap();
            std::fs::create_dir(&destination).unwrap();
            let prior = root.join("frueherer-datenrest");
            std::fs::write(&prior, b"erhalten").unwrap();
            let vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
            vfs.fail_read_at(&source);
            vfs.read_recovery_paths
                .lock()
                .unwrap()
                .push(prior.to_string_lossy().into_owned());
            if unproved {
                vfs.attack_unproved_temp_before_remove();
            }
            let mut actuals = FileOperationActuals::default();
            let error = copy_items_with_conflict_proofs_tracked(
                FileOperationRequest {
                    src: &vfs,
                    dst: &vfs,
                    items: std::slice::from_ref(&source),
                    dst_dir: &destination,
                    policy: OverwritePolicy::Overwrite,
                    sandbox: &None,
                },
                &[],
                &Cancel::new(),
                &mut |_| {},
                &mut actuals,
            )
            .unwrap_err();
            assert_eq!(
                error_code(&error),
                if unproved {
                    ErrorCode::Io
                } else {
                    ErrorCode::OutcomeUnclear
                }
            );
            assert_eq!(std::fs::read(&source).unwrap(), b"lesbarer-anfang");
            assert_eq!(std::fs::read(&prior).unwrap(), b"erhalten");
            assert!(!destination.join("quelle.bin").exists());
            let foreign = vfs.attacked_path();
            assert_eq!(std::fs::read(&foreign).unwrap(), b"fremd");
            let paths = crate::error::recovery_paths(&error);
            if !paths.contains(&prior.to_string_lossy().into_owned())
                || !paths.contains(&foreign.to_string_lossy().into_owned())
                || !actuals
                    .temp_recovery_paths
                    .contains(&prior.to_string_lossy().into_owned())
            {
                failures.push((unproved, paths, actuals.temp_recovery_paths));
            }
        }
        assert!(
            failures.is_empty(),
            "Verlorene frühere Prüfpfade: {failures:?}"
        );
    }
