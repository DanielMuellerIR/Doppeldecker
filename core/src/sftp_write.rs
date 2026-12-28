//! Private, wirkungsbezogene SFTP-Dateiaktionen. Kein Planner-/Sync-VFS.
//!
//! Sämtliche Namespacezugriffe bleiben SFTP-v3-Pfadbefehle. Vor und nach jedem
//! Befehl werden Root, Eltern und Sitzung geprüft. Diese Beobachtungen schließen
//! einen zwischenzeitlichen Pfadtausch ausdrücklich nicht atomar aus.

use super::interactive_read::Attributes;
use super::*;
use crate::error::{coded_error, with_recovery_context, ErrorCode};
use crate::i18n::{is_en, tr};
use crate::local_staging::RemoteTempIntent;
use crate::path::join_remote_path;
use crate::remote_real_mode::InteractiveFileOwner;
use crate::vfs::{FileCommitClass, FileReplaceClass, ProofListEntry};
use crate::Cancel;
use russh_sftp::protocol::{FileType, OpenFlags, Packet};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::PathBuf;

pub const SFTP_WRITE_LIMITATION: &str = "SFTP · Best Effort: Gleichzeitige serverseitige Pfadänderungen können die Aktion auf ein anderes Ziel im selben Konto umlenken, auch außerhalb dieses Ordners.";

pub fn sftp_write_limitation() -> &'static str {
    tr(SFTP_WRITE_LIMITATION, "SFTP · Best effort: concurrent server-side path changes can redirect the operation to another target in the same account, including outside this directory.")
}

pub const SFTP_DELETE_LIMITATION: &str =
    "Die bestätigte Auswahl wird dauerhaft ohne Papierkorb oder Wiederherstellungsweg entfernt.";

pub fn sftp_delete_limitation() -> &'static str {
    tr(SFTP_DELETE_LIMITATION, "The confirmed selection will be permanently removed without Trash or any way to recover it.")
}

const CHUNK: usize = 32 * 1024;

#[derive(Clone)]
pub(super) struct InteractiveMutations {
    provider: Arc<SftpVfs>,
    root: PathBuf,
    move_target: Option<PathBuf>,
    sync_metadata: bool,
    verify_content: bool,
    identity: SftpServerIdentity,
    generation: u64,
    session: Arc<SftpSession>,
    raw: Arc<RawSftpSession>,
    fsync: bool,
    posix_rename: bool,
    cancel: Cancel,
    owner: Option<Arc<InteractiveFileOwner>>,
    profile_ids: Vec<String>,
    state: Arc<Mutex<WriteState>>,
}

#[derive(Default)]
struct WriteState {
    observed_types: BTreeMap<OsString, FileType>,
    completed: BTreeMap<OsString, (u64, blake3::Hash)>,
    intents: BTreeMap<OsString, Arc<RemoteTempIntent>>,
}

impl SftpVfs {
    pub(crate) fn batch_rename_source(
        self: &Arc<Self>,
        root: &Path,
        path: &Path,
        cancel: &Cancel,
    ) -> io::Result<(Entry, [u8; 32])> {
        // Keine Inhaltsöffnung: nur die vorhandene Pfad-/Attributprüfung nutzen.
        let context = self.mutation_context(root, cancel, None)?;
        let attrs = context.attributes(path)?;
        let entry = entry_from_attributes(
            virtual_parent_name(path)
                .map_or("", |(_, name)| name)
                .to_owned(),
            &attrs,
        )?;
        let digest =
            blake3::hash(&serde_json::to_vec(&Attributes::from(&attrs)).map_err(io::Error::other)?);
        Ok((entry, *digest.as_bytes()))
    }
    pub(crate) fn batch_rename_parents(
        self: &Arc<Self>,
        root: &Path,
        cancel: &Cancel,
    ) -> io::Result<crate::sftp_batch_rename::ParentProof> {
        let context = self.mutation_context(root, cancel, None)?;
        let remote_root = context.directory(root)?;
        let mut current = context.identity.canonical_root.clone();
        let mut paths = vec![current.clone()];
        for part in virtual_components(root)? {
            current = append_sftp_component(&current, part);
            paths.push(current.clone());
        }
        let observed = context.provider.runtime.block_on(async {
            let mut result = Vec::new();
            for path in paths {
                context.check()?;
                let attrs = context.record(
                    context
                        .session
                        .symlink_metadata(path.clone())
                        .await
                        .map_err(sftp_error),
                )?;
                let full = *blake3::hash(
                    &serde_json::to_vec(&Attributes::from(&attrs)).map_err(io::Error::other)?,
                )
                .as_bytes();
                let stable = *blake3::hash(
                    &serde_json::to_vec(&(attrs.permissions, attrs.uid, attrs.gid))
                        .map_err(io::Error::other)?,
                )
                .as_bytes();
                result.push((path, full, stable));
            }
            Ok::<_, io::Error>(result)
        })?;
        context.directory(root)?;
        Ok(crate::sftp_batch_rename::ParentProof {
            entries: observed,
            root: remote_root,
        })
    }
    pub(crate) fn interactive_replace_limitations(&self) -> Vec<String> {
        let mut limitations = vec![tr("Die bestätigten regulären Altdateien werden dauerhaft ohne Wiederherstellungsweg ersetzt.", "The confirmed existing regular files will be permanently replaced without a way to recover them.").into()];
        if !lock(&self.state).connection.posix_rename {
            limitations.push(tr("Dieser Server bietet kein POSIX-Rename: Das Altziel wird vor dem Commit entfernt; scheitert der anschließende Rename, kann das Altziel bereits fehlen.", "This server lacks POSIX rename. The old destination is removed before commit. If the subsequent rename fails, the old destination may already be gone.").into());
        }
        limitations
    }

    pub(crate) fn content_sync_context(
        self: &Arc<Self>,
        root: &Path,
        cancel: &Cancel,
        owner: Option<InteractiveFileOwner>,
        compare: crate::Compare,
    ) -> io::Result<Arc<dyn Vfs>> {
        let mut context = self.mutation_context(root, cancel, owner)?;
        context.sync_metadata = true;
        context.verify_content = compare == crate::Compare::ContentHash;
        Ok(Arc::new(context))
    }

    pub(crate) fn interactive_mutations(
        self: &Arc<Self>,
        root: &Path,
        cancel: &Cancel,
        owner: Option<InteractiveFileOwner>,
    ) -> io::Result<Arc<dyn Vfs>> {
        Ok(Arc::new(self.mutation_context(root, cancel, owner)?))
    }

    pub(crate) fn interactive_mutation_source(
        self: &Arc<Self>,
        root: &Path,
        items: &[PathBuf],
        cancel: &Cancel,
        owner: Option<InteractiveFileOwner>,
    ) -> io::Result<Arc<dyn Vfs>> {
        validate_interactive_write_selection(root, items)?;
        Ok(Arc::new(self.mutation_context(root, cancel, owner)?))
    }

    pub(crate) fn interactive_shared_move(
        self: &Arc<Self>,
        root: &Path,
        target: &Path,
        items: &[PathBuf],
        cancel: &Cancel,
        owner: Option<InteractiveFileOwner>,
    ) -> io::Result<Option<Arc<dyn Vfs>>> {
        validate_interactive_write_selection(root, items)?;
        let mut context = self.mutation_context(root, cancel, owner)?;
        context.move_target = Some(validate_write_root(target)?);
        context.directory(target)?;
        if selection_has_omissions(&context, items, cancel)? {
            return Ok(None);
        }
        for item in items {
            let (_, name) = virtual_parent_name(item).ok_or_else(|| {
                invalid(tr(
                    "SFTP-Movequelle ohne Namen",
                    "The SFTP move source has no name",
                ))
            })?;
            if context.optional(&join_remote_path(target, name))?.is_some() {
                return Ok(None);
            }
        }
        Ok(Some(Arc::new(context)))
    }

    fn mutation_context(
        self: &Arc<Self>,
        root: &Path,
        cancel: &Cancel,
        owner: Option<InteractiveFileOwner>,
    ) -> io::Result<InteractiveMutations> {
        let root = validate_write_root(root)?;
        check_sftp_cancel(Some(cancel))?;
        self.reconnect_lost_interactive_read()?;
        let profile_ids = if let Some(owner) = &owner {
            let profiles = owner_profiles(owner)?;
            let ids = profiles
                .iter()
                .filter(|profile| profile.profile.connection == self.config)
                .map(|profile| profile.profile.id.clone())
                .collect::<Vec<_>>();
            if !profiles.is_empty() && ids.is_empty() {
                return Err(drift(tr(
                    "SFTP-Profilbindung gehört zu keiner verbundenen Konfiguration",
                    "The bound SFTP profile does not match any connected configuration",
                )));
            }
            ids
        } else {
            Vec::new()
        };
        let state = lock(&self.state);
        let context = InteractiveMutations {
            provider: self.clone(),
            root,
            move_target: None,
            sync_metadata: false,
            verify_content: true,
            identity: state.connection.identity.clone(),
            generation: state.generation,
            session: state.connection.sftp.clone(),
            raw: state.connection.read_session.clone(),
            fsync: state.connection.fsync,
            posix_rename: state.connection.posix_rename,
            cancel: cancel.clone(),
            owner: owner.map(Arc::new),
            profile_ids,
            state: Default::default(),
        };
        drop(state);
        context.directory(&context.root)?;
        Ok(context)
    }
}

fn selection_has_omissions(
    vfs: &InteractiveMutations,
    items: &[PathBuf],
    cancel: &Cancel,
) -> io::Result<bool> {
    let mut pending = items.to_vec();
    while let Some(path) = pending.pop() {
        check_sftp_cancel(Some(cancel))?;
        let entry = vfs.stat(&path)?;
        if entry.is_symlink || (!entry.is_file && !entry.is_dir) {
            return Ok(true);
        }
        if entry.is_dir {
            let listing = vfs.list_complete(&path)?;
            // Dieser Kontext belegt vollständige, eindeutige SFTP-Namen.
            // Ein gemeinsamer Server-Rename übernimmt keine lokalen Namensregeln.
            if !listing.complete {
                return Err(drift(tr(
                    "SFTP-Movebestand ist unvollständig",
                    "The SFTP move listing is incomplete",
                )));
            }
            pending.extend(
                listing
                    .entries
                    .into_iter()
                    .map(|child| join_remote_path(&path, &child.entry.name)),
            );
        }
    }
    Ok(false)
}

fn next_offset(offset: u64, bytes: usize) -> io::Result<u64> {
    offset.checked_add(bytes as u64).ok_or_else(|| {
        invalid(tr(
            "SFTP-Dateioffset überschreitet den Protokollbereich",
            "The SFTP file offset exceeds the protocol range",
        ))
    })
}

pub fn validate_interactive_write_selection(root: &Path, items: &[PathBuf]) -> io::Result<()> {
    validate_write_root(root)?;
    if items.is_empty() {
        return Err(invalid(tr(
            "SFTP-Dateiauswahl ist leer",
            "The SFTP file selection is empty",
        )));
    }
    let mut seen = std::collections::BTreeSet::new();
    for path in items {
        validate_write_root(path)?;
        if virtual_parent_name(path)
            .is_none_or(|(parent, _)| parent.as_os_str() != root.as_os_str())
            || !seen.insert(path.as_os_str())
        {
            return Err(invalid(tr(
                "SFTP-Dateiaktionen benötigen eindeutige direkte Einträge des Pane-Roots",
                "SFTP file operations require unique direct entries of the pane root",
            )));
        }
    }
    Ok(())
}

fn validate_write_root(root: &Path) -> io::Result<PathBuf> {
    let normalized = normalize_virtual_path(root)?;
    if !crate::path::is_remote_absolute(root) || root.to_str() != Some(normalized.as_str()) {
        return Err(invalid(tr(
            "SFTP-Dateiaktion benötigt einen normalisierten absoluten Pane-Root",
            "The SFTP file operation requires a normalized absolute pane root",
        )));
    }
    Ok(PathBuf::from(normalized))
}

fn drift(message: &str) -> io::Error {
    coded_error(io::ErrorKind::Interrupted, ErrorCode::PlanDrift, message)
}

fn owner_profiles(
    owner: &InteractiveFileOwner,
) -> io::Result<Vec<crate::VersionedProfile<crate::SftpProfile>>> {
    let bindings = owner
        .profiles
        .iter()
        .filter(|binding| binding.protocol == crate::RemoteProfileProtocol::Sftp)
        .collect::<Vec<_>>();
    if bindings.is_empty() {
        return Ok(Vec::new());
    }
    let config = owner.staging.queue.parent().ok_or_else(|| {
        drift(tr(
            "SFTP-Queueordner fehlt",
            "The SFTP queue directory is missing",
        ))
    })?;
    let profiles = crate::load_sftp_profiles_versioned(&config.join("sftp-profiles.json"))?;
    bindings
        .into_iter()
        .map(|binding| {
            profiles
                .iter()
                .find(|profile| {
                    profile.profile.id == binding.profile_id && profile.revision == binding.revision
                })
                .cloned()
                .ok_or_else(|| {
                    drift(tr(
                        "SFTP-Profilrevision änderte sich während der Dateiaktion",
                        "The SFTP profile revision changed during the file operation",
                    ))
                })
        })
        .collect()
}

impl InteractiveMutations {
    // Gehaltene READ-/WRITE-Handles benötigen pro Paket nur die RAM-Bindung.
    // Profildatei und Elternpfade werden an OPEN, Abschluss und Namespacewirkung
    // frisch geprüft; eine erneute Pfadauflösung würde Handles nicht stärker binden.
    fn check_session(&self) -> io::Result<()> {
        check_sftp_cancel(Some(&self.cancel))?;
        let state = lock(&self.provider.state);
        if state.generation != self.generation || state.connection.identity != self.identity {
            return Err(drift(tr(
                "SFTP-Sitzung änderte sich während der Dateiaktion",
                "The SFTP session changed during the file operation",
            )));
        }
        Ok(())
    }

    fn check(&self) -> io::Result<()> {
        self.check_session()?;
        if let Some(owner) = &self.owner {
            let profiles = owner_profiles(owner)?;
            for id in &self.profile_ids {
                if !profiles.iter().any(|profile| {
                    profile.profile.id == *id && profile.profile.connection == self.provider.config
                }) {
                    return Err(drift(tr(
                        "SFTP-Konfiguration des gebundenen Profils änderte sich",
                        "The configuration of the bound SFTP profile changed",
                    )));
                }
            }
        }
        Ok(())
    }

    fn path(&self, path: &Path, mutate: bool) -> io::Result<String> {
        validate_write_root(path)?;
        let components = virtual_components(path)?;
        let root = virtual_components(&self.root)?;
        let target = self
            .move_target
            .as_deref()
            .map(virtual_components)
            .transpose()?;
        let within_target = target
            .as_ref()
            .is_some_and(|root| components.starts_with(root));
        if (!components.starts_with(&root) && !within_target)
            || (mutate && (components == root || target.as_ref() == Some(&components)))
        {
            return Err(invalid(tr(
                "SFTP-Dateiaktion verlässt den gewählten Pane-Root",
                "The SFTP file operation goes outside the selected pane root",
            )));
        }
        let mut remote = self.identity.canonical_root.clone();
        for component in components {
            remote = append_sftp_component(&remote, component);
        }
        Ok(remote)
    }

    fn record<T>(&self, result: io::Result<T>) -> io::Result<T> {
        self.provider
            .record_interactive_read_failure(self.generation, result)
    }

    fn directory(&self, path: &Path) -> io::Result<String> {
        self.check()?;
        self.path(path, false)?;
        let components = virtual_components(path)?;
        let remote = self.record(self.provider.runtime.block_on(verify_sftp_directory_chain(
            &self.session,
            &self.identity.canonical_root,
            &components,
            Some(&self.cancel),
        )))?;
        self.check()?;
        Ok(remote)
    }

    fn parent(&self, path: &Path) -> io::Result<String> {
        let remote = self.path(path, true)?;
        let (parent, _) = virtual_parent_name(path).ok_or_else(|| {
            invalid(tr(
                "SFTP-Pfad ohne Elternordner",
                "The SFTP path has no parent directory",
            ))
        })?;
        self.directory(parent)?;
        Ok(remote)
    }

    fn attributes(&self, path: &Path) -> io::Result<FileAttributes> {
        let remote = if path.as_os_str() == self.root.as_os_str() {
            self.directory(path)?
        } else {
            self.parent(path)?
        };
        let attrs = self.record(
            self.provider
                .runtime
                .block_on(self.session.symlink_metadata(remote))
                .map_err(sftp_error),
        )?;
        self.check()?;
        Ok(attrs)
    }

    fn metadata_attributes(&self, path: &Path) -> io::Result<FileAttributes> {
        let expected = {
            let state = lock(&self.state);
            // Ein abgeschlossener eigener Tempstrom ist unabhängig von späteren
            // Pfadbeobachtungen eine Datei. Andere Metadatenziele benötigen den
            // zuvor durch stat/proof gebundenen Typ des Aufrufpfads.
            if state.completed.contains_key(path.as_os_str()) {
                FileType::File
            } else {
                state
                    .observed_types
                    .get(path.as_os_str())
                    .copied()
                    .ok_or_else(|| {
                        drift(tr(
                            "SFTP-Metadatenziel besitzt keinen gebundenen erwarteten Typ",
                            "The SFTP metadata target has no bound expected type",
                        ))
                    })?
            }
        };
        let attrs = self.attributes(path)?;
        // SETSTAT folgt Symlinks. Der frische LSTAT muss deshalb vor der
        // Mutation einen echten Datei-/Ordnertyp belegen; der verbleibende
        // serverseitige Pfadwettlauf bleibt der SFTP-Best-Effort-Vertrag.
        // Die is_regular()-Bitprüfung der Bibliothek trifft auch auf Symlinks
        // zu; file_type() wertet dagegen die vollständige Typmaske aus.
        let kind = attrs.file_type();
        if kind != expected || (!kind.is_file() && !kind.is_dir()) {
            return Err(drift(tr(
                "SFTP-Metadatenziel besitzt nicht den gebundenen Datei-/Ordnertyp",
                "The SFTP metadata target does not have the bound file or directory type",
            )));
        }
        Ok(attrs)
    }

    fn proof(&self, path: &Path) -> io::Result<ProofListEntry> {
        let attrs = self.attributes(path)?;
        let name = virtual_parent_name(path)
            .map_or("", |(_, name)| name)
            .to_owned();
        let entry = entry_from_attributes(name.clone(), &attrs)?;
        if entry.is_file && attrs.size.is_none() {
            return Err(drift(tr(
                "SFTP-Dateigröße fehlt",
                "The SFTP file size is missing",
            )));
        }
        if self.sync_metadata {
            // Spätere Stat-Aufrufe dürfen den erwarteten Typ bei einem
            // beobachteten Austausch nicht still neu binden.
            lock(&self.state)
                .observed_types
                .entry(path.as_os_str().to_os_string())
                .or_insert(attrs.file_type());
        }
        Ok(ProofListEntry {
            entry,
            raw_name: name.into_bytes(),
            safely_decoded: true,
            provider_token: None,
        })
    }

    fn unclear(&self, action: &str, error: io::Error, paths: &[&Path]) -> io::Error {
        with_recovery_context(
            coded_error(
                io::ErrorKind::Other,
                ErrorCode::OutcomeUnclear,
                if is_en() {
                    format!("The outcome of SFTP {action} is unclear ({error}). Check the current entries and do not retry automatically")
                } else {
                    format!("SFTP-{action} hat einen unklaren Ausgang ({error}); Bestand prüfen, nicht automatisch wiederholen")
                },
            ),
            &[&error],
            paths,
        )
    }

    fn settle(&self, action: &str, result: io::Result<()>, paths: &[&Path]) -> io::Result<()> {
        self.record(result)
            .map_err(|error| self.unclear(action, error, paths))?;
        for path in paths {
            self.parent(path)
                .map_err(|error| self.unclear(action, error, paths))?;
        }
        Ok(())
    }

    fn optional(&self, path: &Path) -> io::Result<Option<Entry>> {
        match self.stat(path) {
            Ok(entry) => Ok(Some(entry)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn hash(&self, path: &Path) -> io::Result<(u64, blake3::Hash)> {
        let mut reader = self.open_read(path)?;
        let mut hash = blake3::Hasher::new();
        let mut buffer = [0_u8; CHUNK];
        let mut bytes = 0u64;
        loop {
            let count = reader.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            bytes += count as u64;
            hash.update(&buffer[..count]);
        }
        Ok((bytes, hash.finalize()))
    }

    fn rename_once(&self, from: &Path, to: &Path, replace: bool) -> io::Result<()> {
        let from_remote = self.parent(from)?;
        let to_remote = self.parent(to)?;
        let source = self.proof(from)?;
        if source.entry.is_symlink || (!source.entry.is_dir && !source.entry.is_file) {
            return Err(invalid(tr(
                "SFTP-Rename folgt keinen Symlinks oder Spezialdateien",
                "SFTP rename does not follow symbolic links or special files",
            )));
        }
        let target = self.optional(to)?;
        if target.is_some() && !replace {
            return Err(coded_error(
                io::ErrorKind::AlreadyExists,
                ErrorCode::AlreadyExists,
                tr(
                    "SFTP-Zielname ist belegt",
                    "The SFTP destination name is already in use",
                ),
            ));
        }
        if replace
            && (!source.entry.is_file
                || target
                    .as_ref()
                    .is_none_or(|entry| !entry.is_file || entry.is_symlink))
        {
            return Err(invalid(tr(
                "SFTP-Ersetzen benötigt zwei reguläre Dateien",
                "SFTP replacement requires two regular files",
            )));
        }
        // Erst unmittelbar nach allen Inhalts-/Bestandschecks die Eltern erneut prüfen.
        self.parent(from)?;
        self.parent(to)?;
        let result = if replace && self.posix_rename {
            let mut data = Vec::new();
            for path in [&from_remote, &to_remote] {
                data.extend_from_slice(&(path.len() as u32).to_be_bytes());
                data.extend_from_slice(path.as_bytes());
            }
            self.provider.runtime.block_on(async {
                match self
                    .raw
                    .extended("posix-rename@openssh.com", data)
                    .await
                    .map_err(sftp_error)?
                {
                    Packet::Status(status) if status.status_code == StatusCode::Ok => Ok(()),
                    Packet::Status(status) => {
                        Err(sftp_error(russh_sftp::client::error::Error::Status(status)))
                    }
                    _ => Err(io::Error::other(tr(
                        "SFTP-POSIX-Rename lieferte unerwartete Antwort",
                        "SFTP POSIX rename returned an unexpected response",
                    ))),
                }
            })
        } else {
            if replace {
                // V3-Rename ersetzt nicht. Der bestätigte irreversible Weg entfernt
                // deshalb zunächst das Altziel; Fehler danach erhalten den Tempbestand.
                self.remove_move_leaf_best_effort(to)?;
                self.parent(from).map_err(|error| {
                    self.unclear(
                        tr(
                            "Ersetzen nach Altzielentfernung",
                            "replacement after removing the old destination",
                        ),
                        error,
                        &[from, to],
                    )
                })?;
                self.parent(to).map_err(|error| {
                    self.unclear(
                        tr(
                            "Ersetzen nach Altzielentfernung",
                            "replacement after removing the old destination",
                        ),
                        error,
                        &[from, to],
                    )
                })?;
            }
            self.provider
                .runtime
                .block_on(self.session.rename(from_remote, to_remote))
                .map_err(sftp_error)
        };
        self.settle("Rename", result, &[from, to])?;
        let readback = (|| {
            if self.optional(from)?.is_some() {
                return Err(drift(tr(
                    "SFTP-Renamequelle besteht noch",
                    "The SFTP rename source still exists",
                )));
            }
            let current = self.stat(to)?;
            if current.is_dir != source.entry.is_dir
                || current.is_file != source.entry.is_file
                || current.is_symlink
            {
                return Err(drift(tr(
                    "SFTP-Renameziel besitzt einen anderen Typ",
                    "The SFTP rename destination has a different type",
                )));
            }
            let expected = { lock(&self.state).completed.get(from.as_os_str()).copied() };
            if let Some(expected) = expected {
                if current.size != expected.0 || (self.verify_content && self.hash(to)? != expected)
                {
                    return Err(drift(tr(
                        "SFTP-Commitinhalt änderte sich",
                        "The SFTP commit contents changed",
                    )));
                }
            }
            Ok(())
        })();
        readback.map_err(|error| {
            self.unclear(tr("Rename-Readback", "rename readback"), error, &[from, to])
        })?;
        let intent = lock(&self.state).intents.remove(from.as_os_str());
        if let Some(intent) = intent {
            intent.finish().map_err(|error| {
                self.unclear(
                    tr("Intentabschluss", "intent completion"),
                    error,
                    &[from, to],
                )
            })?;
        }
        lock(&self.state).completed.remove(from.as_os_str());
        Ok(())
    }

    fn remove_leaf(&self, path: &Path, directory: bool) -> io::Result<()> {
        let remote = self.parent(path)?;
        let proof = self.proof(path)?;
        if proof.entry.is_symlink
            || (directory && !proof.entry.is_dir)
            || (!directory && !proof.entry.is_file)
        {
            return Err(drift(tr(
                "SFTP-Entfernung fand einen anderen Eintragstyp",
                "SFTP removal found a different entry type",
            )));
        }
        if directory && !self.list_complete(path)?.entries.is_empty() {
            return Err(drift(
                tr("SFTP-Ordner ist nicht leer; keine rekursive Blindlöschung", "The SFTP directory is not empty. Recursive removal without verification is blocked"),
            ));
        }
        self.parent(path)?;
        let result = self
            .provider
            .runtime
            .block_on(async {
                if directory {
                    self.session.remove_dir(remote).await
                } else {
                    self.session.remove_file(remote).await
                }
            })
            .map_err(sftp_error);
        self.settle(tr("Entfernen", "removal"), result, &[path])?;
        match self.optional(path) {
            Ok(None) => Ok(()),
            Ok(Some(_)) => Err(self.unclear(
                tr("Entfernungs-Readback", "removal readback"),
                drift(tr(
                    "SFTP-Eintrag besteht noch",
                    "The SFTP entry still exists",
                )),
                &[path],
            )),
            Err(error) => Err(self.unclear(
                tr("Entfernungs-Readback", "removal readback"),
                error,
                &[path],
            )),
        }
    }
}

impl Vfs for InteractiveMutations {
    fn supports_interactive_best_effort_move(&self) -> bool {
        self.move_target.is_some()
    }
    fn supports_best_effort_permanent_delete(&self) -> bool {
        true
    }
    fn verify_transferred_source(&self, path: &Path, hash: &blake3::Hash) -> io::Result<()> {
        // Der Reader hält und prüft seine FSTAT-Fakten bis zum EOF. Nur der
        // Inhaltsmodus liest die gebundene Datei zusätzlich noch einmal.
        if self.verify_content && self.hash(path)?.1 != *hash {
            return Err(drift(tr(
                "SFTP-Quellinhalt änderte sich während der Übertragung",
                "The SFTP source contents changed during transfer",
            )));
        }
        Ok(())
    }
    fn root_identity(&self, path: &Path) -> io::Result<crate::RootIdentity> {
        self.directory(path)?;
        Ok(crate::RootIdentity::Sftp(crate::remote::SftpRootIdentity {
            server: self.identity.clone(),
            virtual_root: path.to_string_lossy().into_owned(),
            session_generation: self.generation,
        }))
    }
    fn safety_capabilities_digest(&self) -> io::Result<Option<[u8; 32]>> {
        self.provider.safety_capabilities_digest()
    }
    fn file_commit_class(&self) -> FileCommitClass {
        FileCommitClass::BestEffort
    }
    fn file_flush_guarantees_at(&self, _: &Path) -> io::Result<(bool, bool)> {
        Ok((false, false))
    }
    fn file_replace_class(&self) -> FileReplaceClass {
        FileReplaceClass::BestEffort
    }
    fn supports_mode_write(&self) -> bool {
        self.sync_metadata
    }
    fn supports_mtime_write(&self) -> bool {
        self.sync_metadata
    }
    fn interactive_write_limitations(&self) -> Vec<String> {
        if self.sync_metadata {
            return vec![sftp_write_limitation().into(), tr("SFTP v3 überträgt Dateizeit und POSIX-Modus per SETSTAT mit Readback. ACL, xattrs, Resource Forks und Hardlink-/Sparse-Struktur besitzen im verwendeten SFTP-v3-Protokoll keine portable Darstellung; Owner wird nur gelesen, nicht kontenübergreifend gesetzt.", "SFTP v3 transfers file times and POSIX modes with SETSTAT and readback. The SFTP v3 protocol in use has no portable representation for ACLs, xattrs, resource forks, or hard link and sparse file structure. Ownership is read only and is never set across accounts.").into()];
        }
        vec![sftp_write_limitation().into(), tr("SFTP überträgt Inhalte und Ordnerstruktur; Dateizeit, Rechte, Owner, ACL, xattrs, Resource Forks, Sparse- und Hardlinkstruktur bleiben ausgelassen.", "SFTP transfers content and directory structure. It skips file times, permissions, ownership, ACLs, xattrs, resource forks, and sparse file and hard link structure.").into()]
    }
    fn list(&self, path: &Path) -> io::Result<Vec<Entry>> {
        Ok(self
            .list_complete(path)?
            .entries
            .into_iter()
            .map(|proof| proof.entry)
            .collect())
    }
    fn list_complete(&self, path: &Path) -> io::Result<CompleteDirectoryListing> {
        let remote = self.directory(path)?;

        let records = self.record(self.provider.runtime.block_on(read_sftp_display_entries(
            &self.provider,
            self.generation,
            &self.raw,
            &remote,
            &self.cancel,
        )))?;
        let mut entries = Vec::with_capacity(records.len());
        for (name, attrs) in records {
            validate_remote_name(&name)?;
            let entry = entry_from_attributes(name.clone(), &attrs)?;
            if entry.is_file && attrs.size.is_none() {
                return Err(drift(tr(
                    "SFTP-Listing enthält keine Dateigröße",
                    "The SFTP listing does not include a file size",
                )));
            }
            entries.push(ProofListEntry {
                entry,
                raw_name: name.into_bytes(),
                safely_decoded: true,
                provider_token: None,
            });
        }
        self.directory(path)?;
        Ok(CompleteDirectoryListing {
            entries,
            provider_token: None,
            complete: true,
        })
    }
    fn stat(&self, path: &Path) -> io::Result<Entry> {
        Ok(self.proof(path)?.entry)
    }
    fn exists(&self, path: &Path) -> bool {
        self.stat(path).is_ok()
    }
    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        self.path(path, false)?;
        let mut current = self.root.clone();
        let parts = virtual_components(path)?;
        let root = virtual_components(&self.root)?;
        let relative = parts.strip_prefix(root.as_slice()).ok_or_else(|| {
            invalid(tr(
                "SFTP-Ordner außerhalb Root",
                "The SFTP directory is outside the root",
            ))
        })?;
        for component in relative {
            current = join_remote_path(&current, component);
            match self.optional(&current)? {
                Some(entry) if entry.is_dir && !entry.is_symlink => {}
                Some(_) => {
                    return Err(drift(tr(
                        "SFTP-Ordnerpfad ist belegt",
                        "The SFTP directory path is already in use",
                    )))
                }
                None => self.create_dir(&current)?,
            }
        }
        Ok(())
    }
    fn create_dir(&self, path: &Path) -> io::Result<()> {
        let remote = self.parent(path)?;
        let (parent, name) = virtual_parent_name(path).ok_or_else(|| {
            invalid(tr(
                "SFTP-Ordnername fehlt",
                "The SFTP directory name is missing",
            ))
        })?;
        if self
            .list_complete(parent)?
            .entries
            .iter()
            .any(|entry| crate::remote_rename::names_may_collide(&entry.entry.name, name))
        {
            return Err(coded_error(
                io::ErrorKind::AlreadyExists,
                ErrorCode::AlreadyExists,
                tr(
                    "SFTP-Ordnername ist belegt",
                    "The SFTP directory name is already in use",
                ),
            ));
        }
        let intent = self
            .owner
            .as_ref()
            .map(|owner| {
                RemoteTempIntent::create_bound_with_root(
                    &owner.staging,
                    path,
                    path,
                    &self.root_identity(&self.root)?,
                    self.provider.account_digest(),
                )
            })
            .transpose()?;
        self.parent(path)?;
        let result = self
            .provider
            .runtime
            .block_on(self.session.create_dir(remote))
            .map_err(sftp_error);
        self.settle(tr("Ordneranlage", "directory creation"), result, &[path])?;
        let entry = self.stat(path).map_err(|error| {
            self.unclear(tr("Ordner-Readback", "directory readback"), error, &[path])
        })?;
        if !entry.is_dir || entry.is_symlink {
            return Err(self.unclear(
                tr("Ordner-Readback", "directory readback"),
                drift(tr(
                    "SFTP-Ergebnis ist kein echter Ordner",
                    "The SFTP result is not a real directory",
                )),
                &[path],
            ));
        }
        if let Some(intent) = intent {
            intent.finish().map_err(|error| {
                self.unclear(
                    tr("Ordner-Intentabschluss", "directory intent completion"),
                    error,
                    &[path],
                )
            })?;
        }
        Ok(())
    }
    fn open_read(&self, path: &Path) -> io::Result<Box<dyn Read + Send>> {
        let remote = self.parent(path)?;
        let attrs = self.attributes(path)?;
        if !attrs.is_regular() || attrs.size.is_none() {
            return Err(invalid(tr(
                "SFTP-Inhalt benötigt eine reguläre Datei mit bekannter Größe",
                "SFTP content requires a regular file with a known size",
            )));
        }
        self.parent(path)?;
        let handle = self
            .record(
                self.provider
                    .runtime
                    .block_on(
                        self.raw
                            .open(remote, OpenFlags::READ, FileAttributes::empty()),
                    )
                    .map_err(sftp_error),
            )?
            .handle;
        Ok(Box::new(Reader {
            context: self.clone(),
            path: path.to_path_buf(),
            handle: Some(handle),
            size: attrs.size.unwrap(),
            attributes: Attributes::from(&attrs),
            offset: 0,
        }))
    }
    fn open_write(&self, _: &Path) -> io::Result<Box<dyn Write + Send>> {
        Err(invalid(tr(
            "SFTP schreibt ausschließlich neue Tempdateien",
            "SFTP writes only to new temporary files",
        )))
    }
    fn open_write_new(&self, path: &Path) -> io::Result<Box<dyn Write + Send>> {
        let remote = self.parent(path)?;
        if self.optional(path)?.is_some() {
            return Err(coded_error(
                io::ErrorKind::AlreadyExists,
                ErrorCode::AlreadyExists,
                tr(
                    "SFTP-Tempname ist belegt",
                    "The SFTP temporary name is already in use",
                ),
            ));
        }
        let intent = self
            .owner
            .as_ref()
            .map(|owner| {
                RemoteTempIntent::create_bound_with_root(
                    &owner.staging,
                    path,
                    path,
                    &self.root_identity(&self.root)?,
                    self.provider.account_digest(),
                )
            })
            .transpose()?;
        self.parent(path)?;
        let opened = self
            .provider
            .runtime
            .block_on(self.raw.open(
                remote,
                OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
                FileAttributes {
                    permissions: Some(0o600),
                    ..FileAttributes::empty()
                },
            ))
            .map_err(sftp_error);
        let handle = self
            .record(opened)
            .map_err(|error| {
                self.unclear(tr("Tempanlage", "temporary file creation"), error, &[path])
            })?
            .handle;
        if let Some(intent) = intent {
            lock(&self.state)
                .intents
                .insert(path.as_os_str().to_os_string(), Arc::new(intent));
        }
        Ok(Box::new(Writer {
            context: self.clone(),
            path: path.to_path_buf(),
            handle: Some(handle),
            offset: 0,
            hash: blake3::Hasher::new(),
            failed: false,
        }))
    }
    fn sync_file(&self, path: &Path) -> io::Result<()> {
        let expected = lock(&self.state)
            .completed
            .get(path.as_os_str())
            .copied()
            .ok_or_else(|| {
                drift(tr(
                    "SFTP-Tempstrom wurde nicht erfolgreich geschlossen",
                    "The SFTP temporary stream did not close successfully",
                ))
            })?;
        let current = self.stat(path)?;
        if !current.is_file
            || current.is_symlink
            || current.size != expected.0
            || (self.verify_content && self.hash(path)? != expected)
        {
            return Err(drift(tr(
                "SFTP-Tempinhalt stimmt im Readback nicht überein",
                "The SFTP temporary contents did not match on readback",
            )));
        }
        Ok(())
    }
    fn sync_dir(&self, path: &Path) -> io::Result<()> {
        self.directory(path).map(|_| ())
    }
    fn set_mtime(&self, path: &Path, mtime: i64) -> io::Result<()> {
        if !self.sync_metadata {
            return Err(invalid(tr(
                "SFTP-Inhaltsklasse setzt keine Dateizeit",
                "This SFTP content mode does not set file times",
            )));
        }
        let before = self.metadata_attributes(path)?;
        let mtime = u32::try_from(mtime).map_err(|_| {
            crate::content_sync::mtime_omission(tr(
                "SFTP v3 kann diese Dateizeit nicht darstellen",
                "SFTP v3 cannot represent this file time",
            ))
        })?;
        let remote = self.parent(path).and_then(|_| self.path(path, true))?;
        let attrs = FileAttributes {
            atime: Some(before.atime.unwrap_or(mtime)),
            mtime: Some(mtime),
            ..FileAttributes::empty()
        };
        self.settle(
            "SETSTAT",
            self.provider
                .runtime
                .block_on(self.session.set_metadata(remote, attrs))
                .map_err(sftp_error),
            &[path],
        )?;
        let after = self.metadata_attributes(path)?;
        if after.file_type() != before.file_type() || after.mtime != Some(mtime) {
            return Err(drift(tr(
                "SFTP-Dateizeit wurde nicht exakt zurückgelesen",
                "The SFTP file time did not match exactly on readback",
            )));
        }
        Ok(())
    }
    fn set_mode(&self, path: &Path, mode: u32) -> io::Result<()> {
        if !self.sync_metadata {
            return Err(invalid(tr(
                "SFTP-Inhaltsklasse setzt keine Rechte",
                "This SFTP content mode does not set permissions",
            )));
        }
        let before = self.metadata_attributes(path)?;
        let remote = self.parent(path).and_then(|_| self.path(path, true))?;
        self.settle(
            "SETSTAT",
            self.provider
                .runtime
                .block_on(self.session.set_metadata(
                    remote,
                    FileAttributes {
                        permissions: Some(mode & 0o7777),
                        ..FileAttributes::empty()
                    },
                ))
                .map_err(sftp_error),
            &[path],
        )?;
        let after = self.metadata_attributes(path)?;
        if after.file_type() != before.file_type()
            || after.permissions.map(|value| value & 0o7777) != Some(mode & 0o7777)
        {
            return Err(drift(tr(
                "SFTP-Rechte wurden nicht exakt zurückgelesen",
                "The SFTP permissions did not match exactly on readback",
            )));
        }
        Ok(())
    }
    fn set_interactive_mode(&self, path: &Path, expected: &Entry, mode: u32) -> io::Result<Entry> {
        if !self.sync_metadata || mode & !0o777 != 0 {
            return Err(invalid(tr(
                "Ungültige gewöhnliche SFTP-Rechteänderung",
                "Invalid interactive SFTP permission change",
            )));
        }
        let before = self.metadata_attributes(path)?;
        let observed = entry_from_attributes(expected.name.clone(), &before)?;
        if !crate::file_properties::same_observation(expected, &observed) {
            return Err(drift(tr(
                "SFTP-Objekt änderte sich vor der Rechteänderung",
                "The SFTP object changed before the permission change",
            )));
        }
        let full_mode = before.permissions.ok_or_else(|| {
            invalid(tr(
                "SFTP meldet keine lesbaren Unix-Rechte",
                "SFTP does not report readable Unix permissions",
            ))
        })? & 0o7777;
        let requested = full_mode & 0o7000 | mode;
        let remote = self.parent(path).and_then(|_| self.path(path, true))?;
        let attempted = requested != full_mode;
        if attempted {
            let result = self.provider.runtime.block_on(self.session.set_metadata(
                remote,
                FileAttributes {
                    permissions: Some(requested),
                    ..FileAttributes::empty()
                },
            ));
            if let Err(error) = result {
                let unchanged = matches!(&error, russh_sftp::client::error::Error::Status(status) if matches!(status.status_code, StatusCode::NoSuchFile | StatusCode::PermissionDenied | StatusCode::BadMessage | StatusCode::OpUnsupported));
                let error = sftp_error(error);
                return Err(if unchanged {
                    error
                } else {
                    self.unclear("SETSTAT", error, &[path])
                });
            }
        }
        let checked = (|| {
            self.parent(path)?;
            let after = self.metadata_attributes(path)?;
            let actual = entry_from_attributes(expected.name.clone(), &after)?;
            let mut changed = expected.clone();
            changed.mode = Some(mode);
            if !crate::file_properties::same_observation(&changed, &actual)
                || after.permissions.map(|value| value & 0o7777) != Some(requested)
            {
                return Err(drift(tr(
                    "SFTP-Rechte oder Objektfakten nach SETSTAT abweichend",
                    "The SFTP permissions or object facts differ after SETSTAT",
                )));
            }
            Ok(actual)
        })();
        checked.map_err(|error| {
            if attempted {
                self.unclear("SETSTAT", error, &[path])
            } else {
                error
            }
        })
    }
    fn metadata_capabilities(&self, _: &Path) -> io::Result<MetadataCapabilities> {
        Ok(MetadataCapabilities {
            owner: Capability::ReadOnly,
            special_mode_bits: if self.sync_metadata {
                Capability::Exact
            } else {
                Capability::ReadOnly
            },
            acl_model: AclModel::Unsupported,
            acl: crate::metadata::Capability::Unknown,
            xattrs: Capability::Unsupported,
            resource_fork: Capability::Unsupported,
            named_streams: Capability::Unsupported,
            sparse_extents: Capability::Unsupported,
            hardlinks: Capability::Unsupported,
        })
    }
    fn metadata_manifest(&self, path: &Path) -> io::Result<crate::metadata::MetadataManifest> {
        let attrs = self.attributes(path)?;
        crate::metadata::MetadataManifest::new(
            attrs
                .uid
                .zip(attrs.gid)
                .map(|(uid, gid)| crate::metadata::Owner { uid, gid }),
            attrs.permissions.unwrap_or_default() & 0o7777,
            None,
            vec![],
            None,
            None,
            None,
        )
    }
    fn set_metadata_normal_mode(&self, path: &Path, mode: u32) -> io::Result<()> {
        self.set_mode(path, mode & 0o777)
    }
    fn set_metadata_special_bits(&self, path: &Path, bits: u32) -> io::Result<()> {
        let mode = self.attributes(path)?.permissions.unwrap_or_default();
        self.set_mode(path, mode & 0o777 | bits & 0o7000)
    }

    fn remove_file(&self, _: &Path) -> io::Result<()> {
        Err(invalid(tr(
            "SFTP-Entfernung benötigt den bestätigten Best-Effort-Vertrag",
            "SFTP removal requires the confirmed best-effort contract",
        )))
    }
    fn remove_dir_all(&self, _: &Path) -> io::Result<()> {
        Err(invalid(tr(
            "SFTP benötigt einen vollständigen begrenzten Löschplan",
            "SFTP requires a complete, bounded removal plan",
        )))
    }
    fn remove_dir(&self, _: &Path) -> io::Result<()> {
        Err(invalid(tr(
            "SFTP-Entfernung benötigt den bestätigten Best-Effort-Vertrag",
            "SFTP removal requires the confirmed best-effort contract",
        )))
    }
    fn remove_move_leaf_best_effort(&self, path: &Path) -> io::Result<()> {
        self.remove_leaf(path, false)
    }
    fn remove_move_empty_dir_best_effort(&self, path: &Path) -> io::Result<()> {
        self.remove_leaf(path, true)
    }
    fn rename(&self, _: &Path, _: &Path) -> io::Result<()> {
        Err(invalid(tr(
            "SFTP verwendet ausschließlich bestätigtes Best-Effort-Rename",
            "SFTP uses only confirmed best-effort rename",
        )))
    }
    fn rename_noreplace(&self, _: &Path, _: &Path) -> io::Result<()> {
        Err(invalid(tr(
            "SFTP behauptet kein atomares No-Replace-Rename",
            "SFTP does not guarantee atomic no-replace rename",
        )))
    }
    fn rename_plain_once(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.rename_once(from, to, false)
    }
    fn rename_replace_plain_once(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.rename_once(from, to, true)
    }
    fn available_bytes(&self, _: &Path) -> io::Result<u64> {
        Err(invalid(tr(
            "SFTP-Platz ist in dieser Klasse unbekannt",
            "Available space is unknown in this SFTP mode",
        )))
    }
}

struct Reader {
    context: InteractiveMutations,
    path: PathBuf,
    handle: Option<String>,
    size: u64,
    attributes: Attributes,
    offset: u64,
}
impl Reader {
    fn verify(&self, handle: &str) -> io::Result<()> {
        let attrs = self
            .context
            .record(
                self.context
                    .provider
                    .runtime
                    .block_on(self.context.raw.fstat(handle))
                    .map_err(sftp_error),
            )?
            .attrs;
        let path_attrs = self.context.attributes(&self.path)?;
        // atime darf sich durch das eigene Lesen ändern. Größe, mtime, Rechte
        // und Owner müssen dagegen am gehaltenen Handle und am Pfad gleich bleiben.
        if !attrs.is_regular()
            || !path_attrs.is_regular()
            || Attributes::from(&attrs) != self.attributes
            || Attributes::from(&path_attrs) != self.attributes
        {
            return Err(drift(tr(
                "SFTP-Datei änderte ihre gebundenen Leseattribute",
                "The bound SFTP file read attributes changed",
            )));
        }
        Ok(())
    }
}
impl Read for Reader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        // Read::read_to_end wiederholt Interrupted automatisch. Abbruch und
        // beobachtete Drift müssen den Stream mit erhaltenem Fachcode beenden.
        self.read_chunk(buffer).map_err(|error| {
            if error.kind() == io::ErrorKind::Interrupted {
                with_recovery_context(
                    coded_error(
                        io::ErrorKind::Other,
                        crate::error_code(&error),
                        error.to_string(),
                    ),
                    &[&error],
                    &[],
                )
            } else {
                error
            }
        })
    }
}
impl Reader {
    fn read_chunk(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        self.context.check_session()?;
        let Some(handle) = self.handle.clone() else {
            return Ok(0);
        };
        if self.offset == 0 || self.offset == self.size {
            self.verify(&handle)?;
        }
        if self.offset == self.size {
            self.handle.take();
            self.context.record(
                self.context
                    .provider
                    .runtime
                    .block_on(self.context.raw.close(handle))
                    .map(|_| ())
                    .map_err(sftp_error),
            )?;
            self.context.check()?;
            return Ok(0);
        }
        let count = buffer
            .len()
            .min(CHUNK)
            .min((self.size - self.offset).min(CHUNK as u64) as usize) as u32;
        let result = self.context.record(
            self.context
                .provider
                .runtime
                .block_on(self.context.raw.read(handle, self.offset, count))
                .map_err(sftp_error),
        )?;
        if result.data.is_empty() || result.data.len() > count as usize {
            return Err(drift(tr(
                "SFTP-Datei lieferte unerwartete Inhaltslänge",
                "The SFTP file returned an unexpected content length",
            )));
        }
        buffer[..result.data.len()].copy_from_slice(&result.data);
        self.offset += result.data.len() as u64;
        Ok(result.data.len())
    }
}
impl Drop for Reader {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            let _ = self.context.record(
                self.context
                    .provider
                    .runtime
                    .block_on(self.context.raw.close(handle))
                    .map(|_| ())
                    .map_err(sftp_error),
            );
        }
    }
}
struct Writer {
    context: InteractiveMutations,
    path: PathBuf,
    handle: Option<String>,
    offset: u64,
    hash: blake3::Hasher,
    failed: bool,
}
impl Write for Writer {
    // std::Write::write_all wiederholt Interrupted automatisch. Bei einem
    // mutierenden Providerstrom darf weder Abbruch noch Antwortverlust einen
    // weiteren WRITE auslösen; jede fehlgeschlagene Teilwirkung beendet den Strom.
    fn write_all(&mut self, mut buffer: &[u8]) -> io::Result<()> {
        while !buffer.is_empty() {
            let count = self.write(buffer)?;
            if count == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    tr(
                        "SFTP-Schreibstrom nahm keine Bytes an",
                        "The SFTP write stream accepted no bytes",
                    ),
                ));
            }
            buffer = &buffer[count..];
        }
        Ok(())
    }

    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.context.check_session()?;
        let handle = self.handle.clone().ok_or_else(|| {
            drift(tr(
                "SFTP-Schreibhandle ist geschlossen",
                "The SFTP write handle is closed",
            ))
        })?;
        let count = buffer.len().min(CHUNK);
        let end_offset = next_offset(self.offset, count)?;
        let result = self
            .context
            .provider
            .runtime
            .block_on(
                self.context
                    .raw
                    .write(handle, self.offset, buffer[..count].to_vec()),
            )
            .map(|_| ())
            .map_err(sftp_error);
        if let Err(error) = self.context.record(result) {
            self.failed = true;
            return Err(self
                .context
                .unclear(tr("Schreiben", "write"), error, &[&self.path]));
        }
        self.hash.update(&buffer[..count]);
        self.offset = end_offset;
        Ok(count)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.context.check()?;
        let Some(handle) = self.handle.take() else {
            return if self.failed {
                Err(drift(tr(
                    "SFTP-Schreibstrom ist fehlgeschlagen",
                    "The SFTP write stream failed",
                )))
            } else {
                Ok(())
            };
        };
        let result = self.context.provider.runtime.block_on(async {
            let flushed = if self.context.fsync {
                self.context
                    .raw
                    .fsync(handle.clone())
                    .await
                    .map(|_| ())
                    .map_err(sftp_error)
            } else {
                Ok(())
            };
            let closed = self.context.record(
                self.context
                    .raw
                    .close(handle)
                    .await
                    .map(|_| ())
                    .map_err(sftp_error),
            );
            let flushed = match flushed {
                Err(error) if error.kind() == io::ErrorKind::Unsupported => Ok(()),
                result => result,
            };
            flushed.and(closed)
        });
        if let Err(error) = self.context.record(result) {
            self.failed = true;
            return Err(self.context.unclear(
                tr("Dateiabschluss", "file completion"),
                error,
                &[&self.path],
            ));
        }
        self.context.check().map_err(|error| {
            self.context.unclear(
                tr(
                    "Profilprüfung nach Dateiabschluss",
                    "profile verification after file completion",
                ),
                error,
                &[&self.path],
            )
        })?;
        if !self.failed {
            lock(&self.context.state).completed.insert(
                self.path.as_os_str().to_os_string(),
                (self.offset, self.hash.finalize()),
            );
        }
        Ok(())
    }
}
impl Drop for Writer {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            let _ = self.context.record(
                self.context
                    .provider
                    .runtime
                    .block_on(self.context.raw.close(handle))
                    .map(|_| ())
                    .map_err(sftp_error),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sftp_offsets_bleiben_ueber_acht_gib_streamfaehig_und_stoppen_nur_am_u64_ende() {
        assert_eq!(
            next_offset(8 * 1024 * 1024 * 1024, CHUNK).unwrap(),
            8 * 1024 * 1024 * 1024 + CHUNK as u64
        );
        assert_eq!(
            next_offset(u64::MAX - CHUNK as u64, CHUNK).unwrap(),
            u64::MAX
        );
        assert!(next_offset(u64::MAX, 1).is_err());
    }
    #[test]
    fn schreibroot_akzeptiert_keine_lexikalischen_auswege_oder_aliaspfade() {
        for path in [
            "relativ",
            "/pane/..",
            "/pane/../fremd",
            "/pane//kind",
            "/pane/./kind",
            "/pane/",
            "/pa\nne",
        ] {
            assert!(validate_write_root(Path::new(path)).is_err(), "{path}");
        }
        assert!(validate_write_root(Path::new("/")).is_ok());
        assert!(validate_write_root(Path::new("/pane/Grüße %2F")).is_ok());
    }
}
