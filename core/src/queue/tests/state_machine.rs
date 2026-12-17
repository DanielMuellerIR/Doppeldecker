    // ------------------------------------------------------------------
    // Modellbasierter Test der Queue-Zustandsmaschine
    //
    // Die Zustandsmaschine liegt verteilt in vielen Methoden; jede prüft ihre
    // erlaubten Ausgangszustände selbst. Der folgende Test schreibt dieselben
    // Regeln noch einmal unabhängig als kleines Modell auf und lässt proptest
    // zufällige Bedienfolgen gegen Modell und echte Queue laufen. Verglichen
    // wird nach jedem einzelnen Schritt: ob die Handlung überhaupt erlaubt war
    // (Ok gegen Err), Reihenfolge und Zustand aller Einträge, Pause- und
    // Fehlerschalter, die Vorschau `has_runnable` und der tatsächlich auf Platte
    // liegende Journalstand.
    // ------------------------------------------------------------------

    /// Eine einzelne Bedienhandlung an der Queue. Der Index wird im Test modulo
    /// Listenlänge gerechnet, damit der Generator keine ungültigen Kombinationen
    /// erzeugen muss und ein Gegenbeispiel gut schrumpft.
    #[derive(Clone, Copy, Debug)]
    enum QueueStep {
        Enqueue,
        EnqueueClaimed,
        ClaimNext,
        MarkRunning(usize),
        Complete(usize),
        Cancel(usize),
        Fail(usize),
        FailCoded {
            index: usize,
            outcome_unclear: bool,
        },
        AcknowledgeUnclear {
            index: usize,
            reviewed: bool,
        },
        RequireConfirmation {
            index: usize,
            kind: ModelAttention,
        },
        Approve {
            index: usize,
            correct_phrase: bool,
        },
        DiscardAttention(usize),
        Retry(usize),
        RemovePending(usize),
        MovePending {
            index: usize,
            forward: bool,
        },
        SetPaused(bool),
        SetStopOnError(bool),
        /// Prozessende und Neustart: Journal schließen und erneut öffnen.
        Reopen,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum ModelAttention {
        None,
        Manual,
        ConflictsChanged,
        RemoteRun,
    }

    /// Der Modellzustand eines Eintrags. Mehr braucht die Zustandsmaschine
    /// nicht: Operation, Fortschritt und Fehlertext ändern keinen Übergang.
    #[derive(Clone, Debug, PartialEq, Eq)]
    struct ModelEntry {
        id: String,
        state: QueueState,
        attention: ModelAttention,
        error_code: Option<crate::ErrorCode>,
        attempts: u32,
    }

    #[derive(Clone, Debug, Default)]
    struct QueueModel {
        entries: Vec<ModelEntry>,
        paused: bool,
        stop_on_error: bool,
    }

    impl QueueModel {
        fn is_terminal(state: QueueState) -> bool {
            matches!(
                state,
                QueueState::Completed | QueueState::Failed | QueueState::Cancelled
            )
        }

        /// Der Scheduler nimmt immer nur den vordersten offenen Eintrag. Ein
        /// bestätigungspflichtiger oder unterbrochener Eintrag davor hält die
        /// Reihenfolge bewusst an, statt übersprungen zu werden.
        fn claimable(&self) -> Option<usize> {
            // Die fensterlokale Ausführungslease gilt für die ganze Queue. Auch
            // ein durch späteren Retry davor eingereihter Pending-Eintrag darf
            // deshalb keinen zweiten Lauf neben einem aktiven Eintrag starten.
            let execution_lease_held = self
                .entries
                .iter()
                .any(|entry| matches!(entry.state, QueueState::Validating | QueueState::Running));
            if self.paused || execution_lease_held {
                return None;
            }
            let index = self
                .entries
                .iter()
                .position(|entry| !Self::is_terminal(entry.state))?;
            (self.entries[index].state == QueueState::Pending).then_some(index)
        }

        /// Der Claim selbst: Er setzt den Eintrag auf `Validating` und zählt den
        /// Versuch hoch, bevor irgendetwas geprüft oder mutiert wird.
        fn claim_next(&mut self) -> Option<String> {
            let index = self.claimable()?;
            let entry = &mut self.entries[index];
            entry.state = QueueState::Validating;
            entry.attempts = entry.attempts.saturating_add(1);
            Some(entry.id.clone())
        }

        /// Ein unmittelbares CLI-Enqueue darf nur starten, wenn gar nichts
        /// Offenes davor liegt.
        fn accepts_immediate_claim(&self) -> bool {
            !self.paused
                && self
                    .entries
                    .iter()
                    .all(|entry| Self::is_terminal(entry.state))
        }

        fn index_of(&self, index: usize) -> Option<usize> {
            (!self.entries.is_empty()).then(|| index % self.entries.len())
        }
    }

    /// Die im Test verwendete Bestätigungsphrase. Sie hängt nur an der
    /// Operations-ID und übersteht damit auch einen simulierten Neustart.
    fn model_confirmation(id: &str) -> String {
        format!("bestaetige-{id}")
    }

    fn queue_step_strategy() -> impl proptest::strategy::Strategy<Value = QueueStep> {
        use proptest::strategy::{Just, Strategy};
        proptest::prop_oneof![
            3 => Just(QueueStep::Enqueue),
            1 => Just(QueueStep::EnqueueClaimed),
            4 => Just(QueueStep::ClaimNext),
            3 => (0_usize..6).prop_map(QueueStep::MarkRunning),
            2 => (0_usize..6).prop_map(QueueStep::Complete),
            1 => (0_usize..6).prop_map(QueueStep::Cancel),
            2 => (0_usize..6).prop_map(QueueStep::Fail),
            2 => (0_usize..6, proptest::bool::ANY)
                .prop_map(|(index, outcome_unclear)| QueueStep::FailCoded {
                    index,
                    outcome_unclear,
                }),
            1 => (0_usize..6, proptest::bool::ANY)
                .prop_map(|(index, reviewed)| QueueStep::AcknowledgeUnclear {
                    index,
                    reviewed,
                }),
            3 => (0_usize..6, proptest::sample::select(vec![
                    ModelAttention::Manual,
                    ModelAttention::ConflictsChanged,
                    ModelAttention::RemoteRun,
                ]))
                .prop_map(|(index, kind)| QueueStep::RequireConfirmation { index, kind }),
            3 => (0_usize..6, proptest::bool::ANY)
                .prop_map(|(index, correct_phrase)| QueueStep::Approve { index, correct_phrase }),
            2 => (0_usize..6).prop_map(QueueStep::DiscardAttention),
            2 => (0_usize..6).prop_map(QueueStep::Retry),
            2 => (0_usize..6).prop_map(QueueStep::RemovePending),
            2 => (0_usize..6, proptest::bool::ANY)
                .prop_map(|(index, forward)| QueueStep::MovePending { index, forward }),
            2 => proptest::bool::ANY.prop_map(QueueStep::SetPaused),
            1 => proptest::bool::ANY.prop_map(QueueStep::SetStopOnError),
            1 => Just(QueueStep::Reopen),
        ]
    }

    /// Vergleicht nach jedem Schritt den gesamten beobachtbaren Queue-Zustand mit
    /// dem Modell und prüft zusätzlich die Invarianten, die keine einzelne
    /// Methode allein zusichern kann.
    fn assert_queue_matches_model(
        queue: &OperationQueue,
        model: &QueueModel,
        path: &Path,
        step: &QueueStep,
    ) -> Result<(), proptest::test_runner::TestCaseError> {
        let snapshot = queue.snapshot();
        proptest::prop_assert_eq!(
            snapshot.entries.len(),
            model.entries.len(),
            "Eintragszahl nach {:?}",
            step
        );
        for (real, expected) in snapshot.entries.iter().zip(&model.entries) {
            proptest::prop_assert_eq!(
                &real.operation_id,
                &expected.id,
                "Reihenfolge nach {:?}",
                step
            );
            proptest::prop_assert_eq!(real.state, expected.state, "Zustand nach {:?}", step);
            let real_attention = match real.attention.as_ref() {
                None => ModelAttention::None,
                Some(QueueAttention::Manual { .. }) => ModelAttention::Manual,
                Some(QueueAttention::ConflictsChanged { .. }) => ModelAttention::ConflictsChanged,
                Some(QueueAttention::RemoteRun { .. }) => ModelAttention::RemoteRun,
                Some(other) => {
                    return Err(proptest::test_runner::TestCaseError::fail(format!(
                        "unerwartete Bestätigungsart {other:?} nach {step:?}"
                    )))
                }
            };
            proptest::prop_assert_eq!(
                real_attention,
                expected.attention,
                "Bestätigungsart nach {:?}",
                step
            );
            proptest::prop_assert_eq!(
                real.error_code,
                expected.error_code,
                "Fehlercode nach {:?}",
                step
            );
            proptest::prop_assert_eq!(real.attempts, expected.attempts, "Versuche nach {:?}", step);
            // Der persistierte Datensatz muss in sich stimmig bleiben: Genau ein
            // `AwaitingConfirmation` trägt Bestätigungsdaten, jeder andere Zustand
            // keine. Das Öffnen weist alles andere als beschädigt ab.
            proptest::prop_assert_eq!(
                real.attention.is_some(),
                real.state == QueueState::AwaitingConfirmation,
                "Bestätigungsdaten passen nicht zum Zustand nach {:?}",
                step
            );
        }
        proptest::prop_assert_eq!(snapshot.paused, model.paused, "Pause nach {:?}", step);
        proptest::prop_assert_eq!(
            snapshot.stop_on_error,
            model.stop_on_error,
            "Stop-on-error nach {:?}",
            step
        );
        // Single-Flight: Nie darf mehr als ein Eintrag gleichzeitig geprüft oder
        // ausgeführt werden.
        let active = snapshot
            .entries
            .iter()
            .filter(|entry| matches!(entry.state, QueueState::Validating | QueueState::Running))
            .count();
        proptest::prop_assert!(active <= 1, "{active} aktive Einträge nach {step:?}");
        // Die Vorschau, die der Worker zum Anlaufen benutzt, darf nie etwas
        // anderes behaupten als der nachfolgende Claim tatsächlich tut.
        proptest::prop_assert_eq!(
            queue.has_runnable(),
            model.claimable().is_some(),
            "has_runnable nach {:?}",
            step
        );
        // In-Memory-Sicht und Journaldatei müssen nach jedem Schritt Byte für
        // Byte dieselbe Lage beschreiben.
        let persisted = read_snapshot(path).unwrap();
        proptest::prop_assert_eq!(persisted, snapshot, "Journaldatei nach {:?}", step);
        Ok(())
    }

    fn run_queue_state_machine(
        steps: &[QueueStep],
    ) -> Result<(), proptest::test_runner::TestCaseError> {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let mut queue = OperationQueue::open(&path).unwrap();
        let mut model = QueueModel::default();
        let mut created = 0_usize;

        for step in steps {
            match *step {
                QueueStep::Enqueue => {
                    created += 1;
                    let entry = queue
                        .enqueue(file_operation(&format!("op{created}")))
                        .unwrap();
                    model.entries.push(ModelEntry {
                        id: entry.operation_id,
                        state: QueueState::Pending,
                        attention: ModelAttention::None,
                        error_code: None,
                        attempts: 0,
                    });
                }
                QueueStep::EnqueueClaimed => {
                    created += 1;
                    let allowed = model.accepts_immediate_claim();
                    let result = queue.enqueue_claimed(file_operation(&format!("cli{created}")));
                    proptest::prop_assert_eq!(result.is_ok(), allowed, "enqueue_claimed erlaubt?");
                    match result {
                        Ok(entry) => model.entries.push(ModelEntry {
                            id: entry.operation_id,
                            state: QueueState::Validating,
                            attention: ModelAttention::None,
                            error_code: None,
                            attempts: 1,
                        }),
                        Err(error) => proptest::prop_assert_eq!(
                            error.kind(),
                            io::ErrorKind::WouldBlock,
                            "abgewiesenes CLI-Enqueue meldet WouldBlock"
                        ),
                    }
                }
                QueueStep::ClaimNext => {
                    let expected = model.claim_next();
                    let claimed = queue.claim_next().unwrap();
                    proptest::prop_assert_eq!(
                        claimed.map(|entry| entry.operation_id),
                        expected,
                        "claim_next wählt denselben Eintrag"
                    );
                }
                QueueStep::MarkRunning(index) => {
                    let Some(index) = model.index_of(index) else {
                        continue;
                    };
                    let allowed = model.entries[index].state == QueueState::Validating;
                    let result = queue.mark_running(&model.entries[index].id);
                    proptest::prop_assert_eq!(result.is_ok(), allowed, "mark_running erlaubt?");
                    if allowed {
                        model.entries[index].state = QueueState::Running;
                    }
                }
                QueueStep::Complete(index) | QueueStep::Cancel(index) => {
                    let Some(index) = model.index_of(index) else {
                        continue;
                    };
                    let cancelled = matches!(step, QueueStep::Cancel(_));
                    let allowed = model.entries[index].state == QueueState::Running;
                    let id = model.entries[index].id.clone();
                    let result = if cancelled {
                        queue.cancel(&id, Progress::default())
                    } else {
                        queue.complete(&id, Progress::default())
                    };
                    proptest::prop_assert_eq!(result.is_ok(), allowed, "Abschluss erlaubt?");
                    if allowed {
                        model.entries[index].state = if cancelled {
                            QueueState::Cancelled
                        } else {
                            QueueState::Completed
                        };
                    }
                }
                QueueStep::Fail(index) => {
                    let Some(index) = model.index_of(index) else {
                        continue;
                    };
                    let allowed = matches!(
                        model.entries[index].state,
                        QueueState::Validating | QueueState::Running
                    );
                    let result =
                        queue.fail(&model.entries[index].id, Progress::default(), "Testfehler");
                    proptest::prop_assert_eq!(result.is_ok(), allowed, "fail erlaubt?");
                    if allowed {
                        model.entries[index].state = QueueState::Failed;
                        model.entries[index].error_code = None;
                        // Stop-on-error hält die ganze Queue an, nicht nur den
                        // betroffenen Eintrag.
                        if model.stop_on_error {
                            model.paused = true;
                        }
                    }
                }
                QueueStep::FailCoded {
                    index,
                    outcome_unclear,
                } => {
                    let Some(index) = model.index_of(index) else {
                        continue;
                    };
                    let allowed = matches!(
                        model.entries[index].state,
                        QueueState::Validating | QueueState::Running
                    );
                    let code = if outcome_unclear {
                        crate::ErrorCode::OutcomeUnclear
                    } else {
                        crate::ErrorCode::Io
                    };
                    let error = crate::coded_error(io::ErrorKind::Other, code, "Testfehler");
                    let result =
                        queue.fail_coded(&model.entries[index].id, Progress::default(), &error);
                    proptest::prop_assert_eq!(result.is_ok(), allowed, "fail_coded erlaubt?");
                    if allowed {
                        model.entries[index].state = QueueState::Failed;
                        model.entries[index].error_code = Some(code);
                        if model.stop_on_error {
                            model.paused = true;
                        }
                    }
                }
                QueueStep::AcknowledgeUnclear { index, reviewed } => {
                    let Some(index) = model.index_of(index) else {
                        continue;
                    };
                    let allowed = matches!(
                        model.entries[index].state,
                        QueueState::Failed | QueueState::Interrupted
                    ) && model.entries[index].error_code
                        == Some(crate::ErrorCode::OutcomeUnclear)
                        && reviewed;
                    let result =
                        queue.acknowledge_unclear_outcome(&model.entries[index].id, reviewed);
                    proptest::prop_assert_eq!(
                        result.is_ok(),
                        allowed,
                        "unklaren Ausgang schließen erlaubt?"
                    );
                    if allowed {
                        model.entries[index].state = QueueState::Cancelled;
                    }
                }
                QueueStep::RequireConfirmation { index, kind } => {
                    let Some(index) = model.index_of(index) else {
                        continue;
                    };
                    let allowed = model.entries[index].state == QueueState::Validating;
                    let id = model.entries[index].id.clone();
                    let attention = match kind {
                        ModelAttention::Manual => QueueAttention::Manual {
                            reason: format!("Neue Lage für {id}"),
                            confirmation: model_confirmation(&id),
                        },
                        ModelAttention::ConflictsChanged => QueueAttention::ConflictsChanged {
                            reason: format!("Neue Konfliktlage für {id}"),
                            confirmation: model_confirmation(&id),
                            current_conflicts: Vec::new(),
                            current_conflict_proofs: Vec::new(),
                        },
                        ModelAttention::RemoteRun => QueueAttention::RemoteRun {
                            reason: format!("Remote-Lauf für {id}"),
                            confirmation: model_confirmation(&id),
                        },
                        ModelAttention::None => unreachable!("Generator erzeugt eine Rückfrage"),
                    };
                    let result = queue.require_confirmation(&id, attention);
                    proptest::prop_assert_eq!(result.is_ok(), allowed, "Rückfrage erlaubt?");
                    if allowed {
                        model.entries[index].state = QueueState::AwaitingConfirmation;
                        model.entries[index].attention = kind;
                    }
                }
                QueueStep::Approve {
                    index,
                    correct_phrase,
                } => {
                    let Some(index) = model.index_of(index) else {
                        continue;
                    };
                    let id = model.entries[index].id.clone();
                    let awaiting = model.entries[index].state == QueueState::AwaitingConfirmation;
                    let kind = model.entries[index].attention;
                    let phrase = if correct_phrase {
                        model_confirmation(&id)
                    } else {
                        format!("falsch-{id}")
                    };
                    let result = queue.approve_attention(&id, &phrase);
                    proptest::prop_assert_eq!(
                        result.is_ok(),
                        awaiting && correct_phrase && kind != ModelAttention::RemoteRun,
                        "Bestätigung erlaubt?"
                    );
                    match result {
                        Ok(()) => {
                            model.entries[index].state = QueueState::Pending;
                            model.entries[index].attention = ModelAttention::None;
                            model.entries[index].error_code = None;
                        }
                        Err(error) if awaiting && !correct_phrase => proptest::prop_assert_eq!(
                            crate::error::error_code(&error),
                            crate::ErrorCode::ConfirmationMismatch,
                            "falsche Phrase meldet den maschinenlesbaren Code"
                        ),
                        Err(_) => {}
                    }
                }
                QueueStep::DiscardAttention(index) => {
                    let Some(index) = model.index_of(index) else {
                        continue;
                    };
                    let allowed = model.entries[index].state == QueueState::AwaitingConfirmation
                        && model.entries[index].attention != ModelAttention::RemoteRun;
                    let result = queue.discard_attention(&model.entries[index].id);
                    proptest::prop_assert_eq!(result.is_ok(), allowed, "Verwerfen erlaubt?");
                    if allowed {
                        model.entries[index].state = QueueState::Cancelled;
                        model.entries[index].attention = ModelAttention::None;
                        model.entries[index].error_code = None;
                    }
                }
                QueueStep::Retry(index) => {
                    let Some(index) = model.index_of(index) else {
                        continue;
                    };
                    let allowed = matches!(
                        model.entries[index].state,
                        QueueState::Failed | QueueState::Cancelled | QueueState::Interrupted
                    ) && model.entries[index].error_code
                        != Some(crate::ErrorCode::OutcomeUnclear);
                    let result = queue.retry(&model.entries[index].id);
                    proptest::prop_assert_eq!(result.is_ok(), allowed, "retry erlaubt?");
                    if allowed {
                        model.entries[index].state = QueueState::Pending;
                        model.entries[index].attention = ModelAttention::None;
                        model.entries[index].error_code = None;
                    }
                }
                QueueStep::RemovePending(index) => {
                    let Some(index) = model.index_of(index) else {
                        continue;
                    };
                    let allowed = model.entries[index].state == QueueState::Pending;
                    let result = queue.remove_pending(&model.entries[index].id);
                    proptest::prop_assert_eq!(result.is_ok(), allowed, "Entfernen erlaubt?");
                    if allowed {
                        model.entries.remove(index);
                    }
                }
                QueueStep::MovePending { index, forward } => {
                    let Some(index) = model.index_of(index) else {
                        continue;
                    };
                    let allowed = model.entries[index].state == QueueState::Pending;
                    let delta = if forward { 1 } else { -1 };
                    let result = queue.move_pending(&model.entries[index].id, delta);
                    proptest::prop_assert_eq!(result.is_ok(), allowed, "Umordnen erlaubt?");
                    if allowed {
                        // Nur benachbarte wartende Plätze dürfen tauschen. Ein
                        // offener Prüf-/Recoveryeintrag begrenzt dieses Segment;
                        // abgeschlossene Historie darf dazwischen stehen.
                        let pending = model
                            .entries
                            .iter()
                            .enumerate()
                            .filter_map(|(position, entry)| {
                                (entry.state == QueueState::Pending).then_some(position)
                            })
                            .collect::<Vec<_>>();
                        let slot = pending
                            .iter()
                            .position(|position| *position == index)
                            .unwrap();
                        let other_slot = if forward {
                            slot.checked_add(1).filter(|slot| *slot < pending.len())
                        } else {
                            slot.checked_sub(1)
                        };
                        let other = other_slot.map(|slot| pending[slot]);
                        if let Some(other) = other {
                            let segment = &model.entries[index.min(other)..=index.max(other)];
                            if segment.iter().all(|entry| {
                                entry.state == QueueState::Pending
                                    || QueueModel::is_terminal(entry.state)
                            }) {
                                model.entries.swap(index, other);
                            }
                        }
                    }
                }
                QueueStep::SetPaused(paused) => {
                    queue.set_paused(paused).unwrap();
                    model.paused = paused;
                }
                QueueStep::SetStopOnError(stop) => {
                    queue.set_stop_on_error(stop).unwrap();
                    model.stop_on_error = stop;
                }
                QueueStep::Reopen => {
                    drop(queue);
                    queue = OperationQueue::open(&path).unwrap();
                    for entry in &mut model.entries {
                        // Ein Prozessende während Prüfung oder Ausführung ist die
                        // Crash-Grenze: Der Eintrag wird sichtbar unterbrochen und
                        // läuft nie still weiter.
                        if matches!(entry.state, QueueState::Validating | QueueState::Running) {
                            entry.state = QueueState::Interrupted;
                            entry.error_code = Some(crate::ErrorCode::Interrupted);
                        } else if entry.state == QueueState::AwaitingConfirmation
                            && entry.attention == ModelAttention::RemoteRun
                        {
                            entry.state = QueueState::Interrupted;
                            entry.attention = ModelAttention::None;
                            entry.error_code = Some(crate::ErrorCode::Interrupted);
                        }
                    }
                }
            }
            assert_queue_matches_model(&queue, &model, &path, step)?;
        }
        Ok(())
    }

    #[test]
    fn historische_queue_regressionen_laufen_als_exakte_folgen() {
        let cases = [
            vec![
                QueueStep::Enqueue,
                QueueStep::SetPaused(true),
                QueueStep::Enqueue,
                QueueStep::Enqueue,
                QueueStep::Enqueue,
            ],
            vec![
                QueueStep::Enqueue,
                QueueStep::Enqueue,
                QueueStep::Enqueue,
                QueueStep::ClaimNext,
                QueueStep::RequireConfirmation {
                    index: 0,
                    kind: ModelAttention::Manual,
                },
                QueueStep::Retry(3),
            ],
            vec![
                QueueStep::EnqueueClaimed,
                QueueStep::EnqueueClaimed,
                QueueStep::EnqueueClaimed,
                QueueStep::MarkRunning(0),
                QueueStep::Reopen,
            ],
            vec![
                QueueStep::EnqueueClaimed,
                QueueStep::MarkRunning(0),
                QueueStep::Cancel(0),
                QueueStep::EnqueueClaimed,
                QueueStep::Retry(2),
            ],
        ];
        for steps in cases {
            run_queue_state_machine(&steps).unwrap();
        }
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config {
            cases: 48,
            .. proptest::test_runner::Config::default()
        })]

        /// Zufällige Bedienfolgen führen Queue und unabhängiges Modell nie
        /// auseinander — weder im Zustand noch in der Frage, welche Handlung
        /// überhaupt erlaubt war.
        #[test]
        fn queue_zustandsmaschine_folgt_dem_modell(
            steps in proptest::collection::vec(queue_step_strategy(), 1..40),
        ) {
            run_queue_state_machine(&steps)?;
        }
    }
    #[test]
    fn strict_queue_owner_crash_child() {
        let Some(root) = std::env::var_os("DOPPELDECKER_STRICT_OWNER_CRASH_ROOT") else {
            return;
        };
        let root = PathBuf::from(root);
        assert_eq!(
            std::fs::read(root.join("crash-marker")).unwrap(),
            b"strict-owner"
        );
        let queue = OperationQueue::open(root.join("state/queue.json")).unwrap();
        let entry = queue.claim_next().unwrap().unwrap();
        let mut crash = |progress: &Progress| {
            if progress.bytes_done > 0 {
                assert_eq!(progress.files_done, 0);
                assert!(!root.join("rechts/gross.bin").exists());
                // Ein echter SIGKILL im ersten Dateiinhalt führt keine Destruktoren aus.
                // SAFETY: raise sendet nur an das isolierte Testkind, das diese Funktion ausführt.
                unsafe {
                    libc::raise(libc::SIGKILL);
                }
                unreachable!("SIGKILL muss den Prozess beenden");
            }
        };
        if std::env::var_os("DOPPELDECKER_STRICT_OWNER_DIRECT").is_some() {
            let QueueOperation::Bidirectional {
                pair_id,
                pair_name,
                left,
                right,
                baseline_path,
                resolutions,
                ..
            } = &entry.operation
            else {
                panic!("Strictentry fehlt");
            };
            let preview = crate::prepare_local_bidirectional_with_decisions_bound_for_queue(
                &queue,
                *pair_id,
                pair_name,
                Path::new(left.root()),
                Path::new(right.root()),
                Path::new(baseline_path),
                resolutions,
                None,
            )
            .unwrap();
            let prepared = reprepare_direct_bidirectional_queue_run(
                &queue,
                &entry.operation_id,
                no_secrets(),
                preview,
            )
            .unwrap();
            queue.mark_running(&entry.operation_id).unwrap();
            prepared
                .confirm_effects(true)
                .unwrap()
                .execute(&Cancel::new(), &mut crash)
                .unwrap();
        } else {
            let BidirectionalQueuePreparation::Ready(prepared) =
                prepare_bidirectional_queue_entry(&queue, entry, no_secrets()).unwrap()
            else {
                panic!("Frischer Strictplan darf nicht driften");
            };
            execute_prepared_bidirectional_queue_entry_effects(
                &queue,
                *prepared,
                true,
                &Cancel::new(),
                &mut crash,
            )
            .unwrap();
        }
        panic!("Der echte Transfer erreichte den Crashpunkt nicht");
    }
