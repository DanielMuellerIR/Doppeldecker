    #[test]
    fn best_effort_commit_klaert_verbindungsverlust_per_listing() {
        // Fall A: Der Commit hat gewirkt — das klärende Listing belegt den Erfolg.
        let committed = ScriptedCommitVfs::new(
            vec![
                Ok(commit_listing(
                    &[(".ziel.txt.doppeldecker-fileop-tmp-1-1", false)],
                    true,
                )),
                Ok(commit_listing(&[("ziel.txt", false)], true)),
            ],
            Err(commit_lost()),
        );
        best_effort_commit_new(
            &committed,
            Path::new(TEMP),
            Path::new("/pane/ziel.txt"),
            None,
        )
        .unwrap();
        assert_eq!(committed.mutation_count(), 1, "keine blinde Wiederholung");
        // Fall B: unverändert — der stabile Code bleibt connection_lost.
        let unchanged = ScriptedCommitVfs::new(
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
            Err(commit_lost()),
        );
        let error = best_effort_commit_new(
            &unchanged,
            Path::new(TEMP),
            Path::new("/pane/ziel.txt"),
            None,
        )
        .unwrap_err();
        assert_eq!(error_code(&error), ErrorCode::ConnectionLost);
        // Fall C: Klärung unmöglich — Ausgang ehrlich unklar.
        let unclear = ScriptedCommitVfs::new(
            vec![
                Ok(commit_listing(
                    &[(".ziel.txt.doppeldecker-fileop-tmp-1-1", false)],
                    true,
                )),
                Err(io::Error::new(io::ErrorKind::UnexpectedEof, "weiter weg")),
            ],
            Err(commit_lost()),
        );
        let error =
            best_effort_commit_new(&unclear, Path::new(TEMP), Path::new("/pane/ziel.txt"), None)
                .unwrap_err();
        assert_eq!(error_code(&error), ErrorCode::OutcomeUnclear);
    }

    #[test]
    fn best_effort_commit_reclaimt_genau_einmal_und_meldet_scheiternde_klaerung() {
        // Erfolgsklärung nach Verbindungsverlust nutzt genau einen Reclaim.
        let committed = ScriptedCommitVfs::new(
            vec![
                Ok(commit_listing(
                    &[(".ziel.txt.doppeldecker-fileop-tmp-1-1", false)],
                    true,
                )),
                Ok(commit_listing(&[("ziel.txt", false)], true)),
            ],
            Err(commit_lost()),
        );
        best_effort_commit_new(
            &committed,
            Path::new(TEMP),
            Path::new("/pane/ziel.txt"),
            None,
        )
        .unwrap();
        assert_eq!(committed.reclaims.load(Ordering::SeqCst), 1);
        // Scheitert schon der identitätsgeprüfte Neuaufbau, bleibt der Ausgang unklar.
        let broken = ScriptedCommitVfs::new(
            vec![Ok(commit_listing(
                &[(".ziel.txt.doppeldecker-fileop-tmp-1-1", false)],
                true,
            ))],
            Err(commit_lost()),
        );
        *broken.reclaim_result.lock().unwrap() = Some(Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "andere Serveridentität",
        )));
        let error =
            best_effort_commit_new(&broken, Path::new(TEMP), Path::new("/pane/ziel.txt"), None)
                .unwrap_err();
        assert_eq!(error_code(&error), ErrorCode::OutcomeUnclear);
        assert_eq!(broken.reclaims.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn best_effort_commit_prueft_die_bekannte_groesse_im_readback() {
        let mut before = commit_listing(&[(".ziel.txt.doppeldecker-fileop-tmp-1-1", false)], true);
        before.entries[0].entry.size = 11;
        let vfs = ScriptedCommitVfs::new(
            vec![Ok(before), Ok(commit_listing(&[("ziel.txt", false)], true))],
            Ok(()),
        );
        // Erst der Readback meldet 0 statt der vollständig geschriebenen 11 Byte.
        let error =
            best_effort_commit_new(&vfs, Path::new(TEMP), Path::new("/pane/ziel.txt"), Some(11))
                .unwrap_err();
        assert_eq!(error_code(&error), ErrorCode::OutcomeUnclear);
    }

    #[test]
    fn best_effort_commit_verlangt_vollstaendiges_und_sicher_dekodiertes_listing() {
        let incomplete = ScriptedCommitVfs::new(
            vec![Ok(commit_listing(
                &[(".ziel.txt.doppeldecker-fileop-tmp-1-1", false)],
                false,
            ))],
            Ok(()),
        );
        let error = best_effort_commit_new(
            &incomplete,
            Path::new(TEMP),
            Path::new("/pane/ziel.txt"),
            None,
        )
        .unwrap_err();
        assert_eq!(error_code(&error), ErrorCode::InvalidData);
        assert_eq!(incomplete.mutation_count(), 0);

        let mut unsafe_listing =
            commit_listing(&[(".ziel.txt.doppeldecker-fileop-tmp-1-1", false)], true);
        let mut raw = proof_entry("kaputt", false);
        raw.safely_decoded = false;
        raw.raw_name = vec![0xff, 0xfe];
        unsafe_listing.entries.push(raw);
        let undecodable = ScriptedCommitVfs::new(vec![Ok(unsafe_listing)], Ok(()));
        let error = best_effort_commit_new(
            &undecodable,
            Path::new(TEMP),
            Path::new("/pane/ziel.txt"),
            None,
        )
        .unwrap_err();
        assert_eq!(error_code(&error), ErrorCode::InvalidData);
        assert_eq!(undecodable.mutation_count(), 0);
    }

    /// Ein Nullbyte im Namen endet auf dem Weg zu einem Provider die Zeichenkette.
    /// Der Nutzer würde einen anderen Namen bestätigen als angelegt wird.
    #[test]
    fn nullbyte_im_namen_wird_abgewiesen() {
        assert!(validate_file_name("normal.txt").is_ok());
        assert!(validate_file_name("neu\0boese").is_err());
        assert!(validate_file_name("\0").is_err());
        assert!(validate_file_name("..").is_err());
        assert!(validate_file_name("a/b").is_err());
    }

    /// Regression: Ein `..` nach einer noch nicht vorhandenen Komponente führte
    /// an der Sandbox-Schranke vorbei.
    ///
    /// `canonical_existing` löst nur den nächsten vorhandenen Vorfahren auf. Bei
    /// `<sandbox>/fehlt/../../draussen/datei.txt` war das die Sandbox selbst, der
    /// Rest fiel weg — und der Pfad galt als erlaubt. Sobald `fehlt` später
    /// entsteht, zeigt derselbe Pfad aus der Sandbox heraus.
    #[test]
    fn sandbox_weist_ein_punktpunkt_nach_fehlender_komponente_ab() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let sandbox = root.join("sandbox");
        std::fs::create_dir_all(&sandbox).unwrap();
        std::fs::create_dir_all(root.join("draussen")).unwrap();

        let escape = sandbox.join("fehlt/../../draussen/datei.txt");
        let error = guard(&Some(sandbox.clone()), &escape).unwrap_err();
        assert_eq!(error_code(&error), ErrorCode::SandboxViolation);

        // Der schon vorher erkannte Fall bleibt erkannt.
        let direct = sandbox.join("../draussen/datei.txt");
        assert_eq!(
            error_code(&guard(&Some(sandbox.clone()), &direct).unwrap_err()),
            ErrorCode::SandboxViolation
        );

        // Ein gewöhnliches, noch nicht vorhandenes Ziel bleibt erlaubt.
        guard(&Some(sandbox.clone()), &sandbox.join("neu/tief/datei.txt")).unwrap();
        guard(&Some(sandbox.clone()), &sandbox.join("datei.txt")).unwrap();
    }

    /// Testinhalt fester Länge, damit sich zwei Stände nur im Inhalt unterscheiden
    /// und nicht schon an der Dateigröße auffallen.
    fn conflict_content(tag: &str, index: usize) -> Vec<u8> {
        format!("{tag}{index:04}").into_bytes()
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config {
            cases: 64,
            .. proptest::test_runner::Config::default()
        })]

        /// Ein nicht bestätigtes Ersetzungsziel darf sich niemals ändern.
        ///
        /// `expected_replacement_for` weist ein unbestätigtes Ziel mit `plan_drift`
        /// ab. Die Kopie ist aber nicht transaktional: Vorher bestätigte Ziele
        /// dürfen bereits ersetzt sein. Der Test prüft deshalb genau die enge
        /// Zusage — **kein** unbestätigtes Ziel trägt hinterher neuen Inhalt —
        /// und zusätzlich, dass ein vollständig bestätigter Satz wirklich
        /// durchläuft.
        #[test]
        fn unbestaetigte_ziele_bleiben_bei_jeder_bestaetigungsteilmenge_unberuehrt(
            confirmed_mask in proptest::collection::vec(proptest::bool::ANY, 3..6),
        ) {
            let temp = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(temp.path()).unwrap();
            let source = root.join("quelle");
            let destination = root.join("ziel");
            std::fs::create_dir_all(&source).unwrap();
            std::fs::create_dir_all(&destination).unwrap();

            let mut items = Vec::new();
            let mut conflicts = Vec::new();
            for (index, _) in confirmed_mask.iter().enumerate() {
                let name = format!("kollision-{index}");
                std::fs::write(source.join(&name), conflict_content("N", index)).unwrap();
                std::fs::write(destination.join(&name), conflict_content("A", index)).unwrap();
                items.push(source.join(&name));
                conflicts.push(destination.join(&name));
            }

            let vfs = crate::vfs::LocalVfs::new();
            let all_proofs = capture_file_conflict_proofs(
                &vfs,
                &conflicts
                    .iter()
                    .map(|path| path.to_string_lossy().into_owned())
                    .collect::<Vec<_>>(),
            )
            .unwrap();
            let confirmed: Vec<FileConflictProof> = all_proofs
                .iter()
                .filter(|proof| {
                    let index: usize = proof
                        .path
                        .rsplit('-')
                        .next()
                        .and_then(|value| value.parse().ok())
                        .expect("Konfliktname trägt seinen Index");
                    confirmed_mask[index]
                })
                .cloned()
                .collect();

            let result = copy_items_with_conflict_proofs(
                FileOperationRequest {
                    src: &vfs,
                    dst: &vfs,
                    items: &items,
                    dst_dir: &destination,
                    policy: OverwritePolicy::Overwrite,
                    sandbox: &None,
                },
                &confirmed,
                &crate::Cancel::new(),
                &mut |_| {},
            );

            for (index, is_confirmed) in confirmed_mask.iter().enumerate() {
                if *is_confirmed {
                    continue;
                }
                let target = destination.join(format!("kollision-{index}"));
                proptest::prop_assert_eq!(
                    std::fs::read(&target).unwrap(),
                    conflict_content("A", index),
                    "unbestätigtes Ziel {} wurde verändert",
                    target.display()
                );
            }

            if confirmed_mask.iter().all(|confirmed| *confirmed) {
                proptest::prop_assert!(
                    result.is_ok(),
                    "ein vollständig bestätigter Satz muss durchlaufen: {:?}",
                    result.err()
                );
                for index in 0..confirmed_mask.len() {
                    proptest::prop_assert_eq!(
                        std::fs::read(destination.join(format!("kollision-{index}"))).unwrap(),
                        conflict_content("N", index)
                    );
                }
            } else {
                proptest::prop_assert!(
                    result.is_err(),
                    "ein unvollständig bestätigter Satz darf nicht als Erfolg enden"
                );
                proptest::prop_assert_eq!(
                    error_code(&result.unwrap_err()),
                    ErrorCode::PlanDrift
                );
            }
        }
    }
