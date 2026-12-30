//! Drei exklusive Renames je Typwechsel. Der Rückweg benutzt genau dieselben
//! Belegungen rückwärts, auch wenn er selbst wieder unterbrochen wird.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Object {
    device: u64,
    inode: u64,
    high: Option<u64>,
    directory: bool,
}

fn drift() -> io::Error {
    invalid_data(tr(
        "Namen oder Dateiidentitäten des Typwechsels stimmen nicht mehr",
        "Type change names or file identities no longer match",
    ))
}

fn object(vfs: &dyn Vfs, path: &Path) -> io::Result<Option<Object>> {
    let Some(entry) = crate::fileops::optional_stat(vfs, path)? else {
        return Ok(None);
    };
    if entry.is_symlink || entry.is_file == entry.is_dir {
        return Err(drift());
    }
    Ok(Some(Object {
        device: entry.device.ok_or_else(drift)?,
        inode: entry.inode.ok_or_else(drift)?,
        high: entry.inode_high,
        directory: entry.is_dir,
    }))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Exchange {
    nonce: [u8; 12],
    original: Object,
    staged: Object,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent: Option<Object>,
}

impl Exchange {
    pub(super) fn prepare(vfs: &dyn Vfs, a: &Path, b: &Path) -> io::Result<Self> {
        let mut nonce = [0; 12];
        getrandom::fill(&mut nonce).map_err(|e| io::Error::other(e.to_string()))?;
        let parent = common_parent(a, b)?;
        #[cfg(windows)]
        let held = vfs.bind_type_exchange_parent(parent)?;
        #[cfg(windows)]
        let vfs = held.as_ref();
        let exchange = Self {
            nonce,
            original: object(vfs, a)?.ok_or_else(drift)?,
            staged: object(vfs, b)?.ok_or_else(drift)?,
            parent: Some(
                object(vfs, parent)?
                    .filter(|entry| entry.directory)
                    .ok_or_else(drift)?,
            ),
        };
        if exchange.position_at(vfs, a, b, parent)? != 0 {
            return Err(drift());
        }
        Ok(exchange)
    }

    fn temp(&self, a: &Path) -> PathBuf {
        let hex: String = self.nonce.iter().map(|n| format!("{n:02x}")).collect();
        a.with_file_name(format!(".doppeldecker-swap-{hex}.tmp"))
    }

    fn position(&self, vfs: &dyn Vfs, a: &Path, b: &Path) -> io::Result<usize> {
        let parent = common_parent(a, b)?;
        #[cfg(windows)]
        let held = vfs.bind_type_exchange_parent(parent)?;
        #[cfg(windows)]
        let vfs = held.as_ref();
        self.position_at(vfs, a, b, parent)
    }

    fn position_at(&self, vfs: &dyn Vfs, a: &Path, b: &Path, parent: &Path) -> io::Result<usize> {
        #[cfg(windows)]
        vfs.check_type_exchange_parent()?;
        if self.original.directory == self.staged.directory
            || self.original.device != self.staged.device
            || (self.original.inode, self.original.high) == (self.staged.inode, self.staged.high)
        {
            return Err(drift());
        }
        if let Some(expected) = self.parent {
            if object(vfs, parent)? != Some(expected) {
                return Err(drift());
            }
        }
        let observed = [
            object(vfs, a)?,
            object(vfs, b)?,
            object(vfs, &self.temp(a))?,
        ];
        let x = Some(self.original);
        let y = Some(self.staged);
        [[x, y, None], [None, y, x], [y, None, x], [y, x, None]]
            .iter()
            .position(|state| state == &observed)
            .ok_or_else(drift)
    }

    pub(super) fn run(
        &self,
        vfs: &dyn Vfs,
        a: &Path,
        b: &Path,
        start: usize,
        end: usize,
        check: impl Fn() -> io::Result<()>,
    ) -> io::Result<()> {
        let temp = self.temp(a);
        let moves = [(a, temp.as_path()), (b, a), (temp.as_path(), b)];
        let mut possible_effect = start != 0;
        #[cfg(windows)]
        let mut bound = None;
        (|| {
            let parent = common_parent(a, b)?;
            #[cfg(windows)]
            let vfs = {
                bound = Some(vfs.bind_type_exchange_parent(parent)?);
                bound.as_deref().expect("gebundener Elternordner")
            };

            let mut current = start;
            loop {
                check()?;
                if self.position_at(vfs, a, b, parent)? != current {
                    return Err(drift());
                }
                if current == end {
                    return Ok(());
                }
                let (from, to) = if current < end {
                    current += 1;
                    moves[current - 1]
                } else {
                    current -= 1;
                    let (to, from) = moves[current];
                    (from, to)
                };
                #[cfg(windows)]
                {
                    let expected = if from == b && to == a || from == a && to == b {
                        self.staged
                    } else {
                        self.original
                    };
                    let entry = vfs.stat(from)?;
                    if entry.device != Some(expected.device)
                        || entry.inode != Some(expected.inode)
                        || entry.inode_high != expected.high
                        || entry.is_dir != expected.directory
                        || entry.is_symlink
                        || entry.is_file == entry.is_dir
                    {
                        return Err(drift());
                    }
                    possible_effect = true;
                    vfs.rename_type_entry(from, to, &entry)?;
                }
                #[cfg(not(windows))]
                {
                    possible_effect = true;
                    vfs.rename_noreplace(from, to)?;
                }
                sync_rollback_parents(vfs, from, to)?;
            }
        })()
        .map_err(|error| {
            if possible_effect {
                #[cfg(windows)]
                if let Some(parent) = bound
                    .as_ref()
                    .and_then(|vfs| vfs.type_exchange_parent_path())
                {
                    let current =
                        [a, b, &temp].map(|path| parent.join(path.file_name().unwrap_or_default()));
                    return bidirectional_effect_error(
                        error,
                        &[a, b, &temp, &current[0], &current[1], &current[2]],
                    );
                }
                bidirectional_effect_error(error, &[a, b, &temp])
            } else {
                error
            }
        })
    }
}

fn common_parent<'a>(a: &'a Path, b: &Path) -> io::Result<&'a Path> {
    a.parent()
        .filter(|parent| Some(*parent) == b.parent())
        .ok_or_else(drift)
}

/// Erst nach Prüfung von Baseline und Root-Bindungen. Der vollständige
/// Inhaltsvergleich erfolgt auch bei Umbenennungen im Inneren eines Ordners.
pub(super) fn rewind(
    journal: &BidirectionalRunJournal,
    endpoints: LocalEndpointPair<'_>,
    left: &TreeSnapshot,
    right: &TreeSnapshot,
) -> io::Result<bool> {
    let (ordinal, side, original, exchange, rollback) = if let Some(step) = &journal.type_swap_step
    {
        let Some(exchange) = &step.exchange else {
            return Ok(false);
        };
        if step.phase != BidirectionalTypeSwapPhase::Exchange {
            return Err(drift());
        }
        (step.ordinal, step.side, &step.path, exchange, false)
    } else if let Some(step) = &journal.rollback_step {
        let Some(exchange) = &step.exchange else {
            return Ok(false);
        };
        if step.phase != BidirectionalRollbackPhase::ExchangeTypeNames || step.unit_index != 0 {
            return Err(drift());
        }
        (step.ordinal, step.side, &step.path, exchange, true)
    } else {
        return Ok(false);
    };
    let index = usize::try_from(ordinal).map_err(|_| drift())?;
    let projection = journal.projections.get(index).ok_or_else(drift)?;
    let BidirectionalProjectionKind::TypeSwap {
        path,
        staging_path,
        direction,
    } = &projection.projection
    else {
        return Err(drift());
    };
    if direction_sides(*direction).1 != side || path != original {
        return Err(drift());
    }
    let (vfs, root) = match side {
        EndpointSide::Left => (endpoints.left_vfs, endpoints.left_root),
        EndpointSide::Right => (endpoints.right_vfs, endpoints.right_root),
    };
    let a = root.join(path.to_path_buf()?);
    let b = root.join(staging_path.to_path_buf()?);
    let temp_path = exchange.temp(&a);
    let uncertain = |error| bidirectional_effect_error(error, &[&a, &b, &temp_path]);
    let pos = exchange.position(vfs, &a, &b).map_err(uncertain)?;
    if pos == 0 || pos == 3 {
        return Ok(false);
    }
    (|| {
        // Die virtuelle Rückbenennung dient nur der Prüfung. Bei fremden Inhalten
        // wird weder das Original noch der temporäre Name angefasst.
        let mut temp = path.clone();
        *temp.0.last_mut().ok_or_else(drift)? = temp_path
            .file_name()
            .ok_or_else(drift)?
            .as_encoded_bytes()
            .to_vec();
        let (mut l, mut r) = (left.clone(), right.clone());
        let target = match side {
            EndpointSide::Left => &mut l,
            EndpointSide::Right => &mut r,
        };
        for record in &mut target.entries {
            for (old, new) in [(&temp, path), (path, staging_path)].into_iter().take(pos) {
                if &record.path == old {
                    record.path = new.clone();
                    break;
                }
                if binary_path_contains(old, &record.path) {
                    record.path = rebase_binary_path(&record.path, old, new)?;
                    break;
                }
            }
        }
        let valid = if rollback {
            snapshots_match_type_rollback_intermediate(journal, &l, &r, index, false)?
        } else {
            snapshots_match_projection_prefix(journal, &l, &r, index)?
        };
        if !valid {
            return Err(drift());
        }
        Ok(())
    })()
    .map_err(uncertain)?;
    exchange.run(vfs, &a, &b, pos, 0, || {
        endpoints.staging_guard.check(false, false)
    })?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn abbruch_bei_jeder_belegung_bleibt_umkehrbar_und_fremde_namen_bleiben_erhalten() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let vfs = crate::LocalVfs::rooted(&root).unwrap();
        let a = root.join("original");
        let b = root.join("staging");
        std::fs::write(&a, b"alt").unwrap();
        std::fs::create_dir(&b).unwrap();
        std::fs::write(b.join("neu"), b"neu").unwrap();
        let intent = Exchange::prepare(&vfs, &a, &b).unwrap();
        let saved = serde_json::to_vec(&intent).unwrap();
        for pos in 1..=3 {
            intent.run(&vfs, &a, &b, 0, pos, || Ok(())).unwrap();
            let recovered: Exchange = serde_json::from_slice(&saved).unwrap();
            if pos == 2 {
                std::fs::write(&b, b"fremd").unwrap();
                assert!(recovered.run(&vfs, &a, &b, pos, 0, || Ok(())).is_err());
                assert_eq!(std::fs::read(&b).unwrap(), b"fremd");
                std::fs::remove_file(&b).unwrap();
            }
            recovered.run(&vfs, &a, &b, pos, 0, || Ok(())).unwrap();
            assert_eq!(std::fs::read(&a).unwrap(), b"alt");
            assert_eq!(std::fs::read(b.join("neu")).unwrap(), b"neu");
        }
    }

    #[test]
    fn abbruch_nach_rename_meldet_ungeklaerte_wirkung_und_alle_namen() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let vfs = crate::LocalVfs::rooted(&root).unwrap();
        let a = root.join("original");
        let b = root.join("staging");
        std::fs::write(&a, b"alt").unwrap();
        std::fs::create_dir(&b).unwrap();
        let exchange = Exchange::prepare(&vfs, &a, &b).unwrap();
        let temp = exchange.temp(&a);
        for pos in 1..=2 {
            let step = std::cell::Cell::new(0);
            let failure = || Err(io::Error::other("unterbrochen"));
            let assert_outcome = |error: io::Error| {
                assert!(error.to_string().contains("unterbrochen"), "{error:?}");
                assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
                let paths = crate::error::recovery_paths(&error);
                assert_eq!(paths.len(), 3);
                for path in [&a, &b, &temp] {
                    assert!(paths.iter().any(|entry| entry == &path.to_string_lossy()));
                }
            };
            assert_outcome(
                exchange
                    .run(&vfs, &a, &b, 0, 3, || {
                        let current = step.get();
                        step.set(current + 1);
                        if current == pos {
                            failure()
                        } else {
                            Ok(())
                        }
                    })
                    .unwrap_err(),
            );
            assert_outcome(exchange.run(&vfs, &a, &b, pos, 0, failure).unwrap_err());
            assert_eq!(std::fs::read(&temp).unwrap(), b"alt");
            exchange.run(&vfs, &a, &b, pos, 0, || Ok(())).unwrap();
        }
    }

    #[cfg(windows)]
    #[test]
    fn parent_exchange_does_not_move_entries_into_replacement_directory() {
        let work = tempfile::tempdir().unwrap();
        let root = work.path().canonicalize().unwrap();
        let vfs = crate::LocalVfs::rooted(&root).unwrap();
        let parent = root.join("nested");
        let displaced = root.join("displaced");
        std::fs::create_dir(&parent).unwrap();
        let a = parent.join("original");
        let b = parent.join("staging");
        std::fs::write(&a, b"alt").unwrap();
        std::fs::create_dir(&b).unwrap();
        let exchange = Exchange::prepare(&vfs, &a, &b).unwrap();
        let calls = std::cell::Cell::new(0);
        let error = exchange
            .run(&vfs, &a, &b, 0, 3, || {
                let n = calls.get();
                calls.set(n + 1);
                if n == 1 {
                    std::fs::rename(&parent, &displaced)?;
                    std::fs::create_dir(&parent)?;
                }
                Ok(())
            })
            .unwrap_err();
        assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
        assert!(std::fs::read_dir(parent).unwrap().next().is_none());
        assert_eq!(
            std::fs::read(displaced.join(exchange.temp(&a).file_name().unwrap())).unwrap(),
            b"alt"
        );
        assert!(displaced.join("staging").is_dir());
        let paths = crate::error::recovery_paths(&error);
        for path in [
            displaced.join("staging"),
            displaced.join(exchange.temp(&a).file_name().unwrap()),
        ] {
            assert!(
                paths.iter().any(|entry| Path::new(entry) == path),
                "{paths:?}"
            );
        }
    }
}
