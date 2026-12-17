    #[test]
    fn testdouble_erzeugt_entfernungsproof_ohne_nachtraegliches_listing() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        let directory = root.join("ordner");
        let file = root.join("datei.txt");
        let moved = root.join("verschoben.txt");

        assert!(vfs
            .create_dir_with_removal_proof(&directory)
            .unwrap()
            .is_some());
        let (writer, proof) = vfs.open_write_new_with_removal_proof(&file).unwrap();
        drop(writer);
        assert!(proof.is_some());
        assert!(vfs
            .rename_noreplace_with_removal_proof(&file, &moved)
            .unwrap()
            .is_some());
        assert_eq!(
            vfs.proof_at_count(),
            0,
            "Der Fake muss den unveränderlichen Provider-Token innerhalb der Mutationsaktion liefern"
        );
    }

    #[test]
    fn park_syncfehler_behaelt_errorcode_nach_sicherem_restore() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let target = root.join("ziel.txt");
        std::fs::write(&target, b"altbestand").unwrap();
        let vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        vfs.arm_coded_sync_failure(ErrorCode::ConnectionLost);

        let error = match park_existing_target(&vfs, &target, &None) {
            Ok(_) => panic!("Der erzwungene Sync-Fehler muss sichtbar bleiben"),
            Err(error) => error,
        };

        assert_eq!(error_code(&error), ErrorCode::ConnectionLost);
        assert_eq!(std::fs::read(&target).unwrap(), b"altbestand");
        assert!(std::fs::read_dir(&root).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains("doppeldecker-replaced")
        }));
    }

    #[test]
    fn rollback_entfernt_keinen_ausgetauschten_zielbaum() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle");
        let destination = root.join("ziel");
        std::fs::create_dir_all(source.join("projekt")).unwrap();
        std::fs::write(source.join("projekt/neu.txt"), b"neu").unwrap();
        std::fs::create_dir(&destination).unwrap();
        let conflict = destination.join("projekt");
        std::fs::write(&conflict, b"altbestand").unwrap();

        let vfs = FileopsRaceVfs::swapping_created_target(&conflict);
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
        assert!(error.to_string().contains(&conflict.display().to_string()));
        assert!(error.to_string().contains(&backup.display().to_string()));
        assert_eq!(
            std::fs::read(conflict.join("fremd.txt")).unwrap(),
            b"fremd",
            "Der nach dem Anlegen ausgetauschte Zielbaum darf nie rekursiv entfernt werden"
        );
        assert_eq!(std::fs::read(&backup).unwrap(), b"altbestand");
        assert_eq!(
            std::fs::read(vfs.rollback_displaced_path().join("neu.txt")).unwrap(),
            b"neu"
        );
        assert_eq!(
            vfs.conditional_remove_count(),
            1,
            "Der Rollback muss die bei der Anlage gebundene bedingte Entfernung aufrufen"
        );
    }

    #[test]
    fn best_effort_move_entfernt_frisch_verifizierte_dateiquelle() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle.txt");
        let destination = root.join("ziel");
        let target = destination.join("quelle.txt");
        std::fs::write(&source, b"inhalt").unwrap();
        std::fs::create_dir(&destination).unwrap();
        let source_vfs = crate::LocalVfs::new();
        let destination_vfs = crate::LocalVfs::new();

        let stats = move_items(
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
        .unwrap();

        assert!(stats.source_removal_best_effort);
        assert!(!source.exists());
        assert_eq!(std::fs::read(target).unwrap(), b"inhalt");
    }

    #[test]
    fn fehler_behaelt_fruehere_best_effort_zielwirkung_in_teilbilanz() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source_dir = root.join("quelle");
        let destination = root.join("ziel");
        std::fs::create_dir(&source_dir).unwrap();
        std::fs::create_dir(&destination).unwrap();
        let first = source_dir.join("eins.txt");
        let second = source_dir.join("zwei.txt");
        std::fs::write(&first, b"eins").unwrap();
        std::fs::write(&second, b"zwei").unwrap();

        let source_vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        source_vfs.fail_best_effort_remove_at(&second);
        let target_vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        target_vfs.use_best_effort_commit();
        let mut actuals = FileOperationActuals::default();

        let error = move_items_with_conflict_proofs_tracked(
            FileOperationRequest {
                src: &source_vfs,
                dst: &target_vfs,
                items: &[first.clone(), second.clone()],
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

        assert_eq!(error_code(&error), ErrorCode::OutcomeUnclear);
        assert_eq!(actuals.target_copy_new_best_effort, Some(true));
        assert_eq!(actuals.source_removal_best_effort, Some(true));
        assert!(!first.exists());
        assert!(second.exists());
        assert_eq!(
            std::fs::read(destination.join("eins.txt")).unwrap(),
            b"eins"
        );
        assert_eq!(
            std::fs::read(destination.join("zwei.txt")).unwrap(),
            b"zwei"
        );
    }

    #[test]
    fn actuals_behalten_fruehere_best_effort_neuanlage_bei_spaeter_unklarheit() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source_dir = root.join("quelle");
        let destination = root.join("ziel");
        std::fs::create_dir(&source_dir).unwrap();
        std::fs::create_dir(&destination).unwrap();
        let first = source_dir.join("eins.txt");
        let second = source_dir.join("zwei.txt");
        std::fs::write(&first, b"eins").unwrap();
        std::fs::write(&second, b"zwei").unwrap();

        let source_vfs = crate::LocalVfs::new();
        let target_vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        target_vfs.use_best_effort_commit();
        target_vfs.fail_plain_rename_on_call(2);
        let mut actuals = FileOperationActuals::default();

        let error = copy_items_with_conflict_proofs_tracked(
            FileOperationRequest {
                src: &source_vfs,
                dst: &target_vfs,
                items: &[first, second],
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

        assert_eq!(error_code(&error), ErrorCode::OutcomeUnclear);
        assert_eq!(actuals.target_copy_new_best_effort, Some(true));
        assert_eq!(
            std::fs::read(destination.join("eins.txt")).unwrap(),
            b"eins"
        );
    }

    #[test]
    fn actuals_behalten_fruehere_best_effort_neuanlage_bei_spaeter_unveraenderter_absage() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source_dir = root.join("quelle");
        let destination = root.join("ziel");
        std::fs::create_dir(&source_dir).unwrap();
        std::fs::create_dir(&destination).unwrap();
        let first = source_dir.join("eins.txt");
        let second = source_dir.join("ordner");
        std::fs::write(&first, b"eins").unwrap();
        std::fs::create_dir(&second).unwrap();

        let source_vfs = crate::LocalVfs::new();
        let target_vfs = FileopsRaceVfs::failing_create_dir(&destination.join("ordner"));
        target_vfs.use_best_effort_commit();
        let mut actuals = FileOperationActuals::default();

        let error = copy_items_with_conflict_proofs_tracked(
            FileOperationRequest {
                src: &source_vfs,
                dst: &target_vfs,
                items: &[first, second],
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

        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(actuals.target_copy_new_best_effort, Some(true));
        assert_eq!(
            std::fs::read(destination.join("eins.txt")).unwrap(),
            b"eins"
        );
        assert!(!destination.join("ordner").exists());
    }

    #[test]
    fn actuals_behalten_fruehere_best_effort_ersetzung_bei_spaeter_unklarheit() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source_dir = root.join("quelle");
        let destination = root.join("ziel");
        std::fs::create_dir(&source_dir).unwrap();
        std::fs::create_dir(&destination).unwrap();
        let first = source_dir.join("eins.txt");
        let second = source_dir.join("zwei.txt");
        let first_target = destination.join("eins.txt");
        let second_target = destination.join("zwei.txt");
        std::fs::write(&first, b"eins-neu").unwrap();
        std::fs::write(&second, b"zwei-neu").unwrap();
        std::fs::write(&first_target, b"eins-alt").unwrap();
        std::fs::write(&second_target, b"zwei-alt").unwrap();

        let source_vfs = crate::LocalVfs::new();
        let target_vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        target_vfs.use_best_effort_commit();
        let conflicts = capture_file_conflict_proofs(
            &target_vfs,
            &[
                first_target.to_str().unwrap().to_owned(),
                second_target.to_str().unwrap().to_owned(),
            ],
        )
        .unwrap();
        target_vfs.fail_replace_plain_rename_on_call(2);
        let mut actuals = FileOperationActuals::default();

        let error = copy_items_with_conflict_proofs_tracked(
            FileOperationRequest {
                src: &source_vfs,
                dst: &target_vfs,
                items: &[first, second],
                dst_dir: &destination,
                policy: OverwritePolicy::Overwrite,
                sandbox: &None,
            },
            &conflicts,
            &Cancel::new(),
            &mut |_| {},
            &mut actuals,
        )
        .unwrap_err();

        assert_eq!(error_code(&error), ErrorCode::OutcomeUnclear);
        assert_eq!(actuals.target_replace_best_effort, Some(true));
        assert_eq!(std::fs::read(first_target).unwrap(), b"eins-neu");
    }

    #[test]
    fn create_dir_fehler_nach_moeglicher_wirkung_markiert_ziel_actual_unklar() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle");
        let destination = root.join("ziel");
        let source_dir = source.join("projekt");
        let target_dir = destination.join("projekt");
        std::fs::create_dir_all(&source_dir).unwrap();
        std::fs::create_dir(&destination).unwrap();
        let source_vfs = crate::LocalVfs::new();
        let target_vfs = FileopsRaceVfs::new(ForeignReplacementKind::Directory);
        target_vfs.use_best_effort_commit();
        target_vfs.fail_create_after_mutation_at(&target_dir);
        let mut actuals = FileOperationActuals::default();

        let error = copy_items_with_conflict_proofs_tracked(
            FileOperationRequest {
                src: &source_vfs,
                dst: &target_vfs,
                items: std::slice::from_ref(&source_dir),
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

        assert_eq!(error_code(&error), ErrorCode::OutcomeUnclear);
        assert_eq!(actuals.target_copy_new_best_effort, None);
        assert!(target_dir.is_dir());
    }

    #[test]
    fn rein_lesender_quell_verifyfehler_startet_keinen_best_effort_remove() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle.txt");
        let destination = root.join("ziel");
        std::fs::write(&source, b"inhalt").unwrap();
        std::fs::create_dir(&destination).unwrap();
        let source_vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        source_vfs.fail_best_effort_remove_at(&root.join("nur-proof-deaktivieren"));
        // Auswahlprüfung, Fortschrittsscan, Symlinkprüfung, Quellbindung und
        // Kopierlesen liegen davor; Aufruf sechs ist die rein lesende Prüfung im
        // Quellabbau unmittelbar vor seiner ersten möglichen Wirkung.
        source_vfs.fail_stat_on_call(6);
        let target_vfs = crate::LocalVfs::new();
        let mut actuals = FileOperationActuals::default();

        let error = move_items_with_conflict_proofs_tracked(
            FileOperationRequest {
                src: &source_vfs,
                dst: &target_vfs,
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

        assert_eq!(error_code(&error), ErrorCode::OutcomeUnclear);
        assert_eq!(actuals.source_removal_best_effort, Some(false));
        assert_eq!(std::fs::read(&source).unwrap(), b"inhalt");
        assert_eq!(
            std::fs::read(destination.join("quelle.txt")).unwrap(),
            b"inhalt"
        );
    }

    #[test]
    fn nicht_utf8_quellname_stoppt_rekursive_kopie_vor_jeder_mutation() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle");
        let selected = source.join("ordner");
        let destination = root.join("ziel");
        std::fs::create_dir_all(&selected).unwrap();
        std::fs::create_dir(&destination).unwrap();
        std::fs::write(destination.join("fremd.txt"), b"fremd").unwrap();
        let source_vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        source_vfs.return_unsafe_listing_at(&selected);

        let error = copy_items(
            FileOperationRequest {
                src: &source_vfs,
                dst: &crate::LocalVfs::new(),
                items: std::slice::from_ref(&selected),
                dst_dir: &destination,
                policy: OverwritePolicy::Overwrite,
                sandbox: &None,
            },
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap_err();

        assert_eq!(error_code(&error), ErrorCode::InvalidData);
        assert!(!destination.join("ordner").exists());
        assert_eq!(
            std::fs::read(destination.join("fremd.txt")).unwrap(),
            b"fremd"
        );
        assert_eq!(std::fs::read_dir(&selected).unwrap().count(), 0);
    }

    #[test]
    fn additive_kopie_bilanziert_undekodierbaren_provider_kindnamen() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let selected = root.join("quelle/ordner");
        let destination = root.join("ziel");
        std::fs::create_dir_all(&selected).unwrap();
        std::fs::create_dir(&destination).unwrap();
        std::fs::write(selected.join("sicher.txt"), b"sicher").unwrap();
        let source_vfs = FileopsRaceVfs::new(ForeignReplacementKind::File);
        source_vfs.return_unsafe_listing_at(&selected);
        let stats = copy_items(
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
        .expect("Der sichere unabhängige Kindinhalt muss kopierbar sein");
        assert_eq!(stats.files, 1);
        assert_eq!(stats.skipped, 1);
        assert!(stats
            .source_read_limitations
            .join("\n")
            .contains("726177ff"));
        assert_eq!(
            std::fs::read(destination.join("ordner/sicher.txt")).unwrap(),
            b"sicher"
        );
        assert_eq!(
            std::fs::read(selected.join("sicher.txt")).unwrap(),
            b"sicher"
        );
        assert_eq!(
            std::fs::read_dir(destination.join("ordner"))
                .unwrap()
                .count(),
            1
        );
    }
