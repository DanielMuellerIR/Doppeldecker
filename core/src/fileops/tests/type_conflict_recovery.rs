    /// Ein Typkonflikt wird zuerst atomar geparkt und erst dort geprüft. Stimmt
    /// die Identität nicht mehr, bleibt der geparkte Eintrag ohne gebundenen
    /// Providerbeleg unter seinem Recoverynamen stehen. Ein pfadbasierter Rückweg
    /// dürfte inzwischen fremden Inhalt bewegen.
    #[test]
    fn geparkter_typkonflikt_bleibt_bei_drift_unversehrt_im_recoverypfad() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle");
        let destination = root.join("ziel");
        std::fs::create_dir_all(source.join("ordner")).unwrap();
        std::fs::write(source.join("ordner/inhalt.txt"), b"neu").unwrap();
        std::fs::create_dir(&destination).unwrap();
        // Typkonflikt: Am Zielnamen liegt eine Datei, kopiert wird ein Ordner.
        let conflict = destination.join("ordner");
        std::fs::write(&conflict, b"altbestand").unwrap();

        let vfs = crate::vfs::LocalVfs::new();
        let mut proofs =
            capture_file_conflict_proofs(&vfs, &[conflict.to_string_lossy().into_owned()]).unwrap();
        // So sieht ein zwischen Bestätigung und Commit ausgetauschtes Altziel aus.
        proofs[0].size += 1;

        let error = copy_items_with_conflict_proofs(
            FileOperationRequest {
                src: &vfs,
                dst: &vfs,
                items: &[source.join("ordner")],
                dst_dir: &destination,
                policy: OverwritePolicy::Overwrite,
                sandbox: &None,
            },
            &proofs,
            &crate::Cancel::new(),
            &mut |_| {},
        )
        .unwrap_err();

        assert_eq!(error_code(&error), ErrorCode::OutcomeUnclear);
        assert!(!conflict.exists());
        let backups: Vec<PathBuf> = std::fs::read_dir(&destination)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().contains("doppeldecker-replaced"))
            })
            .collect();
        assert_eq!(backups.len(), 1);
        assert_eq!(std::fs::read(&backups[0]).unwrap(), b"altbestand");
        assert!(error.to_string().contains(&conflict.display().to_string()));
        assert!(error
            .to_string()
            .contains(&backups[0].display().to_string()));
    }

    #[test]
    fn ordnerkopie_entfernt_keinen_nach_pruefung_ausgetauschten_sicherungsnamen() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle");
        let destination = root.join("ziel");
        std::fs::create_dir_all(source.join("ordner")).unwrap();
        std::fs::write(source.join("ordner/neu.txt"), b"neu").unwrap();
        std::fs::create_dir(&destination).unwrap();
        let conflict = destination.join("ordner");
        std::fs::write(&conflict, b"bestaetigte-altdatei").unwrap();

        let vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        let proofs =
            capture_file_conflict_proofs(&vfs, &[conflict.to_string_lossy().into_owned()]).unwrap();
        let error = copy_items_with_conflict_proofs(
            FileOperationRequest {
                src: &vfs,
                dst: &vfs,
                items: &[source.join("ordner")],
                dst_dir: &destination,
                policy: OverwritePolicy::Overwrite,
                sandbox: &None,
            },
            &proofs,
            &crate::Cancel::new(),
            &mut |_| {},
        )
        .unwrap_err();

        let attacked = vfs.attacked_path();
        assert_eq!(error_code(&error), ErrorCode::OutcomeUnclear);
        assert!(
            error.to_string().contains(&attacked.display().to_string()),
            "Die Meldung muss den stehen gelassenen Recoverypfad nennen"
        );
        assert_eq!(
            std::fs::read(&attacked).unwrap(),
            b"fremd",
            "Der nach der Prüfung eingesetzte fremde Inhalt darf nie entfernt werden"
        );
        assert_eq!(
            std::fs::read(vfs.displaced_path()).unwrap(),
            b"bestaetigte-altdatei"
        );
        assert_eq!(std::fs::read(conflict.join("neu.txt")).unwrap(), b"neu");
    }

    #[test]
    fn datei_gegen_ordner_entfernt_keinen_nach_pruefung_ausgetauschten_sicherungsnamen() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle");
        let destination = root.join("ziel");
        std::fs::create_dir(&source).unwrap();
        std::fs::create_dir(&destination).unwrap();
        std::fs::write(source.join("konflikt"), b"neue-datei").unwrap();
        let conflict = destination.join("konflikt");
        std::fs::create_dir(&conflict).unwrap();
        std::fs::write(conflict.join("alt.txt"), b"bestaetigter-altordner").unwrap();

        let vfs = FileopsRaceVfs::new(ForeignReplacementKind::Directory);
        let proofs =
            capture_file_conflict_proofs(&vfs, &[conflict.to_string_lossy().into_owned()]).unwrap();
        let error = copy_items_with_conflict_proofs(
            FileOperationRequest {
                src: &vfs,
                dst: &vfs,
                items: &[source.join("konflikt")],
                dst_dir: &destination,
                policy: OverwritePolicy::Overwrite,
                sandbox: &None,
            },
            &proofs,
            &crate::Cancel::new(),
            &mut |_| {},
        )
        .unwrap_err();

        let attacked = vfs.attacked_path();
        assert_eq!(error_code(&error), ErrorCode::OutcomeUnclear);
        assert!(
            error.to_string().contains(&attacked.display().to_string()),
            "Die Meldung muss den stehen gelassenen Recoverypfad nennen"
        );
        assert_eq!(
            std::fs::read(attacked.join("fremd.txt")).unwrap(),
            b"fremd",
            "Der nach der Prüfung eingesetzte fremde Ordner darf nie rekursiv entfernt werden"
        );
        assert_eq!(
            std::fs::read(vfs.displaced_path().join("alt.txt")).unwrap(),
            b"bestaetigter-altordner"
        );
        assert_eq!(std::fs::read(&conflict).unwrap(), b"neue-datei");
    }

    #[test]
    fn direkte_ordnerkopie_entfernt_keinen_ausgetauschten_sicherungsnamen() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle");
        let destination = root.join("ziel");
        std::fs::create_dir_all(source.join("ordner")).unwrap();
        std::fs::write(source.join("ordner/neu.txt"), b"neu").unwrap();
        std::fs::create_dir(&destination).unwrap();
        let conflict = destination.join("ordner");
        std::fs::write(&conflict, b"altbestand").unwrap();

        let vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        let error = copy_items(
            FileOperationRequest {
                src: &vfs,
                dst: &vfs,
                items: &[source.join("ordner")],
                dst_dir: &destination,
                policy: OverwritePolicy::Overwrite,
                sandbox: &None,
            },
            &crate::Cancel::new(),
            &mut |_| {},
        )
        .unwrap_err();

        let attacked = vfs.attacked_path();
        assert_eq!(error_code(&error), ErrorCode::OutcomeUnclear);
        assert!(error.to_string().contains(&attacked.display().to_string()));
        assert_eq!(std::fs::read(&attacked).unwrap(), b"fremd");
        assert_eq!(std::fs::read(vfs.displaced_path()).unwrap(), b"altbestand");
        assert_eq!(std::fs::read(conflict.join("neu.txt")).unwrap(), b"neu");
    }

    #[test]
    fn direkte_datei_gegen_ordner_entfernt_keinen_ausgetauschten_sicherungsnamen() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle");
        let destination = root.join("ziel");
        std::fs::create_dir(&source).unwrap();
        std::fs::create_dir(&destination).unwrap();
        std::fs::write(source.join("konflikt"), b"neue-datei").unwrap();
        let conflict = destination.join("konflikt");
        std::fs::create_dir(&conflict).unwrap();
        std::fs::write(conflict.join("alt.txt"), b"altbestand").unwrap();

        let vfs = FileopsRaceVfs::new(ForeignReplacementKind::Directory);
        let error = copy_items(
            FileOperationRequest {
                src: &vfs,
                dst: &vfs,
                items: &[source.join("konflikt")],
                dst_dir: &destination,
                policy: OverwritePolicy::Overwrite,
                sandbox: &None,
            },
            &crate::Cancel::new(),
            &mut |_| {},
        )
        .unwrap_err();

        let attacked = vfs.attacked_path();
        assert_eq!(error_code(&error), ErrorCode::OutcomeUnclear);
        assert!(error.to_string().contains(&attacked.display().to_string()));
        assert_eq!(std::fs::read(attacked.join("fremd.txt")).unwrap(), b"fremd");
        assert_eq!(
            std::fs::read(vfs.displaced_path().join("alt.txt")).unwrap(),
            b"altbestand"
        );
        assert_eq!(std::fs::read(&conflict).unwrap(), b"neue-datei");
    }

    #[test]
    fn dateitausch_entfernt_keinen_nach_pruefung_ausgetauschten_tempnamen() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let target = root.join("ziel.txt");
        let prepared = root.join(".ziel.txt.doppeldecker-fileop-tmp-test");
        std::fs::write(&target, b"altbestand").unwrap();
        std::fs::write(&prepared, b"neuer-inhalt").unwrap();

        let vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        let proof = capture_file_conflict_proofs(&vfs, &[target.to_string_lossy().into_owned()])
            .unwrap()
            .remove(0);
        let error = commit_temp_file(TempFileCommitRequest {
            dst: &vfs,
            temp_path: &prepared,
            dst_path: &target,
            sandbox: &None,
            replace_existing: true,
            expected_replacement: Some(&proof),
            expected_size: Some(b"neuer-inhalt".len() as u64),
            expected_hash: Some(*blake3::hash(b"neuer-inhalt").as_bytes()),
        })
        .unwrap_err();

        let attacked = vfs.attacked_path();
        assert_eq!(attacked, prepared);
        assert_eq!(error_code(&error), ErrorCode::OutcomeUnclear);
        assert!(error.to_string().contains(&attacked.display().to_string()));
        assert_eq!(std::fs::read(&target).unwrap(), b"neuer-inhalt");
        assert_eq!(
            std::fs::read(&attacked).unwrap(),
            b"fremd",
            "Der nach der Prüfung eingesetzte fremde Tempname darf nie entfernt werden"
        );
        assert_eq!(std::fs::read(vfs.displaced_path()).unwrap(), b"altbestand");
    }

    #[test]
    fn abbruch_entfernt_keinen_ausgetauschten_datei_tempnamen() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle.bin");
        let destination = root.join("ziel");
        std::fs::write(&source, vec![b'N'; 256 * 1024]).unwrap();
        std::fs::create_dir(&destination).unwrap();

        let vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        let cancel = crate::Cancel::new();
        let cancel_from_progress = cancel.clone();
        let error = copy_items(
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
                    cancel_from_progress.cancel();
                }
            },
        )
        .unwrap_err();

        let attacked = vfs.attacked_path();
        assert_eq!(error_code(&error), ErrorCode::OutcomeUnclear);
        assert!(error.to_string().contains(&attacked.display().to_string()));
        assert_eq!(std::fs::read(&attacked).unwrap(), b"fremd");
        assert!(!std::fs::read(vfs.displaced_path()).unwrap().is_empty());
    }

    #[test]
    fn lesefehler_entfernt_keinen_ausgetauschten_datei_tempnamen() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle.bin");
        let destination = root.join("ziel");
        std::fs::write(&source, b"lesbarer-anfang").unwrap();
        std::fs::create_dir(&destination).unwrap();

        let vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        vfs.fail_read_at(&source);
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

        let attacked = vfs.attacked_path();
        assert_eq!(error_code(&error), ErrorCode::OutcomeUnclear);
        assert!(error.to_string().contains(&attacked.display().to_string()));
        assert_eq!(std::fs::read(&attacked).unwrap(), b"fremd");
        assert_eq!(
            std::fs::read(vfs.displaced_path()).unwrap(),
            b"lesbarer-anfang"
        );
    }

    #[test]
    fn plan_drift_nach_exchange_laesst_beide_recoverypfade_unveraendert() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle.txt");
        let destination = root.join("ziel");
        let target = destination.join("quelle.txt");
        std::fs::write(&source, b"neuer-inhalt").unwrap();
        std::fs::create_dir(&destination).unwrap();
        std::fs::write(&target, b"altbestand").unwrap();

        let vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        let proofs =
            capture_file_conflict_proofs(&vfs, &[target.to_string_lossy().into_owned()]).unwrap();
        vfs.attack_target_before_exchange(&target);
        let error = copy_items_with_conflict_proofs(
            FileOperationRequest {
                src: &vfs,
                dst: &vfs,
                items: std::slice::from_ref(&source),
                dst_dir: &destination,
                policy: OverwritePolicy::Overwrite,
                sandbox: &None,
            },
            &proofs,
            &crate::Cancel::new(),
            &mut |_| {},
        )
        .unwrap_err();

        assert_eq!(error_code(&error), ErrorCode::OutcomeUnclear);
        assert_eq!(vfs.exchange_count(), 1);
        assert_eq!(std::fs::read(&target).unwrap(), b"neuer-inhalt");
        let recovery_temp = std::fs::read_dir(&destination)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().contains("doppeldecker-fileop-tmp"))
            })
            .unwrap();
        assert_eq!(std::fs::read(&recovery_temp).unwrap(), b"fremdes-ziel");
        assert_eq!(
            std::fs::read(vfs.exchange_displaced_path()).unwrap(),
            b"altbestand"
        );
        assert!(error.to_string().contains(&target.display().to_string()));
        assert!(error
            .to_string()
            .contains(&recovery_temp.display().to_string()));
        assert_recovery_paths(&error, &[&target, &recovery_temp]);
    }

    #[test]
    fn commit_syncfehler_meldet_sichtbares_ziel_statt_falscher_temp_recovery() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle.txt");
        let destination = root.join("ziel");
        let target = destination.join("quelle.txt");
        std::fs::write(&source, b"neuer-inhalt").unwrap();
        std::fs::create_dir(&destination).unwrap();

        let vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        vfs.arm_sync_failure();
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
        assert_eq!(std::fs::read(&target).unwrap(), b"neuer-inhalt");
        assert!(error.to_string().contains(&target.display().to_string()));
        assert!(error.to_string().contains("Verzeichnis-Sync scheiterte"));
        assert!(
            !error.to_string().contains("Temp-Recoverypfad"),
            "Nach dem sichtbaren Rename darf der verschwundene Tempname nicht als Recoverypfad gemeldet werden: {error}"
        );
        assert!(
            std::fs::read_dir(&destination).unwrap().all(|entry| {
                !entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .contains("fileop-tmp")
            }),
            "Nach dem sichtbaren Rename darf keine Temp-Datei behauptet werden"
        );
        assert_recovery_paths(&error, &[&target]);
        assert!(crate::error::recovery_paths(&error)
            .iter()
            .all(|path| !path.contains("fileop-tmp")));
    }

    #[test]
    fn exchange_fehler_nach_sichtbarer_mutation_tauscht_nicht_pfadbasiert_zurueck() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let target = root.join("ziel.txt");
        let prepared = root.join(".ziel.txt.doppeldecker-fileop-tmp-test");
        std::fs::write(&target, b"altbestand").unwrap();
        std::fs::write(&prepared, b"neuer-inhalt").unwrap();
        let vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        let proof = capture_file_conflict_proofs(&vfs, &[target.to_string_lossy().into_owned()])
            .unwrap()
            .remove(0);
        vfs.arm_sync_failure();

        let error = commit_temp_file(TempFileCommitRequest {
            dst: &vfs,
            temp_path: &prepared,
            dst_path: &target,
            sandbox: &None,
            replace_existing: true,
            expected_replacement: Some(&proof),
            expected_size: Some(b"neuer-inhalt".len() as u64),
            expected_hash: Some(*blake3::hash(b"neuer-inhalt").as_bytes()),
        })
        .unwrap_err();

        assert_eq!(error_code(&error), ErrorCode::OutcomeUnclear);
        assert_eq!(
            vfs.exchange_count(),
            1,
            "Nach dem ersten Exchange ist jede zweite pfadgebundene Mutation verboten"
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"neuer-inhalt");
        assert_eq!(std::fs::read(&prepared).unwrap(), b"altbestand");
        assert!(error.to_string().contains(&target.display().to_string()));
        assert!(error.to_string().contains(&prepared.display().to_string()));
        assert_recovery_paths(&error, &[&target, &prepared]);
    }

    #[test]
    fn restore_parkt_keine_fremd_ausgetauschte_sicherungsquelle_zurueck() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let target = root.join("ziel.txt");
        let backup = root.join(".ziel.txt.doppeldecker-replaced-test");
        std::fs::write(&backup, b"altbestand").unwrap();
        let vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        let backup_proof = vfs.atomic_bound_proof(&backup).unwrap();
        vfs.attack_backup_before_restore_to(&target);

        let error = restore_parked_target(
            &vfs,
            &backup,
            &target,
            Some(&backup_proof),
            io::Error::new(io::ErrorKind::PermissionDenied, "erzwungener Folgefehler"),
        );

        assert_eq!(error_code(&error), ErrorCode::OutcomeUnclear);
        assert!(
            !target.exists(),
            "Der fremde Sicherungseintrag darf nicht an den Zielnamen verschoben werden"
        );
        assert_eq!(std::fs::read(&backup).unwrap(), b"fremde-sicherung");
        assert_eq!(
            std::fs::read(vfs.restore_displaced_path()).unwrap(),
            b"altbestand"
        );
        assert!(error.to_string().contains(&target.display().to_string()));
        assert!(error.to_string().contains(&backup.display().to_string()));
        assert_recovery_paths(&error, &[&target, &backup]);
    }

    #[test]
    fn rollback_benennt_keine_ausgetauschte_sicherungsquelle_zurueck() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let target = root.join("ziel");
        let backup = root.join(".ziel.doppeldecker-replaced-test");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(&backup, b"altbestand").unwrap();

        let vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        let target_proof = vfs.atomic_bound_proof(&target).unwrap();
        let backup_proof = vfs.atomic_bound_proof(&backup).unwrap();
        vfs.attack_backup_before_restore_to(&target);

        let error = rollback_created_target(
            &vfs,
            &target,
            Some(&backup),
            Some(&backup_proof),
            Some(&target_proof),
            Some(coded_error(
                io::ErrorKind::Other,
                ErrorCode::PlanDrift,
                "erzwungener Kopierfehler",
            )),
        )
        .unwrap_err();

        assert_eq!(error_code(&error), ErrorCode::OutcomeUnclear);
        assert!(!target.exists());
        assert_eq!(std::fs::read(&backup).unwrap(), b"fremde-sicherung");
        assert_eq!(
            std::fs::read(vfs.restore_displaced_path()).unwrap(),
            b"altbestand"
        );
        assert!(error.to_string().contains(&target.display().to_string()));
        assert!(error.to_string().contains(&backup.display().to_string()));
        assert_recovery_paths(&error, &[&target, &backup]);
    }

    #[test]
    fn move_fallback_entfernt_keine_ausgetauschte_quell_datei() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle.txt");
        let destination = root.join("ziel");
        let target = destination.join("quelle.txt");
        std::fs::write(&source, b"original").unwrap();
        std::fs::create_dir(&destination).unwrap();
        let vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        vfs.attack_move_source_before_remove(&source);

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
        assert_eq!(std::fs::read(&source).unwrap(), b"fremde-quelle");
        assert_eq!(std::fs::read(&target).unwrap(), b"original");
        assert_eq!(
            std::fs::read(vfs.move_displaced_path()).unwrap(),
            b"original"
        );
        assert!(error.to_string().contains(&source.display().to_string()));
    }

    #[test]
    fn move_zaehlfehler_nach_rename_meldet_vollzogene_wirkung_mit_beiden_pfaden() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle.txt");
        let destination = root.join("ziel");
        let target = destination.join("quelle.txt");
        std::fs::write(&source, b"inhalt").unwrap();
        std::fs::create_dir(&destination).unwrap();
        let vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        vfs.fail_stat_after_rename_at(&target);

        let error = move_items(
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
        .unwrap_err();

        assert_eq!(error_code(&error), ErrorCode::OutcomeUnclear);
        assert!(
            !source.exists(),
            "der gesyncte Rename ist bereits vollzogen"
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"inhalt");
        let message = error.to_string();
        assert!(message.contains(&source.display().to_string()));
        assert!(message.contains(&target.display().to_string()));
    }

    #[test]
    fn move_fallback_entfernt_keinen_ausgetauschten_quellbaum() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle");
        let destination = root.join("ziel");
        let target = destination.join("quelle");
        std::fs::create_dir(&source).unwrap();
        std::fs::write(source.join("original.txt"), b"original").unwrap();
        std::fs::create_dir(&destination).unwrap();
        let vfs = FileopsRaceVfs::new(ForeignReplacementKind::Directory);
        vfs.attack_move_source_before_remove(&source);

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
        assert_eq!(
            std::fs::read(source.join("fremd.txt")).unwrap(),
            b"fremder-baum"
        );
        assert_eq!(
            std::fs::read(target.join("original.txt")).unwrap(),
            b"original"
        );
        assert_eq!(
            std::fs::read(vfs.move_displaced_path().join("original.txt")).unwrap(),
            b"original"
        );
        assert!(error.to_string().contains(&source.display().to_string()));
    }

    #[test]
    fn mutate_then_error_gilt_bei_anlage_und_parken_nie_als_unveraendert() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();

        let source_dir = root.join("quellordner");
        let destination_dir = root.join("zielordner");
        let created_target = destination_dir.join("quellordner");
        std::fs::create_dir(&source_dir).unwrap();
        std::fs::write(source_dir.join("kind.txt"), b"inhalt").unwrap();
        std::fs::create_dir(&destination_dir).unwrap();
        let create_vfs = FileopsRaceVfs::new(ForeignReplacementKind::Directory);
        create_vfs.fail_create_after_mutation_at(&created_target);
        let create_error = copy_items(
            FileOperationRequest {
                src: &create_vfs,
                dst: &create_vfs,
                items: std::slice::from_ref(&source_dir),
                dst_dir: &destination_dir,
                policy: OverwritePolicy::Overwrite,
                sandbox: &None,
            },
            &crate::Cancel::new(),
            &mut |_| {},
        )
        .unwrap_err();
        assert_eq!(error_code(&create_error), ErrorCode::OutcomeUnclear);
        assert!(created_target.is_dir());
        assert!(create_error
            .to_string()
            .contains(&created_target.display().to_string()));

        let source_file = root.join("quelldatei.txt");
        let file_destination = root.join("dateiziel");
        std::fs::write(&source_file, b"inhalt").unwrap();
        std::fs::create_dir(&file_destination).unwrap();
        let open_vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        open_vfs.fail_next_open_after_mutation();
        let open_error = copy_items(
            FileOperationRequest {
                src: &open_vfs,
                dst: &open_vfs,
                items: std::slice::from_ref(&source_file),
                dst_dir: &file_destination,
                policy: OverwritePolicy::Overwrite,
                sandbox: &None,
            },
            &crate::Cancel::new(),
            &mut |_| {},
        )
        .unwrap_err();
        assert_eq!(error_code(&open_error), ErrorCode::OutcomeUnclear);
        let open_recovery = std::fs::read_dir(&file_destination)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().contains("fileop-tmp"))
            })
            .unwrap();
        assert!(open_error
            .to_string()
            .contains(&open_recovery.display().to_string()));

        let parked_source = root.join("parkquelle");
        let parked_destination = root.join("parkziel");
        let parked_target = parked_destination.join("parkquelle");
        std::fs::create_dir(&parked_source).unwrap();
        std::fs::write(parked_source.join("kind.txt"), b"neu").unwrap();
        std::fs::create_dir(&parked_destination).unwrap();
        std::fs::write(&parked_target, b"alt").unwrap();
        let park_vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        park_vfs.fail_next_park_after_mutation();
        let park_error = copy_items(
            FileOperationRequest {
                src: &park_vfs,
                dst: &park_vfs,
                items: std::slice::from_ref(&parked_source),
                dst_dir: &parked_destination,
                policy: OverwritePolicy::Overwrite,
                sandbox: &None,
            },
            &crate::Cancel::new(),
            &mut |_| {},
        )
        .unwrap_err();
        let parked_recovery = park_vfs.observed_backup_path();
        assert_eq!(error_code(&park_error), ErrorCode::OutcomeUnclear);
        assert!(!parked_target.exists());
        assert_eq!(std::fs::read(&parked_recovery).unwrap(), b"alt");
        assert!(park_error
            .to_string()
            .contains(&parked_target.display().to_string()));
        assert!(park_error
            .to_string()
            .contains(&parked_recovery.display().to_string()));
        let missing = [
            ("create", &create_error, vec![created_target]),
            ("open", &open_error, vec![open_recovery]),
            ("park", &park_error, vec![parked_target, parked_recovery]),
        ]
        .into_iter()
        .filter_map(|(phase, error, expected)| {
            let paths = crate::error::recovery_paths(error);
            expected
                .iter()
                .any(|path| !paths.contains(&path.to_string_lossy().into_owned()))
                .then_some((phase, paths))
        })
        .collect::<Vec<_>>();
        assert!(
            missing.is_empty(),
            "Fehlende strukturierte Wirkungsnamen: {missing:?}"
        );
    }
