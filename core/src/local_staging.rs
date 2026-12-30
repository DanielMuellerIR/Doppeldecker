//! Private, laufgebundene Zwischenstände. Sichtbare Pfade sind nur Recoveryhinweise;
//! jede Wirkung verwendet die während der Vorbereitung gehaltenen Deskriptoren.

use crate::i18n::{is_en, tr};
use crate::local_fs::RootHandle;
use crate::metadata::Acl;
#[cfg(unix)]
use crate::metadata::{PosixAcl, PosixAclTag};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, BufRead, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct StagingOwner {
    pub(crate) queue: PathBuf,
    pub(crate) operation: String,
}

/// Auf Volumes ohne privaten Namensraum bleibt die Tempdatei unangetastet.
/// Ihr vor der Anlage dauerhaft gespeicherter Index lebt im privaten Queueordner;
/// er ist ausschließlich ein Prüfhinweis und erlaubt niemals eine Datenlöschung.
pub(crate) struct NeighborStaging {
    config: RootHandle,
    pub(crate) parent: RootHandle,
    index: PathBuf,
    record: Mutex<NeighborRecord>,
    _lease: File,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct NeighborRecord {
    version: u32,
    owner: StagingOwner,
    target: PathBuf,
    candidate: Option<PathBuf>,
    #[serde(default)]
    remote: bool,
    #[serde(default)]
    stage_guard: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ftps: Option<FtpsIntentBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    endpoint: Option<crate::EndpointBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    endpoint_root: Option<crate::RootIdentity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    named_stream: Option<NamedStreamIntentBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    directory_dacl: Option<DirectoryDaclIntentBinding>,
}

fn remote_intent_parent(path: &Path) -> Option<&str> {
    if !crate::path::is_remote_absolute(path) {
        return None;
    }
    crate::path::remote_parent_name(path).and_then(|(parent, _)| parent.to_str())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum DirectoryDaclIntentPhase {
    Prepared,
    Applying,
    Applied,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DirectoryDaclIntentBinding {
    pub(crate) directory: PathBuf,
    pub(crate) base_id: u64,
    pub(crate) namespace: [u8; 16],
    pub(crate) before_digest: [u8; 32],
    pub(crate) after_digest: [u8; 32],
    pub(crate) owner: crate::windows_security::WindowsSid,
    pub(crate) group: Option<crate::windows_security::WindowsSid>,
    pub(crate) phase: DirectoryDaclIntentPhase,
}
impl DirectoryDaclIntentBinding {
    fn validate(&self) -> io::Result<()> {
        self.owner.validate()?;
        if let Some(group) = &self.group {
            group.validate()?;
        }
        if !self.directory.is_absolute()
            || self
                .directory
                .to_str()
                .is_none_or(|value| value.len() > 4096 || value.chars().any(char::is_control))
            || self.directory.components().any(|part| {
                !matches!(
                    part,
                    std::path::Component::RootDir | std::path::Component::Normal(_)
                )
            })
            || self.base_id == 0
            || self.namespace == [0; 16]
            || self.before_digest == self.after_digest
        {
            return Err(io::Error::other(tr(
                "Ungültige Verzeichnis-DACL-Intentbindung",
                "Invalid directory DACL intent binding",
            )));
        }
        Ok(())
    }
    fn report(&self) -> crate::directory_dacl::DirectoryDaclReport {
        let outcome = crate::directory_dacl::DirectoryDaclOutcome {
            directory: self.directory.to_string_lossy().into_owned(),
            before_digest: self.before_digest,
            after_digest: self.after_digest,
        };
        let mut report = crate::directory_dacl::DirectoryDaclReport::default();
        match self.phase {
            DirectoryDaclIntentPhase::Prepared => {}
            DirectoryDaclIntentPhase::Applying => report.uncertain.push(outcome),
            DirectoryDaclIntentPhase::Applied => report.completed.push(outcome),
        }
        report
    }
}

/// Bestehende Metadatenobjekte besitzen eine eigene Klasse: weder Tempbesitz noch
/// eine verschwundene Datei können einen möglicherweise gesendeten SET auflösen.
pub(crate) struct RemoteDirectoryDaclIntent {
    config: RootHandle,
    index: PathBuf,
    record: Mutex<NeighborRecord>,
    _lease: File,
}
impl RemoteDirectoryDaclIntent {
    pub(crate) fn create_with_root(
        owner: &StagingOwner,
        binding: DirectoryDaclIntentBinding,
        identity: &crate::RootIdentity,
        account_digest: [u8; 32],
    ) -> io::Result<Self> {
        if binding.phase != DirectoryDaclIntentPhase::Prepared {
            return Err(io::Error::other(tr(
                "Neuer DACL-Intent muss Prepared sein",
                "A new DACL intent must be in the Prepared phase",
            )));
        }
        let config = RootHandle::open_nofollow(owner.queue.parent().ok_or_else(|| {
            io::Error::other(tr("Queue ohne Elternordner", "Queue has no parent folder"))
        })?)?;
        if !config.is_current()? || !config.has_exclusive_namespace()? {
            return Err(io::Error::other(tr(
                "DACL-Intent benötigt privaten Queueordner",
                "DACL intent needs a private queue folder",
            )));
        }
        let record = NeighborRecord {
            version: 5,
            owner: owner.clone(),
            target: binding.directory.clone(),
            candidate: None,
            remote: true,
            stage_guard: false,
            ftps: None,
            endpoint: Some(crate::EndpointBinding::remote(identity, account_digest)?),
            endpoint_root: Some(identity.clone()),
            named_stream: None,
            directory_dacl: Some(binding),
        };
        validate_neighbor(&record, config.path())?;
        let _lock = lock_intent_events(&config)?;
        repair_intent_tail(&config)?;
        let mut name =
            crate::atomic_file::sibling_candidate(&config.path().join("neighbor"), "recovery")?
                .into_os_string();
        name.push(".recovery.json");
        let index = PathBuf::from(name);
        let lease =
            config.open_private_file_excl(intent_lease_path(&index).file_name().unwrap())?;
        crate::os_lock::lock_exclusive(&lease)?;
        lease.sync_all()?;
        let vfs = crate::LocalVfs::rooted(config.path())?;
        if crate::Vfs::anchored_identity(&vfs) != Some(config.identity()) {
            return Err(io::Error::other(tr(
                "DACL-Intentordner wurde ausgetauscht",
                "DACL intent folder was replaced",
            )));
        }
        crate::atomic_write::atomic_write_vfs_with_mode(
            &vfs,
            &index,
            &encode_neighbor_record(&record)?,
            ".directory-dacl-intent-",
            crate::atomic_write::AtomicWriteMode::Create,
            Some(0o600),
        )?;
        append_intent_event_locked(&config, &record, "start")?;
        Ok(Self {
            config,
            index,
            record: Mutex::new(record),
            _lease: lease,
        })
    }
    pub(crate) fn phase(&self, phase: DirectoryDaclIntentPhase) -> io::Result<()> {
        let mut record = self
            .record
            .lock()
            .map_err(|_| io::Error::other(tr("DACL-Intent gesperrt", "DACL intent is locked")))?;
        let mut next = record.clone();
        let binding = next
            .directory_dacl
            .as_mut()
            .ok_or_else(|| io::Error::other(tr("DACL-Intent fehlt", "DACL intent is missing")))?;
        use DirectoryDaclIntentPhase::*;
        if !matches!(
            (binding.phase, phase),
            (Prepared, Applying) | (Applying, Applied)
        ) && binding.phase != phase
        {
            return Err(io::Error::other(tr(
                "Ungültiger DACL-Phasenwechsel",
                "Invalid DACL phase transition",
            )));
        }
        binding.phase = phase;
        validate_neighbor(&next, self.config.path())?;
        self.ensure_current()?;
        let _lock = lock_intent_events(&self.config)?;
        // WAL vor Index: ein bestätigter Phasenwechsel überlebt auch einen
        // anschließenden fehlgeschlagenen Snapshot. SET beginnt erst nach Ok.
        *record = next;
        append_intent_event_locked(&self.config, &record, "update")?;
        let vfs = crate::LocalVfs::rooted(self.config.path())?;
        if crate::Vfs::anchored_identity(&vfs) != Some(self.config.identity()) {
            return Err(io::Error::other(tr(
                "DACL-Intentordner wurde ausgetauscht",
                "DACL intent folder was replaced",
            )));
        }
        crate::atomic_write::atomic_write_vfs_with_mode(
            &vfs,
            &self.index,
            &encode_neighbor_record(&record)?,
            ".directory-dacl-intent-",
            crate::atomic_write::AtomicWriteMode::Replace,
            Some(0o600),
        )
    }
    pub(crate) fn report(&self) -> crate::directory_dacl::DirectoryDaclReport {
        self.record
            .lock()
            .ok()
            .and_then(|record| {
                record
                    .directory_dacl
                    .as_ref()
                    .map(DirectoryDaclIntentBinding::report)
            })
            .unwrap_or_default()
    }
    pub(crate) fn path(&self) -> &Path {
        &self.index
    }
    fn ensure_current(&self) -> io::Result<()> {
        if !self.config.is_current()? || !self.config.has_exclusive_namespace()? {
            return Err(io::Error::other(tr(
                "DACL-Intentordner wurde ausgetauscht",
                "DACL intent folder was replaced",
            )));
        }
        Ok(())
    }
    pub(crate) fn finish_prepared(&self) -> io::Result<()> {
        self.close(DirectoryDaclIntentPhase::Prepared)
    }
    pub(crate) fn finish(&self) -> io::Result<()> {
        self.close(DirectoryDaclIntentPhase::Applied)
    }
    fn close(&self, expected: DirectoryDaclIntentPhase) -> io::Result<()> {
        self.ensure_current()?;
        let record = self
            .record
            .lock()
            .map_err(|_| io::Error::other(tr("DACL-Intent gesperrt", "DACL intent is locked")))?;
        if record
            .directory_dacl
            .as_ref()
            .is_none_or(|binding| binding.phase != expected)
        {
            return Err(io::Error::other(tr(
                "DACL-Intentphase erlaubt keinen Abschluss",
                "The current DACL intent phase does not allow completion",
            )));
        }
        let _lock = lock_intent_events(&self.config)?;
        // Der vollständige Applied-Datensatz bleibt im fsync-bestätigten WAL,
        // auch wenn Queue-Sicherung oder Indexentfernung danach scheitert.
        append_intent_event_locked(&self.config, &record, "finish")?;
        remove_directory_dacl_index(&self.config, &self.index)
    }
}
fn remove_directory_dacl_index(config: &RootHandle, index: &Path) -> io::Result<()> {
    crate::local_fs::remove_file_beneath(config, index)?;
    match crate::local_fs::remove_file_beneath(config, &intent_lease_path(index)) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    crate::local_fs::accept_windows_dir_sync_gap(crate::local_fs::sync_dir_beneath(
        config,
        config.path(),
    ))
}
struct DirectoryDaclJournalState {
    record: NeighborRecord,
    report: crate::directory_dacl::DirectoryDaclReport,
    closed: bool,
}
fn directory_dacl_key(record: &NeighborRecord) -> io::Result<Vec<u8>> {
    let binding = record
        .directory_dacl
        .as_ref()
        .ok_or_else(|| io::Error::other(tr("Kein DACL-Intent", "No DACL intent")))?;
    serde_json::to_vec(&(
        &record.owner,
        &record.endpoint,
        &record.endpoint_root,
        &binding.directory,
        binding.base_id,
        binding.namespace,
        binding.before_digest,
        binding.after_digest,
        &binding.owner,
        &binding.group,
    ))
    .map_err(io::Error::other)
}
fn directory_dacl_journal(
    config: &RootHandle,
) -> io::Result<std::collections::BTreeMap<Vec<u8>, DirectoryDaclJournalState>> {
    let mut states = std::collections::BTreeMap::<Vec<u8>, DirectoryDaclJournalState>::new();
    let file = match crate::local_fs::open_read_beneath(config, &config.path().join(INTENT_EVENTS))
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(states),
        Err(error) => return Err(error),
    };
    let mut reader = std::io::BufReader::new(file);
    loop {
        let line = read_intent_line(&mut reader)?;
        if line.is_empty() {
            break;
        }
        if !line.ends_with(b"\n") {
            return Err(io::Error::other(tr(
                "DACL-Ereignisjournal ist unvollständig",
                "DACL event journal is incomplete",
            )));
        }
        let IntentEvent::Record((phase, record)) = decode_intent_event(&line)? else {
            continue;
        };
        if record.directory_dacl.is_none() {
            continue;
        }
        validate_neighbor(&record, config.path())?;
        let key = directory_dacl_key(&record)?;
        let mut record = *record;
        if phase == "interrupted"
            && record
                .directory_dacl
                .as_ref()
                .is_some_and(|binding| binding.phase == DirectoryDaclIntentPhase::Prepared)
        {
            record.directory_dacl.as_mut().unwrap().phase = DirectoryDaclIntentPhase::Applying;
        }
        let report = record.directory_dacl.as_ref().unwrap().report();
        let state = states
            .entry(key)
            .or_insert_with(|| DirectoryDaclJournalState {
                record: record.clone(),
                report: Default::default(),
                closed: false,
            });
        state.report.merge(&report);
        if state.record.directory_dacl.as_ref().unwrap().phase == DirectoryDaclIntentPhase::Applied
        {
            record.directory_dacl.as_mut().unwrap().phase = DirectoryDaclIntentPhase::Applied;
        }
        if phase == "recovery_before"
            && record.directory_dacl.as_ref().unwrap().phase != DirectoryDaclIntentPhase::Applied
        {
            state.report.uncertain.clear();
        } else if phase == "recovery_after" {
            let mut applied = record.directory_dacl.as_ref().unwrap().clone();
            applied.phase = DirectoryDaclIntentPhase::Applied;
            state.report.merge(&applied.report());
        }
        state.closed = matches!(
            phase.as_str(),
            "finish" | "recovery_before" | "recovery_after"
        );
        state.record = record;
    }
    Ok(states)
}
fn apply_directory_dacl_journal(
    record: &mut NeighborRecord,
    states: &std::collections::BTreeMap<Vec<u8>, DirectoryDaclJournalState>,
) -> io::Result<()> {
    if record.directory_dacl.is_some() {
        if let Some(state) = states.get(&directory_dacl_key(record)?) {
            record.directory_dacl = state.record.directory_dacl.clone();
        }
    }
    Ok(())
}

/// Prüft nur lokale typisierte Belege; insbesondere ist Prepared auch ohne
/// Wirkungsbericht offen. Beschädigte oder unvollständige Ledger bleiben Fehler.
pub(crate) fn has_open_directory_dacl_intent_beneath(
    owner: &StagingOwner,
    config: &RootHandle,
) -> io::Result<bool> {
    if owner.queue.parent() != Some(config.path())
        || !config.is_current()?
        || !config.has_exclusive_namespace()?
    {
        return Err(io::Error::other(tr(
            "DACL-Owner und gehaltener Queueordner sind nicht sicher gebunden",
            "The DACL owner and the open queue folder are not securely bound",
        )));
    }
    #[cfg(unix)]
    let lock_open =
        crate::local_fs::open_read_beneath(config, &config.path().join(INTENT_EVENTS_LOCK));
    #[cfg(windows)]
    let lock_open = config.open_child_rdwr_nofollow(OsStr::new(INTENT_EVENTS_LOCK));
    let lock = match lock_open {
        Ok(file) => {
            crate::os_lock::lock_exclusive(&file)?;
            Some(file)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let states = directory_dacl_journal(config)?;
    let mut open = states
        .values()
        .any(|state| state.record.owner == *owner && !state.closed);
    for entry in crate::local_fs::list_beneath(config, config.path())? {
        if !entry.name.starts_with(".neighbor.doppeldecker-recovery-")
            || !entry.name.ends_with(".recovery.json")
        {
            continue;
        }
        let (record, _) = read_neighbor(config, &config.path().join(&entry.name))?;
        if record.owner != *owner || record.directory_dacl.is_none() {
            continue;
        }
        if lock.is_none() {
            return Err(io::Error::other(tr(
                "DACL-Index ohne Registrylock",
                "DACL index has no registry lock",
            )));
        }
        open |= !states
            .get(&directory_dacl_key(&record)?)
            .is_some_and(|state| state.closed);
    }
    if !config.is_current()? {
        return Err(io::Error::other(tr(
            "DACL-Queueordner änderte sich während der Prüfung",
            "The DACL queue folder changed during verification",
        )));
    }
    Ok(open)
}

/// Ausschließlich bewusst aufgerufener lesender Abschluss. Kein SET, Restore,
/// Retry oder Entfernen des entfernten Ordners wird hieraus abgeleitet.
#[cfg(test)]
pub(crate) fn finish_directory_dacl_recovery(
    owner: &StagingOwner,
    vfs: &dyn crate::Vfs,
    root: &Path,
    account: [u8; 32],
) -> io::Result<crate::directory_dacl::DirectoryDaclReport> {
    let config = RootHandle::open_nofollow(owner.queue.parent().ok_or_else(|| {
        io::Error::other(tr("Queue ohne Elternordner", "Queue has no parent folder"))
    })?)?;
    Ok(finish_directory_dacl_recovery_beneath(owner, vfs, root, account, &config)?.report)
}

pub(crate) struct DirectoryDaclAcknowledgement {
    pub(crate) report: crate::directory_dacl::DirectoryDaclReport,
    pub(crate) paths: Vec<String>,
}

pub(crate) fn finish_directory_dacl_recovery_beneath(
    owner: &StagingOwner,
    vfs: &dyn crate::Vfs,
    root: &Path,
    account: [u8; 32],
    config: &RootHandle,
) -> io::Result<DirectoryDaclAcknowledgement> {
    if owner.queue.parent() != Some(config.path()) {
        return Err(io::Error::other(tr(
            "DACL-Owner und gehaltener Queueordner unterscheiden sich",
            "The DACL owner and the open queue folder differ",
        )));
    }
    if !config.is_current()? || !config.has_exclusive_namespace()? {
        return Err(io::Error::other(tr(
            "DACL-Recoveryordner wurde ausgetauscht",
            "DACL recovery folder was replaced",
        )));
    }
    let _lock = lock_intent_events(config)?;
    repair_intent_tail(config)?;
    let states = directory_dacl_journal(config)?;
    let identity = vfs.root_identity(root)?;
    let endpoint = crate::EndpointBinding::remote(&identity, account)?;
    let mut report = crate::directory_dacl::DirectoryDaclReport::default();
    // Erst sämtliche offenen Objekte prüfen, dann die lokalen Belege schließen.
    let mut verified = Vec::new();
    for entry in crate::local_fs::list_beneath(config, config.path())? {
        if !entry.name.starts_with(".neighbor.doppeldecker-recovery-")
            || !entry.name.ends_with(".recovery.json")
        {
            continue;
        }
        let index = config.path().join(&entry.name);
        let (mut record, _) = read_neighbor(config, &index)?;
        if record.owner != *owner || record.directory_dacl.is_none() {
            continue;
        }
        apply_directory_dacl_journal(&mut record, &states)?;
        let binding = record.directory_dacl.as_ref().unwrap();
        let check = || -> io::Result<bool> {
            if writer_active(config, &index, &record)? {
                return Err(io::Error::other(tr(
                    "DACL-Intent besitzt noch einen aktiven Writer",
                    "The DACL intent still has an active writer",
                )));
            }
            if record.endpoint.as_ref() != Some(&endpoint)
                || record
                    .endpoint_root
                    .as_ref()
                    .is_none_or(|old| !same_recovery_root(old, &identity))
            {
                return Err(io::Error::other(tr(
                    "DACL-Recovery-Endpunkt oder Root änderte sich",
                    "DACL recovery endpoint or root changed",
                )));
            }
            // ID, Owner/Group und DACL müssen aus demselben gehaltenen
            // Directoryhandle stammen. Getrennte Stat-/Manifest-Reads erlauben
            // einen fremden Austausch und Rücktausch zwischen den Beobachtungen.
            let observed =
                vfs.directory_dacl_recovery_observation(&binding.directory, &identity)?;
            observed.context.validate()?;
            observed.dacl.validate()?;
            if observed.base_id != binding.base_id {
                return Err(io::Error::other(tr(
                    "DACL-Recovery-Basisidentität änderte sich",
                    "The identity of the DACL recovery base changed",
                )));
            }
            if observed.context.namespace != binding.namespace
                || observed.context.owner != binding.owner
                || observed.context.group != binding.group
            {
                return Err(io::Error::other(tr(
                    "DACL-Recovery-Owner oder Gruppe änderte sich",
                    "The DACL recovery owner or group changed",
                )));
            }
            let digest = crate::directory_dacl::dacl_digest(&observed.dacl)?;
            let after = digest == binding.after_digest;
            if digest != binding.before_digest && !after {
                return Err(io::Error::other(
                    tr("DACL-Recovery beobachtet einen dritten DACL-Wert", "DACL recovery found a DACL that matches neither the original nor the intended value"),
                ));
            }
            if binding.phase == DirectoryDaclIntentPhase::Prepared && after {
                return Err(io::Error::other(tr(
                    "Prepared-DACL entspricht nicht mehr dem Vorzustand",
                    "The prepared DACL no longer matches the original value",
                )));
            }
            if vfs.root_identity(root)? != identity {
                return Err(io::Error::other(tr(
                    "DACL-Recovery-Bindung änderte sich beim Readback",
                    "DACL recovery binding changed during readback",
                )));
            }
            Ok(after)
        };
        let after = check().map_err(|error| {
            crate::error::with_recovery_paths(
                crate::coded_error(
                    io::ErrorKind::WouldBlock,
                    crate::ErrorCode::OutcomeUnclear,
                    error.to_string(),
                ),
                &[
                    binding.directory.to_string_lossy().into_owned(),
                    index.to_string_lossy().into_owned(),
                ],
            )
        })?;
        verified.push((index, record, after));
    }
    for (key, state) in &states {
        if state.record.owner == *owner
            && !state.closed
            && !verified.iter().any(|(_, record, _)| {
                directory_dacl_key(record)
                    .as_ref()
                    .is_ok_and(|candidate| candidate == key)
            })
        {
            return Err(crate::error::with_recovery_paths(crate::coded_error(io::ErrorKind::WouldBlock, crate::ErrorCode::OutcomeUnclear,
                tr("Offener DACL-WAL-Beleg besitzt keinen prüfbaren Recoveryindex und keine prüfbare Writerlease", "An open DACL write-ahead log record has no verifiable recovery index or writer lease")), &[state.record.target.to_string_lossy().into_owned()]));
        }
    }
    let mut paths = Vec::new();
    for (index, record, after) in verified {
        append_intent_event_locked(
            config,
            &record,
            if after {
                "recovery_after"
            } else {
                "recovery_before"
            },
        )?;
        let binding = record.directory_dacl.as_ref().unwrap();
        if after || binding.phase == DirectoryDaclIntentPhase::Applied {
            let mut applied = binding.clone();
            applied.phase = DirectoryDaclIntentPhase::Applied;
            report.merge(&applied.report());
        }
        paths.push(record.target.to_string_lossy().into_owned());
        paths.push(index.to_string_lossy().into_owned());
        remove_directory_dacl_index(config, &index)?;
    }
    // Ein fehlgeschlagener Queuewrite darf beim wiederholten bewussten
    // Abschluss keinen schon dauerhaft gespeicherten Ergebnisbeleg verlieren.
    for state in directory_dacl_journal(config)?
        .values()
        .filter(|state| state.record.owner == *owner)
    {
        report.merge(&state.report);
        if state.closed {
            paths.push(state.record.target.to_string_lossy().into_owned());
        }
    }
    paths.sort();
    paths.dedup();
    Ok(DirectoryDaclAcknowledgement { report, paths })
}
pub(crate) fn same_recovery_root(left: &crate::RootIdentity, right: &crate::RootIdentity) -> bool {
    match (left, right) {
        (crate::RootIdentity::Smb(left), crate::RootIdentity::Smb(right)) => {
            left.server == right.server
                && left.virtual_root == right.virtual_root
                && left.root_file_id == right.root_file_id
        }
        _ => false,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum NamedStreamIntentPhase {
    Prepared,
    Committing,
    Committed,
    Removing,
    Removed,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct NamedStreamIntentBinding {
    pub(crate) base_directory: PathBuf,
    pub(crate) temporary_name: Option<Vec<u8>>,
    pub(crate) final_name: Vec<u8>,
    pub(crate) effect: crate::directory_streams::DirectoryStreamEffect,
    pub(crate) phase: NamedStreamIntentPhase,
}
impl NamedStreamIntentBinding {
    fn validate(&self) -> io::Result<()> {
        use NamedStreamIntentPhase::*;
        self.effect.validate()?;
        crate::metadata::validate_named_stream_name(&self.final_name)?;
        if let Some(name) = &self.temporary_name {
            crate::metadata::validate_named_stream_name(name)?;
        }
        let remove = matches!(
            self.effect,
            crate::directory_streams::DirectoryStreamEffect::Remove { .. }
        );
        if !self.base_directory.is_absolute()
            || self.base_directory.components().any(|part| {
                !matches!(
                    part,
                    std::path::Component::RootDir | std::path::Component::Normal(_)
                )
            })
            || self.effect.name() != self.final_name
            || self.temporary_name.as_ref() == Some(&self.final_name)
            || (remove && self.temporary_name.is_some())
            || (!remove && self.temporary_name.is_none())
            || (remove && matches!(self.phase, Committing | Committed))
            || (!remove && matches!(self.phase, Removing | Removed))
        {
            return Err(io::Error::other(tr(
                "Ungültige Verzeichnisstream-Intentbindung",
                "Invalid directory stream intent binding",
            )));
        }
        Ok(())
    }
    fn objects(&self) -> Vec<StagingObject> {
        use NamedStreamIntentPhase::*;
        let mut names = Vec::new();
        if matches!(self.phase, Prepared | Committing | Committed) {
            names.extend(self.temporary_name.iter().cloned());
        }
        if matches!(self.phase, Committing | Committed | Removing | Removed)
            || self.temporary_name.is_none()
        {
            names.push(self.final_name.clone());
        }
        names
            .into_iter()
            .map(|name| StagingObject::NamedStream {
                base_directory: self.base_directory.clone(),
                name,
            })
            .collect()
    }
    fn report(&self) -> crate::directory_streams::DirectoryStreamReport {
        use NamedStreamIntentPhase::*;
        let outcome = crate::directory_streams::DirectoryStreamOutcome {
            directory: self.base_directory.to_string_lossy().into_owned(),
            effect: self.effect.clone(),
        };
        let mut report = crate::directory_streams::DirectoryStreamReport::default();
        match self.phase {
            Committed | Removed => report.completed.push(outcome),
            Committing | Removing => report.uncertain.push(outcome),
            Prepared => {}
        }
        report
    }
}

/// Ein Streamlocator darf niemals als gewöhnlicher Pfad gestattet oder gelöscht
/// werden. Seine Abwesenheit verlangt die vollständig beobachtete Streammenge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum StagingObject {
    Path(PathBuf),
    DirectoryDacl(PathBuf),
    NamedStream {
        base_directory: PathBuf,
        name: Vec<u8>,
    },
}
impl StagingObject {
    pub(crate) fn base_path(&self) -> &Path {
        match self {
            Self::Path(path) | Self::DirectoryDacl(path) => path,
            Self::NamedStream { base_directory, .. } => base_directory,
        }
    }
    pub(crate) fn recovery_hint(&self) -> String {
        match self {
            Self::Path(path) => path.to_string_lossy().into_owned(),
            Self::DirectoryDacl(path) => format!(
                "{} [{}]",
                path.display(),
                tr("Verzeichnis-DACL", "directory DACL"),
            ),
            Self::NamedStream {
                base_directory,
                name,
            } => format!(
                "{} [{} {:?}]",
                base_directory.display(),
                tr("Datenstrom", "data stream"),
                String::from_utf8_lossy(name),
            ),
        }
    }
    pub(crate) fn with_base_path(&self, path: PathBuf) -> Self {
        match self {
            Self::Path(_) => Self::Path(path),
            Self::DirectoryDacl(_) => Self::DirectoryDacl(path),
            Self::NamedStream { name, .. } => Self::NamedStream {
                base_directory: path,
                name: name.clone(),
            },
        }
    }
    pub(crate) fn is_absent(&self, vfs: &dyn crate::Vfs) -> io::Result<bool> {
        match self {
            Self::DirectoryDacl(_) => Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                tr(
                    "Verzeichnis-DACL benötigt bewussten frischen Recoveryabschluss",
                    "Directory DACL recovery must be deliberately finalized again",
                ),
            )),
            Self::Path(path) => match vfs.stat(path) {
                Ok(_) => Ok(false),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(true),
                Err(error) => Err(error),
            },
            Self::NamedStream {
                base_directory,
                name,
            } => {
                match vfs.stat(base_directory) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
                    Err(error) => return Err(error),
                    Ok(entry) if entry.is_dir && !entry.is_symlink && !entry.is_file => {}
                    Ok(_) => {
                        return Err(io::Error::other(tr(
                            "Verzeichnisstream-Basis ist kein echter Ordner",
                            "The directory stream base is not a real folder",
                        )))
                    }
                }
                let manifest = vfs.metadata_manifest(base_directory)?;
                manifest.validate()?;
                let streams = manifest.named_streams.ok_or_else(|| {
                    io::Error::other(tr(
                        "Verzeichnisstreammenge wurde nicht vollständig beobachtet",
                        "The full set of directory streams could not be verified",
                    ))
                })?;
                let name = std::str::from_utf8(name).map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        tr(
                            "Streamlocator besitzt kein UTF-8",
                            "The stream locator is not valid UTF-8",
                        ),
                    )
                })?;
                let key = crate::smb::named_stream_lookup_key(name);
                Ok(!streams.iter().any(|stream| {
                    std::str::from_utf8(&stream.name)
                        .is_ok_and(|name| crate::smb::named_stream_lookup_key(name) == key)
                }))
            }
        }
    }
}

fn encode_neighbor_record(record: &NeighborRecord) -> io::Result<Vec<u8>> {
    let data = serde_json::to_vec(record).map_err(io::Error::other)?;
    if data.len() > 64 * 1024 {
        return Err(io::Error::other(tr(
            "Temp-Recoveryindex überschreitet Größenlimit",
            "The temporary file recovery index exceeds the size limit",
        )));
    }
    Ok(data)
}

/// Dauerhafte Beobachtungsbindung, kein Permit und kein Löschbeleg. Der STOU-Name
/// bleibt bis zu seiner bestätigten Antwort ausdrücklich unbekannt.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct FtpsIntentBinding {
    pub(crate) roots: Vec<crate::remote::FtpsRootIdentity>,
    pub(crate) account_digest: [u8; 32],
    pub(crate) phase: String,
    pub(crate) stou_name_unknown: bool,
    pub(crate) paths: Vec<PathBuf>,
}

fn validate_ftps_intent(binding: &FtpsIntentBinding, target: &Path) -> io::Result<()> {
    if !(1..=2).contains(&binding.roots.len())
        || binding.account_digest == [0; 32]
        || binding.account_digest == *blake3::hash(&[]).as_bytes()
        || !matches!(
            binding.phase.as_str(),
            "mkdir" | "probe" | "stou" | "rename" | "delete"
        )
        || (binding.stou_name_unknown && binding.phase != "stou")
        || binding.paths.is_empty()
        || binding.paths.len() > 16
    {
        return Err(io::Error::other(tr(
            "Ungültige FTPS-Intentbindung",
            "Invalid FTPS intent binding",
        )));
    }
    for root in &binding.roots {
        root.validate()?;
        if root.server != binding.roots[0].server
            || root.session_generation != binding.roots[0].session_generation
        {
            return Err(io::Error::other(tr(
                "FTPS-Intent vermischt Sitzungen",
                "The FTPS intent combines different sessions",
            )));
        }
    }
    for path in std::iter::once(target).chain(binding.paths.iter().map(PathBuf::as_path)) {
        if !path.is_absolute()
            || path
                .to_str()
                .is_none_or(|value| value.len() > 4096 || value.chars().any(char::is_control))
            || path.components().any(|component| {
                !matches!(
                    component,
                    std::path::Component::RootDir | std::path::Component::Normal(_)
                )
            })
            || !binding.roots.iter().any(|root| {
                let scope = Path::new(&root.server.canonical_root)
                    .join(root.virtual_root.trim_start_matches('/'));
                path.starts_with(scope)
            })
        {
            return Err(io::Error::other(tr(
                "FTPS-Intentpfad verlässt die gebundenen Roots",
                "FTPS intent path is outside the bound roots",
            )));
        }
    }
    Ok(())
}

/// Ein Remote-Intent ist nur ein dauerhafter Prüfhinweis. Weder Servertoken noch
/// Secrets werden gespeichert; nach einem Absturz entsteht daraus kein Löschrecht.
pub(crate) struct RemoteTempIntent {
    config: RootHandle,
    index: PathBuf,
    record: Mutex<NeighborRecord>,
    _lease: File,
}

impl RemoteTempIntent {
    /// Offene Zyklen binden ursprüngliche Namen und Zwischenname. Erfolg schließt
    /// die Intents; nach manueller Prüfung bleibt der konkrete Zwischenname gesperrt.
    pub(crate) fn rename_cycle_pending(&self) -> io::Result<()> {
        {
            let mut record = self.record.lock().map_err(|_| {
                io::Error::other(tr("Rename-Intent gesperrt", "Rename intent is locked"))
            })?;
            if record.version != 3
                || record.endpoint.is_none()
                || record.ftps.is_some()
                || record.named_stream.is_some()
                || record.directory_dacl.is_some()
            {
                return Err(io::Error::other(tr(
                    "Namenstausch benötigt einen gebundenen Remote-Intent",
                    "Exchanging names requires a bound remote intent",
                )));
            }
            record.candidate = None;
        }
        self.save()
    }
    #[cfg(test)]
    pub(crate) fn create(
        owner: &StagingOwner,
        target: &Path,
        candidate: &Path,
    ) -> io::Result<Self> {
        Self::create_record(owner, target, Some(candidate), None, None, None, None, None)
    }

    pub(crate) fn create_bound_with_root(
        owner: &StagingOwner,
        target: &Path,
        candidate: &Path,
        identity: &crate::RootIdentity,
        account: [u8; 32],
    ) -> io::Result<Self> {
        let endpoint = crate::EndpointBinding::remote(identity, account)?;
        Self::create_record(
            owner,
            target,
            Some(candidate),
            None,
            None,
            Some(endpoint),
            Some(identity.clone()),
            None,
        )
    }

    /// Nach dem nächsten Rename kann der Tempname fehlen, obwohl sein endgültiger
    /// Metadatenabschluss unklar blieb. Der bestehende V3-Intent ohne Kandidaten
    /// bindet dann das Ziel als unbekannte Wirkung; reine Temp-Abwesenheit reicht
    /// für einen neuen Lauf nicht mehr. Erst nach dauerhaftem Save darf Rename starten.
    pub(crate) fn smb_commit_pending(&self) -> io::Result<()> {
        {
            let mut record = self.record.lock().map_err(|_| {
                io::Error::other(tr("Remote-Intent gesperrt", "Remote intent is locked"))
            })?;
            if record.version != 3
                || !matches!(record.endpoint, Some(crate::EndpointBinding::Smb(_)))
            {
                return Err(io::Error::other(tr(
                    "Sparse-Commit benötigt einen gebundenen SMB-Tempintent",
                    "Sparse commit requires a bound SMB temporary file intent",
                )));
            }
            record.candidate = None;
        }
        self.save()
    }

    /// Nur nach serverseitig garantiert abgelehntem No-Replace. Der Aufrufer
    /// hält weiterhin genau den eigenen Temp; eine verlorene Antwort reicht nicht.
    pub(crate) fn smb_commit_rejected(&self, candidate: &Path) -> io::Result<()> {
        {
            let mut record = self.record.lock().map_err(|_| {
                io::Error::other(tr("Remote-Intent gesperrt", "Remote intent is locked"))
            })?;
            if record.version != 3
                || !matches!(record.endpoint, Some(crate::EndpointBinding::Smb(_)))
                || record.candidate.is_some()
                || candidate.parent() != record.target.parent()
                || candidate == record.target
            {
                return Err(io::Error::other(tr(
                    "Abgelehnter SMB-Commit besitzt keinen passenden Tempintent",
                    "The rejected SMB commit has no matching temporary file intent",
                )));
            }
            record.candidate = Some(candidate.to_path_buf());
        }
        self.save()
    }

    pub(crate) fn create_named_stream_with_root(
        owner: &StagingOwner,
        binding: NamedStreamIntentBinding,
        identity: &crate::RootIdentity,
        account: [u8; 32],
    ) -> io::Result<Self> {
        binding.validate()?;
        if !matches!(identity, crate::RootIdentity::Smb(_)) {
            return Err(io::Error::other(tr(
                "Verzeichnisstream-Intent benötigt SMB",
                "Directory stream intent requires SMB",
            )));
        }
        if let crate::RootIdentity::Smb(root) = identity {
            root.validate()?;
            if !binding.base_directory.starts_with(&root.virtual_root) {
                return Err(io::Error::other(tr(
                    "Verzeichnisstream-Basis verlässt den gewählten Root",
                    "Directory stream base is outside the selected root",
                )));
            }
        }
        let endpoint = crate::EndpointBinding::remote(identity, account)?;
        let target = binding.base_directory.clone();
        Self::create_record(
            owner,
            &target,
            None,
            None,
            None,
            Some(endpoint),
            Some(identity.clone()),
            Some(binding),
        )
    }

    pub(crate) fn named_stream_phase(&self, phase: NamedStreamIntentPhase) -> io::Result<()> {
        {
            let mut record = self.record.lock().map_err(|_| {
                io::Error::other(tr("Remote-Intent gesperrt", "Remote intent is locked"))
            })?;
            let mut binding = record.named_stream.clone().ok_or_else(|| {
                io::Error::other(tr(
                    "Kein Verzeichnisstream-Intent",
                    "No directory stream intent",
                ))
            })?;
            use NamedStreamIntentPhase::*;
            if !matches!(
                (binding.phase, phase),
                (Prepared, Committing | Removing) | (Committing, Committed) | (Removing, Removed)
            ) && binding.phase != phase
            {
                return Err(io::Error::other(tr(
                    "Ungültiger Verzeichnisstream-Phasenwechsel",
                    "Invalid directory stream phase transition",
                )));
            }
            binding.phase = phase;
            binding.validate()?;
            record.named_stream = Some(binding);
        }
        self.save()
    }

    #[allow(clippy::too_many_arguments)]
    fn create_record(
        owner: &StagingOwner,
        target: &Path,
        candidate: Option<&Path>,
        ftps: Option<FtpsIntentBinding>,
        held_config: Option<&RootHandle>,
        endpoint: Option<crate::EndpointBinding>,
        endpoint_root: Option<crate::RootIdentity>,
        named_stream: Option<NamedStreamIntentBinding>,
    ) -> io::Result<Self> {
        let parent = owner.queue.parent().ok_or_else(|| {
            io::Error::other(tr("Queue ohne Elternordner", "Queue has no parent folder"))
        })?;
        let config = match held_config {
            Some(config) if config.path() == parent => config.clone(),
            Some(_) => {
                return Err(io::Error::other(tr(
                    "FTPS-Intent und Queueordner unterscheiden sich",
                    "FTPS intent and queue folder differ",
                )))
            }
            None => RootHandle::open_nofollow(parent)?,
        };
        if !config.is_current()?
            || !config.has_exclusive_namespace()?
            || candidate.is_some_and(|candidate| {
                remote_intent_parent(candidate).is_none()
                    || remote_intent_parent(candidate) != remote_intent_parent(target)
            })
        {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, tr("Remote-Tempintent benötigt einen privaten gehaltenen Queueordner und genau einen Zielordner", "Remote temporary file intent requires an open private queue folder and exactly one destination folder")));
        }
        // Kein neuer Owner darf zwischen Tailprüfung und Startevent in einen
        // Reparatursnapshot eines älteren Teilwrites geraten.
        let _lock = lock_intent_events(&config)?;
        repair_intent_tail(&config)?;
        #[cfg(test)]
        after_initial_intent_registry_check();
        let mut index =
            crate::atomic_file::sibling_candidate(&config.path().join("neighbor"), "recovery")?
                .into_os_string();
        index.push(".recovery.json");
        let index = PathBuf::from(index);
        let record = NeighborRecord {
            version: if named_stream.is_some() {
                4
            } else if endpoint.is_some() {
                3
            } else if ftps.is_some() {
                2
            } else {
                1
            },
            owner: owner.clone(),
            target: target.to_path_buf(),
            candidate: candidate.map(Path::to_path_buf),
            remote: true,
            stage_guard: false,
            ftps,
            endpoint,
            endpoint_root,
            named_stream,
            directory_dacl: None,
        };
        let vfs = crate::LocalVfs::rooted(config.path())?;
        if crate::Vfs::anchored_identity(&vfs) != Some(config.identity()) {
            return Err(io::Error::other(tr(
                "Remote-Intentordner wurde ausgetauscht",
                "Remote intent folder was replaced",
            )));
        }
        let lease_path = intent_lease_path(&index);
        let lease = config.open_private_file_excl(lease_path.file_name().unwrap())?;
        crate::os_lock::lock_exclusive(&lease)?;
        lease.sync_all()?;
        crate::atomic_write::atomic_write_vfs_with_mode(
            &vfs,
            &index,
            &encode_neighbor_record(&record)?,
            ".remote-intent-",
            crate::atomic_write::AtomicWriteMode::Create,
            Some(0o600),
        )?;
        append_intent_event_locked(&config, &record, "start")?;
        Ok(Self {
            config,
            index,
            record: Mutex::new(record),
            _lease: lease,
        })
    }

    pub(crate) fn create_ftps(
        owner: &StagingOwner,
        config: &RootHandle,
        target: &Path,
        binding: FtpsIntentBinding,
    ) -> io::Result<Self> {
        validate_ftps_intent(&binding, target)?;
        Self::create_record(
            owner,
            target,
            None,
            Some(binding),
            Some(config),
            None,
            None,
            None,
        )
    }

    pub(crate) fn ftps_stou_pending(&self) -> io::Result<()> {
        self.update_ftps(|binding| {
            binding.phase = "stou".into();
            binding.stou_name_unknown = true;
        })
    }

    pub(crate) fn ftps_stou_name(&self, path: &Path) -> io::Result<()> {
        self.update_ftps(|binding| {
            binding.stou_name_unknown = false;
            if !binding.paths.contains(&path.to_path_buf()) {
                binding.paths.push(path.to_path_buf());
            }
        })
    }

    fn update_ftps(&self, update: impl FnOnce(&mut FtpsIntentBinding)) -> io::Result<()> {
        {
            let mut record = self.record.lock().map_err(|_| {
                io::Error::other(tr("Remote-Intent gesperrt", "Remote intent is locked"))
            })?;
            let target = record.target.clone();
            let mut binding = record
                .ftps
                .clone()
                .ok_or_else(|| io::Error::other(tr("Kein FTPS-Intent", "No FTPS intent")))?;
            update(&mut binding);
            validate_ftps_intent(&binding, &target)?;
            record.ftps = Some(binding);
        }
        self.save()
    }

    fn save(&self) -> io::Result<()> {
        if !self.config.is_current()? || !self.config.has_exclusive_namespace()? {
            return Err(io::Error::other(tr(
                "Remote-Intentordner wurde ausgetauscht",
                "Remote intent folder was replaced",
            )));
        }
        let vfs = crate::LocalVfs::rooted(self.config.path())?;
        if crate::Vfs::anchored_identity(&vfs) != Some(self.config.identity()) {
            return Err(io::Error::other(tr(
                "Remote-Intentordner wurde ausgetauscht",
                "Remote intent folder was replaced",
            )));
        }
        let record = self.record.lock().map_err(|_| {
            io::Error::other(tr("Remote-Intent gesperrt", "Remote intent is locked"))
        })?;
        let _lock = lock_intent_events(&self.config)?;
        append_intent_event_locked(&self.config, &record, "update")?;
        crate::atomic_write::atomic_write_vfs_with_mode(
            &vfs,
            &self.index,
            &encode_neighbor_record(&record)?,
            ".remote-intent-",
            crate::atomic_write::AtomicWriteMode::Replace,
            Some(0o600),
        )
    }

    pub(crate) fn finish(&self) -> io::Result<()> {
        if !self.config.is_current()? || !self.config.has_exclusive_namespace()? {
            return Err(io::Error::other(tr(
                "Remote-Intentordner wurde ausgetauscht",
                "Remote intent folder was replaced",
            )));
        }
        let record = self.record.lock().map_err(|_| {
            io::Error::other(tr("Remote-Intent gesperrt", "Remote intent is locked"))
        })?;
        let _lock = lock_intent_events(&self.config)?;
        append_intent_event_locked(&self.config, &record, "finish")?;
        crate::local_fs::remove_file_beneath(&self.config, &self.index)?;
        crate::local_fs::remove_file_beneath(&self.config, &intent_lease_path(&self.index))?;
        crate::local_fs::accept_windows_dir_sync_gap(crate::local_fs::sync_dir_beneath(
            &self.config,
            self.config.path(),
        ))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.index
    }

    pub(crate) fn ftps_recovery(&self) -> (Vec<String>, bool) {
        let mut paths = vec![self.index.to_string_lossy().into_owned()];
        let mut unknown = false;
        if let Ok(record) = self.record.lock() {
            paths.push(record.target.to_string_lossy().into_owned());
            if let Some(binding) = &record.ftps {
                unknown = binding.stou_name_unknown;
                paths.extend(
                    binding
                        .paths
                        .iter()
                        .map(|path| path.to_string_lossy().into_owned()),
                );
                if unknown {
                    if let Some(parent) = record.target.parent() {
                        paths.push(parent.to_string_lossy().into_owned());
                    }
                }
            }
        }
        paths.sort();
        paths.dedup();
        (paths, unknown)
    }
}

/// Eine manuelle Prüfung beendet die Queue-Recovery, beweist aber keine
/// Abwesenheit des Zwischennamens. Der Registrybeleg bleibt deshalb auf genau
/// diesen Pfad gebunden, bis ein späterer rein lesender Check ihn nicht mehr findet.
pub(crate) fn acknowledge_rename_cycle_intents_after_review(
    owner: &StagingOwner,
    config: &RootHandle,
    candidate: &Path,
) -> io::Result<()> {
    if owner.queue.parent() != Some(config.path())
        || !config.is_current()?
        || !config.has_exclusive_namespace()?
    {
        return Err(io::Error::other(tr(
            "Namenstausch-Recoveryordner ist nicht privat gebunden",
            "The name exchange recovery folder is not privately bound",
        )));
    }
    let _lock = lock_intent_events(config)?;
    repair_intent_tail(config)?;
    let mut verified = Vec::new();
    for entry in crate::local_fs::list_beneath(config, config.path())? {
        if !entry.name.starts_with(".neighbor.doppeldecker-recovery-")
            || !entry.name.ends_with(".recovery.json")
        {
            continue;
        }
        let index = config.path().join(&entry.name);
        let (mut record, _) = read_neighbor(config, &index)?;
        if record.owner != *owner {
            continue;
        }
        if record.version != 3
            || !record.remote
            || record.endpoint.is_none()
            || record.ftps.is_some()
            || record.named_stream.is_some()
            || record.directory_dacl.is_some()
            || candidate.parent() != record.target.parent()
        {
            return Err(io::Error::other(tr(
                "Namenstausch enthält einen anderen Intentvertrag",
                "The name exchange has a different intent contract",
            )));
        }
        if writer_active(config, &index, &record)? {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                tr(
                    "Der Namenstausch läuft noch",
                    "The name exchange is still in progress",
                ),
            ));
        }
        record.candidate = Some(candidate.to_path_buf());
        validate_neighbor(&record, config.path())?;
        verified.push((index, record));
    }
    let vfs = crate::LocalVfs::rooted(config.path())?;
    for (index, record) in verified {
        append_intent_event_locked(config, &record, "update")?;
        crate::atomic_write::atomic_write_vfs_with_mode(
            &vfs,
            &index,
            &encode_neighbor_record(&record)?,
            ".remote-intent-",
            crate::atomic_write::AtomicWriteMode::Replace,
            Some(0o600),
        )?;
    }
    Ok(())
}

impl NeighborStaging {
    pub(crate) fn create(
        owner: &StagingOwner,
        target: &Path,
        root: Option<&RootHandle>,
    ) -> io::Result<Option<Self>> {
        let parent_path = target.parent().ok_or_else(|| {
            io::Error::other(tr(
                "Tempziel ohne Elternordner",
                "Temporary destination has no parent folder",
            ))
        })?;
        let parent = match root {
            Some(root) => RootHandle::open_beneath(root, parent_path)?,
            None => RootHandle::open_nofollow(parent_path)?,
        };
        let config = RootHandle::open_nofollow(owner.queue.parent().ok_or_else(|| {
            io::Error::other(tr("Queue ohne Elternordner", "Queue has no parent folder"))
        })?)?;
        if !config.has_exclusive_namespace()? {
            return Ok(None);
        }
        // Kein neuer Owner darf zwischen Tailprüfung und Startevent in einen
        // Reparatursnapshot eines älteren Teilwrites geraten.
        let _lock = lock_intent_events(&config)?;
        repair_intent_tail(&config)?;
        #[cfg(test)]
        after_initial_intent_registry_check();
        let candidate =
            crate::atomic_file::sibling_candidate(&config.path().join("neighbor"), "recovery")?;
        let mut name = candidate.into_os_string();
        name.push(".recovery.json");
        let index = PathBuf::from(name);
        let record = NeighborRecord {
            version: 1,
            owner: owner.clone(),
            target: target.to_path_buf(),
            candidate: None,
            remote: false,
            stage_guard: false,
            ftps: None,
            endpoint: None,
            endpoint_root: None,
            named_stream: None,
            directory_dacl: None,
        };
        let lease =
            config.open_private_file_excl(intent_lease_path(&index).file_name().unwrap())?;
        crate::os_lock::lock_exclusive(&lease)?;
        let value = Self {
            config,
            parent,
            index,
            record: Mutex::new(record),
            _lease: lease,
        };
        {
            let record = value.record.lock().map_err(|_| {
                io::Error::other(tr(
                    "Temp-Recovery gesperrt",
                    "Temporary file recovery is locked",
                ))
            })?;
            value.save_locked(crate::atomic_write::AtomicWriteMode::Create, &record)?;
        }
        Ok(Some(value))
    }

    fn save(&self, mode: crate::atomic_write::AtomicWriteMode) -> io::Result<()> {
        let record = self.record.lock().map_err(|_| {
            io::Error::other(tr(
                "Temp-Recovery gesperrt",
                "Temporary file recovery is locked",
            ))
        })?;
        let _lock = lock_intent_events(&self.config)?;
        repair_intent_tail(&self.config)?;
        self.save_locked(mode, &record)
    }

    fn save_locked(
        &self,
        mode: crate::atomic_write::AtomicWriteMode,
        record: &NeighborRecord,
    ) -> io::Result<()> {
        if !self.config.is_current()? || !self.config.has_exclusive_namespace()? {
            return Err(io::Error::other(tr(
                "Temp-Recoveryordner wurde ausgetauscht",
                "Temporary file recovery folder was replaced",
            )));
        }
        let data = encode_neighbor_record(record)?;
        let vfs = crate::LocalVfs::rooted(self.config.path())?;
        if crate::Vfs::anchored_identity(&vfs) != Some(self.config.identity()) {
            return Err(io::Error::other(tr(
                "Temp-Recoveryordner wurde vor dem Journalschreiben ausgetauscht",
                "Temporary file recovery folder was replaced before writing the journal",
            )));
        }
        crate::atomic_write::atomic_write_vfs_with_mode(
            &vfs,
            &self.index,
            &data,
            ".neighbor-index-",
            mode,
            Some(0o600),
        )?;
        append_intent_event_locked(&self.config, record, "neighbor")
    }

    pub(crate) fn candidate(&self, path: &Path) -> io::Result<()> {
        self.verify_parent()?;
        self.record
            .lock()
            .map_err(|_| {
                io::Error::other(tr(
                    "Temp-Recovery gesperrt",
                    "Temporary file recovery is locked",
                ))
            })?
            .candidate = Some(path.to_path_buf());
        self.save(crate::atomic_write::AtomicWriteMode::Replace)
    }

    fn stage_candidate(&self, path: &Path) -> io::Result<()> {
        self.verify_parent()?;
        {
            let mut record = self.record.lock().map_err(|_| {
                io::Error::other(tr(
                    "Temp-Recovery gesperrt",
                    "Temporary file recovery is locked",
                ))
            })?;
            record.stage_guard = true;
            record.candidate = Some(path.to_path_buf());
        }
        self.save(crate::atomic_write::AtomicWriteMode::Replace)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.index
    }

    fn verify_parent(&self) -> io::Result<()> {
        if !self.parent.is_current()? {
            return Err(crate::real_mode::plan_drift(tr(
                "Ziel-Elternordner des Nachbartemps wurde ausgetauscht",
                "The destination parent folder for the adjacent temporary file was replaced",
            )));
        }
        Ok(())
    }

    pub(crate) fn finish(&self) -> io::Result<()> {
        self.verify_parent()?;
        let record = self.record.lock().map_err(|_| {
            io::Error::other(tr(
                "Temp-Recovery gesperrt",
                "Temporary file recovery is locked",
            ))
        })?;
        if let Some(candidate) = &record.candidate {
            for path in [candidate.to_path_buf(), apple_double(candidate)] {
                match crate::local_fs::stat_beneath(&self.parent, &path) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Ok(_) => {
                        return Err(crate::error::with_recovery_paths(
                            io::Error::other(tr(
                                "Tempbestand blieb zur manuellen Prüfung erhalten",
                                "Temporary files were kept for manual inspection",
                            )),
                            &[path.to_string_lossy().into_owned()],
                        ))
                    }
                    Err(error) => return Err(error),
                }
            }
        }
        if !self.config.is_current()? || !self.config.has_exclusive_namespace()? {
            return Err(io::Error::other(tr(
                "Temp-Recoveryordner wurde ausgetauscht",
                "Temporary file recovery folder was replaced",
            )));
        }
        let _lock = lock_intent_events(&self.config)?;
        append_intent_event_locked(&self.config, &record, "finish")?;
        crate::local_fs::remove_file_beneath(&self.config, &self.index)?;
        crate::local_fs::remove_file_beneath(&self.config, &intent_lease_path(&self.index))?;
        crate::local_fs::accept_windows_dir_sync_gap(crate::local_fs::sync_dir_beneath(
            &self.config,
            self.config.path(),
        ))
    }
}

fn apple_double(path: &Path) -> PathBuf {
    let mut name = std::ffi::OsString::from("._");
    name.push(path.file_name().unwrap_or_default());
    path.with_file_name(name)
}

pub(crate) struct LocalStaging {
    anchor: RootHandle,
    outer: Option<RootHandle>,
    lease: File,
    registry: Option<(RootHandle, PathBuf)>,
    creation_guard: Option<NeighborStaging>,
    finished: std::sync::atomic::AtomicBool,
    pub(crate) parent: RootHandle,
    pub(crate) directory: RootHandle,
    inheritance: Inheritance,
    journal: Mutex<Journal>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Inheritance {
    uid: u32,
    mode: u32,
    gid: u32,
    acl: Option<Acl>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Journal {
    version: u32,
    process: u32,
    parent: PathBuf,
    parent_identity: crate::vfs::LocalRootIdentity,
    staging_identity: crate::vfs::LocalRootIdentity,
    anchor_identity: crate::vfs::LocalRootIdentity,
    owner: Option<StagingOwner>,
    actions: Vec<Action>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Action {
    phase: String,
    from: PathBuf,
    to: Option<PathBuf>,
    from_identity: Option<(u64, u64)>,
    to_identity: Option<(u64, u64)>,
}

// Vor der Rückgabe eines Scope können Lease- oder Journalanlage scheitern. Der
// private Ordner existiert dann schon; sein Prüfpfad muss auch strukturiert erhalten
// bleiben, ohne einen neuen pfadbasierten Aufräumweg zu eröffnen.
fn prepare_with_recovery<T>(path: &Path, prepare: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    prepare().map_err(|error| {
        crate::error::with_recovery_paths(error, &[path.to_string_lossy().into_owned()])
    })
}

impl LocalStaging {
    pub(crate) fn create(
        root: Option<&RootHandle>,
        parent_root: Option<&RootHandle>,
        target: &Path,
        sandbox: Option<&Path>,
        owner: Option<&StagingOwner>,
        inherited_anchor: Option<&RootHandle>,
    ) -> io::Result<Option<Self>> {
        // Aktive SELinux-Policies brauchen einen eigenen belegten Kontextadapter.
        #[cfg(target_os = "linux")]
        if std::fs::read("/sys/fs/selinux/enforce").is_ok() {
            return Ok(None);
        }
        let parent_path = target.parent().ok_or_else(|| {
            io::Error::other(tr(
                "Ziel ohne Elternordner",
                "Destination has no parent folder",
            ))
        })?;
        let outer = match root {
            Some(root) => Some(root.clone()),
            None => sandbox.map(RootHandle::open_nofollow).transpose()?,
        };
        let parent = match parent_root.or(outer.as_ref()) {
            Some(root) => RootHandle::open_beneath(root, parent_path)?,
            None => RootHandle::open_nofollow(parent_path)?,
        };
        // Ein Pane-Root kann enger als die Test-Sandbox sein. Sein gehaltener
        // Deskriptor darf dann nicht den darüberliegenden Sandboxroot öffnen;
        // das Staging bleibt stattdessen innerhalb beider Grenzen.
        let bounded_sandbox = sandbox.map(|sandbox| match root {
            Some(root) if root.path().starts_with(sandbox) => root.path(),
            _ => sandbox,
        });
        let anchor_path = bounded_sandbox
            .or_else(|| root.map(RootHandle::path))
            .or_else(|| inherited_anchor.map(RootHandle::path))
            .unwrap_or(parent_path);
        if !parent_path.starts_with(anchor_path) {
            return Ok(None);
        }
        let anchor =
            if let Some(anchor) = inherited_anchor.filter(|anchor| anchor.path() == anchor_path) {
                anchor.clone()
            } else {
                match outer.as_ref() {
                    Some(root) => RootHandle::open_beneath(root, anchor_path)?,
                    None => RootHandle::open_nofollow(anchor_path)?,
                }
            };
        if !anchor.is_private()? {
            return Ok(None);
        }
        let parent_identity = crate::local_fs::root_identity_beneath(&parent, parent.path())?;
        let anchor_identity = crate::local_fs::root_identity_beneath(&anchor, anchor.path())?;
        if parent_identity.mount != anchor_identity.mount {
            return Ok(None);
        }
        let config = owner
            .map(|owner| {
                RootHandle::open_nofollow(owner.queue.parent().ok_or_else(|| {
                    io::Error::other(tr(
                        "Queue ohne Konfigurationsordner",
                        "Queue has no configuration folder",
                    ))
                })?)
            })
            .transpose()?;
        if let Some(config) = &config {
            if !config.has_exclusive_namespace()? {
                return Ok(None);
            }
        }
        let inheritance = Inheritance::read(&parent)?;
        let name = crate::atomic_file::sibling_candidate(&anchor.path().join("stage"), "stage")?;
        // Der sichtbare Stagebaum entsteht erst nach einem dauerhaft bekannten
        // lokalen Intent. Dessen Lease bleibt bis zur wirklichen Entfernung gehalten.
        let creation_guard = owner
            .map(|owner| -> io::Result<NeighborStaging> {
                let guard =
                    NeighborStaging::create(owner, &name, Some(&anchor))?.ok_or_else(|| {
                        io::Error::other(tr(
                            "Privates Staging benötigt registrierten Creationguard",
                            "Private staging requires a registered creation guard",
                        ))
                    })?;
                guard.stage_candidate(&name)?;
                Ok(guard)
            })
            .transpose()?;
        let directory = anchor.create_private_child(&name).map_err(|error| {
            let unclear = crate::coded_error(
                io::ErrorKind::Other,
                crate::ErrorCode::OutcomeUnclear,
                if is_en() { format!(
                    "Private staging creation could not be confirmed ({error}). Possible recovery path: {}",
                    name.display()
                ) } else { format!(
                    "Private Staging-Anlage nicht bestätigt ({error}); möglicher Recoverypfad: {}",
                    name.display()
                ) },
            );
            crate::error::with_recovery_paths(unclear, &[name.to_string_lossy().into_owned()])
        })?;
        let mut stage = prepare_with_recovery(&name, || {
            let lease = directory.open_private_file_excl(OsStr::new("lease"))?;
            if !crate::os_lock::try_lock_exclusive(&lease)? {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    tr(
                        "Staging-Lease bereits gesperrt",
                        "The staging lease is already locked",
                    ),
                ));
            }
            let journal = Journal {
                version: 1,
                process: std::process::id(),
                parent: parent.path().to_path_buf(),
                parent_identity,
                staging_identity: crate::local_fs::root_identity_beneath(
                    &directory,
                    directory.path(),
                )?,
                anchor_identity,
                owner: owner.cloned(),
                actions: Vec::new(),
            };
            let stage = Self {
                anchor,
                outer,
                lease,
                registry: None,
                creation_guard,
                finished: std::sync::atomic::AtomicBool::new(false),
                parent,
                directory,
                inheritance,
                journal: Mutex::new(journal),
            };
            stage.record("prepared", target, None)?;
            Ok(stage)
        })?;
        if owner.is_some() {
            let registered = (|| -> io::Result<()> {
                let config = config.unwrap();
                if !config.has_exclusive_namespace()? {
                    return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    tr("Staging-Recoveryindex verlangt einen gegen fremdes Schreiben geschützten Queueordner", "The staging recovery index requires a queue folder protected from other users’ writes"),
                ));
                }
                let name = stage
                    .directory
                    .path()
                    .file_name()
                    .unwrap()
                    .to_string_lossy();
                let index = config.path().join(format!("{name}.recovery.json"));
                let next = index.with_extension("next");
                let mut file = config.open_private_file_excl(next.file_name().unwrap())?;
                let journal = stage.journal.lock().map_err(|_| {
                    io::Error::other(tr(
                        "Stagingjournal gesperrt",
                        "The staging journal is locked",
                    ))
                })?;
                serde_json::to_writer(&mut file, &*journal)?;
                file.sync_all()?;
                crate::local_fs::rename_noreplace_beneath(&config, &next, &index)?;
                stage.registry = Some((config.clone(), index));
                crate::local_fs::accept_windows_dir_sync_gap(crate::local_fs::sync_dir_beneath(
                    &config,
                    config.path(),
                ))?;
                drop(journal);
                Ok(())
            })();
            if let Err(error) = registered {
                let cleanup = stage.finish();
                return match cleanup {
                    Ok(()) => Err(error),
                    Err(cleanup) => Err(crate::error::with_recovery_path(
                        error,
                        stage.directory.path(),
                        &cleanup,
                    )),
                };
            }
        }
        Ok(Some(stage))
    }

    pub(crate) fn outer(&self) -> Option<&RootHandle> {
        self.outer.as_ref()
    }

    pub(crate) fn anchor(&self) -> &RootHandle {
        &self.anchor
    }

    /// Die im privaten Ordner frisch angelegte Lease liefert den vom Kernel
    /// vergebenen Attributzustand einer gewöhnlichen Neuanlage am selben Ort.
    #[cfg(target_os = "macos")]
    pub(crate) fn creation_reference(&self) -> &File {
        &self.lease
    }

    pub(crate) fn candidate(&self, target: &Path, role: &str) -> io::Result<PathBuf> {
        let path = crate::atomic_file::sibling_candidate(
            &self
                .directory
                .path()
                .join(target.file_name().ok_or_else(|| {
                    io::Error::other(tr("Ziel ohne Namen", "Destination has no name"))
                })?),
            role,
        )?;
        self.record("create_intent", &path, Some(target))?;
        Ok(path)
    }

    fn entry_identity(&self, path: &Path) -> io::Result<Option<(u64, u64)>> {
        let root = if path.starts_with(self.directory.path()) {
            Some(&self.directory)
        } else if path.starts_with(self.parent.path()) {
            Some(&self.parent)
        } else {
            self.outer.as_ref()
        };
        let stat = match root {
            Some(root) => crate::local_fs::stat_beneath(root, path),
            None => crate::local_fs::stat(path),
        };
        match stat {
            Ok(entry) => Ok(entry.device.zip(entry.inode)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub(crate) fn finish(&self) -> io::Result<()> {
        if self.finished.load(std::sync::atomic::Ordering::Acquire) {
            return Ok(());
        }
        self.verify_parent()?;
        let listing = crate::local_fs::list_beneath(&self.directory, self.directory.path())?;
        if listing.iter().any(|entry| {
            !matches!(
                entry.name.as_str(),
                "journal.json" | "journal.next" | "lease"
            )
        }) {
            return self.record("complete_with_remainders", self.directory.path(), None);
        }
        self.record("complete", self.directory.path(), None)?;
        // Der private, gehaltene Anker schließt fremde Namensänderungen aus. Ist
        // der sichtbare Name trotzdem ausgetauscht, bleibt der Recoverybeleg stehen.
        if !self.anchor.is_private()? || !self.directory.is_private()? {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                tr(
                    "Staging-Namensraum verlor seine privaten Rechte",
                    "The staging namespace lost its private permissions",
                ),
            ));
        }
        let visible = crate::local_fs::root_identity_beneath(&self.anchor, self.directory.path())?;
        let held = crate::local_fs::root_identity_beneath(&self.directory, self.directory.path())?;
        if visible != held {
            return Err(io::Error::other(tr(
                "Stagingname wurde ausgetauscht; Journal blieb erhalten",
                "The staging name was replaced. The journal was kept.",
            )));
        }
        for name in ["journal.json", "lease"] {
            crate::local_fs::remove_file_beneath(
                &self.directory,
                &self.directory.path().join(name),
            )?;
        }
        self.lease.sync_all()?;
        crate::local_fs::remove_dir_beneath(&self.anchor, self.directory.path())?;
        crate::local_fs::accept_windows_dir_sync_gap(crate::local_fs::sync_dir_beneath(
            &self.anchor,
            self.anchor.path(),
        ))?;
        if let Some((config, index)) = &self.registry {
            let _lock = lock_intent_events(config)?;
            crate::local_fs::remove_file_beneath(config, index)?;
            crate::local_fs::accept_windows_dir_sync_gap(crate::local_fs::sync_dir_beneath(
                config,
                config.path(),
            ))?;
        }
        if let Some(guard) = &self.creation_guard {
            guard.finish()?;
        }
        self.finished
            .store(true, std::sync::atomic::Ordering::Release);
        Ok(())
    }

    pub(crate) fn contains(&self, path: &Path) -> bool {
        path != self.directory.path() && path.starts_with(self.directory.path())
    }

    pub(crate) fn inherit_file(&self, file: &File) -> io::Result<()> {
        self.verify_parent()?;
        #[cfg(unix)]
        {
            use rustix::fs::{fchmod, fchown, fstat, Gid, Mode};
            let fd = rustix::io::dup(file)?;
            let actual = fstat(&fd)?;
            #[cfg(target_os = "macos")]
            let gid = self.inheritance.gid;
            #[cfg(target_os = "linux")]
            let gid = if self.inheritance.mode & 0o2000 != 0 {
                self.inheritance.gid
            } else {
                actual.st_gid
            };
            fchown(file, None, Some(Gid::from_raw(gid)))?;
            #[cfg(target_os = "macos")]
            let ordinary_mode = u32::from(actual.st_mode & 0o777);
            #[cfg(target_os = "linux")]
            let ordinary_mode = actual.st_mode & 0o777;
            let (acl, mode) = inherited_file_acl(self.inheritance.acl.as_ref(), ordinary_mode);
            crate::acl::write_fd_exact(&fd, acl.as_ref())?;
            #[cfg(target_os = "macos")]
            let mode = mode as u16;
            fchmod(file, Mode::from_raw_mode(mode))?;
            // Ein exakter Readback verhindert still verlorene ACLs auf fremden Mounts.
            if crate::acl::read_fd(&fd)? != acl {
                return Err(io::Error::other(tr(
                    "ACL-Vererbung der Tempdatei stimmt im Readback nicht überein",
                    "Reading back the temporary file’s ACL found different inherited permissions",
                )));
            }
        }
        #[cfg(not(unix))]
        let _ = file;
        Ok(())
    }

    pub(crate) fn verify_parent(&self) -> io::Result<()> {
        if !self.parent.is_current().unwrap_or(false) {
            return Err(crate::coded_error(
                io::ErrorKind::Other,
                crate::ErrorCode::PlanDrift,
                tr(
                    "Ziel-Elternordner wurde umbenannt oder ausgetauscht",
                    "The destination parent folder was renamed or replaced",
                ),
            ));
        }
        if Inheritance::read(&self.parent)? != self.inheritance {
            return Err(crate::coded_error(
                io::ErrorKind::Other,
                crate::ErrorCode::PlanDrift,
                tr(
                    "Ziel-ACL, Gruppe oder Rechte änderten sich während der Übertragung",
                    "The destination ACL, group, or permissions changed during transfer",
                ),
            ));
        }
        Ok(())
    }

    pub(crate) fn record(&self, phase: &str, from: &Path, to: Option<&Path>) -> io::Result<()> {
        let mut journal = self.journal.lock().map_err(|_| {
            io::Error::other(tr(
                "Stagingjournal gesperrt",
                "The staging journal is locked",
            ))
        })?;
        journal.actions.push(Action {
            phase: phase.into(),
            from: from.into(),
            to: to.map(Path::to_path_buf),
            from_identity: self.entry_identity(from)?,
            to_identity: to
                .map(|path| self.entry_identity(path))
                .transpose()?
                .flatten(),
        });
        // Der feste Schreibname liegt im nachweislich privaten Namensraum. Kein
        // fremder Prozess kann ihn dort zwischen Schreiben und Rename austauschen.
        let mut file = self
            .directory
            .open_child_write_trunc_private(OsStr::new("journal.next"))?;
        serde_json::to_writer(&mut file, &*journal)?;
        file.flush()?;
        file.sync_all()?;
        drop(file);
        self.directory.rename_child_to(
            OsStr::new("journal.next"),
            &self.directory,
            OsStr::new("journal.json"),
            false,
        )?;
        crate::local_fs::accept_windows_dir_sync_gap(self.directory.sync())
    }
}

impl Inheritance {
    #[cfg(unix)]
    fn read(parent: &RootHandle) -> io::Result<Self> {
        use rustix::fs::fstat;
        let fd = parent.fd();
        for _ in 0..3 {
            let before = fstat(fd)?;
            let acl = crate::acl::read_fd(fd)?;
            let after = fstat(fd)?;
            if before.st_ctime == after.st_ctime
                && before.st_ctime_nsec == after.st_ctime_nsec
                && before.st_uid == after.st_uid
                && before.st_gid == after.st_gid
                && before.st_mode == after.st_mode
            {
                #[cfg(target_os = "macos")]
                let mode = u32::from(after.st_mode & 0o7777);
                #[cfg(target_os = "linux")]
                let mode = after.st_mode & 0o7777;
                return Ok(Self {
                    uid: after.st_uid,
                    mode,
                    gid: after.st_gid,
                    acl,
                });
            }
        }
        Err(crate::coded_error(
            io::ErrorKind::Other,
            crate::ErrorCode::PlanDrift,
            tr(
                "Ziel-Vererbung änderte sich während der Vorbereitung",
                "The destination inheritance settings changed during preparation",
            ),
        ))
    }

    #[cfg(windows)]
    fn read(parent: &RootHandle) -> io::Result<Self> {
        let acl = crate::acl::read_handle(parent.handle())?;
        Ok(Self {
            uid: 0,
            mode: 0,
            gid: 0,
            acl,
        })
    }
}

#[cfg(unix)]
fn inherited_file_acl(parent: Option<&Acl>, ordinary_mode: u32) -> (Option<Acl>, u32) {
    match parent {
        Some(Acl::Nfs4(parent)) => {
            let entries = parent
                .entries
                .iter()
                .filter(|entry| entry.flags & 32 != 0)
                .map(|entry| {
                    let mut entry = *entry;
                    entry.flags = (entry.flags & !(32 | 64 | 128 | 256)) | 16;
                    entry
                })
                .collect::<Vec<_>>();
            let acl = (!entries.is_empty())
                .then_some(Acl::Nfs4(crate::metadata::Nfs4Acl { entries, flags: 0 }));
            (acl, ordinary_mode)
        }
        Some(Acl::Posix(parent)) if !parent.default.is_empty() => {
            let mut access = parent.default.clone();
            for entry in &mut access {
                let limit = match entry.tag {
                    PosixAclTag::UserObject => 6,
                    PosixAclTag::Other => 6,
                    PosixAclTag::Mask => 6,
                    PosixAclTag::GroupObject
                        if !parent.default.iter().any(|e| e.tag == PosixAclTag::Mask) =>
                    {
                        6
                    }
                    _ => 7,
                };
                entry.permissions &= limit;
            }
            let permissions = |tag| {
                access
                    .iter()
                    .find(|e| e.tag == tag)
                    .map_or(0, |e| u32::from(e.permissions))
            };
            let mode = permissions(PosixAclTag::UserObject) << 6
                | permissions(if access.iter().any(|e| e.tag == PosixAclTag::Mask) {
                    PosixAclTag::Mask
                } else {
                    PosixAclTag::GroupObject
                }) << 3
                | permissions(PosixAclTag::Other);
            let acl = if access.len() == 3 {
                None
            } else {
                Some(Acl::Posix(PosixAcl {
                    access,
                    default: Vec::new(),
                }))
            };
            (acl, mode)
        }
        _ => (None, ordinary_mode),
    }
}

pub(crate) fn parent_inheritance(
    root: Option<&RootHandle>,
    path: &Path,
) -> io::Result<crate::metadata::LocalParentInheritance> {
    let parent = match root {
        Some(root) => RootHandle::open_beneath(root, path)?,
        None => RootHandle::open_nofollow(path)?,
    };
    let snapshot = Inheritance::read(&parent)?;
    Ok(crate::metadata::LocalParentInheritance {
        identity: crate::local_fs::root_identity_beneath(&parent, parent.path())?,
        uid: snapshot.uid,
        gid: snapshot.gid,
        mode: snapshot.mode,
        acl: snapshot.acl,
    })
}

#[cfg(test)]
thread_local! {
    static AFTER_INITIAL_INTENT_REGISTRY_CHECK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = std::cell::RefCell::new(None);
}

#[cfg(test)]
fn after_initial_intent_registry_check() {
    AFTER_INITIAL_INTENT_REGISTRY_CHECK.with(|hook| {
        if let Some(hook) = hook.borrow_mut().take() {
            hook();
        }
    });
}

const INTENT_EVENTS: &str = ".doppeldecker-temp-events.jsonl";
const INTENT_EVENTS_LOCK: &str = ".doppeldecker-temp-events.lock";
const INTENT_EVENT_LIMIT: usize = 64 * 1024 + 128;
// Die JSON-Zahlendarstellung der erhaltenen Rohbytes benötigt höchstens vier
// Bytes je Eingabebyte. Normale Ereignisse behalten ihr bisheriges Limit.
const RECOVERY_EVENT_LIMIT: usize = 4 * INTENT_EVENT_LIMIT + 128;

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
enum IntentEvent {
    Record((String, Box<NeighborRecord>)),
    Recovery { interrupted_tail: Vec<u8> },
}

fn intent_lease_path(index: &Path) -> PathBuf {
    let mut name = index.as_os_str().to_os_string();
    name.push(".lease");
    PathBuf::from(name)
}

fn lock_intent_events(config: &RootHandle) -> io::Result<File> {
    if !config.is_current()? || !config.has_exclusive_namespace()? {
        return Err(io::Error::other(tr(
            "Temp-Registry verlor ihren privaten Namensraum",
            "The temporary file registry lost its private namespace",
        )));
    }
    // Das Lock lebt auf einem stabilen Inode: Eine Tail-Reparatur ersetzt das
    // Journal atomar und darf wartende Fenster nicht auf den alten Inode lassen.
    let lock = config.open_or_create_private_lock_file(OsStr::new(INTENT_EVENTS_LOCK))?;
    if !lock.metadata()?.is_file() {
        return Err(io::Error::other(tr(
            "Temp-Registrylock ist keine reguläre Datei",
            "The temporary file registry lock is not a regular file",
        )));
    }
    crate::os_lock::lock_exclusive(&lock)?;
    Ok(lock)
}

fn read_intent_line(reader: &mut impl BufRead) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    reader
        .take(RECOVERY_EVENT_LIMIT as u64 + 1)
        .read_until(b'\n', &mut line)?;
    if line.len() > RECOVERY_EVENT_LIMIT {
        return Err(io::Error::other(tr(
            "Temp-Ereignis überschreitet Größenlimit",
            "The temporary file event exceeds the size limit",
        )));
    }
    Ok(line)
}

fn decode_intent_event(line: &[u8]) -> io::Result<IntentEvent> {
    let event = serde_json::from_slice::<IntentEvent>(line).map_err(io::Error::other)?;
    match &event {
        IntentEvent::Record((phase, record))
            if line.len() <= INTENT_EVENT_LIMIT
                && matches!(
                    phase.as_str(),
                    "start" | "update" | "neighbor" | "finish" | "interrupted"
                )
                || line.len() <= INTENT_EVENT_LIMIT
                    && record.version == 5
                    && record.directory_dacl.is_some()
                    && matches!(phase.as_str(), "recovery_before" | "recovery_after") => {}
        IntentEvent::Recovery { interrupted_tail }
            if !interrupted_tail.is_empty() && interrupted_tail.len() <= INTENT_EVENT_LIMIT => {}
        _ => {
            return Err(io::Error::other(tr(
                "Ungültiges Temp-Ereignis",
                "Invalid temporary file event",
            )))
        }
    }
    Ok(event)
}

fn repair_intent_tail(config: &RootHandle) -> io::Result<()> {
    let mut file =
        match crate::local_fs::open_read_beneath(config, &config.path().join(INTENT_EVENTS)) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
    if !file.metadata()?.is_file() {
        return Err(io::Error::other(tr(
            "Temp-Ereignisjournal ist keine reguläre Datei",
            "The temporary file event journal is not a regular file",
        )));
    }
    if file.metadata()?.len() == 0 {
        return Ok(());
    }
    file.seek(SeekFrom::End(-1))?;
    let mut last = [0];
    file.read_exact(&mut last)?;
    if last == [b'\n'] {
        // Im Normalfall nur die letzte begrenzte Zeile prüfen. Die vollständige
        // Historie bleibt Aufgabe des Namespace-Readers; ein erneuter Gesamtscan
        // je Dateiereignis würde große Transfers quadratisch verteuern.
        let start = file
            .metadata()?
            .len()
            .saturating_sub(RECOVERY_EVENT_LIMIT as u64 + 1);
        file.seek(SeekFrom::Start(start))?;
        let mut end = Vec::new();
        file.take(RECOVERY_EVENT_LIMIT as u64 + 1)
            .read_to_end(&mut end)?;
        let preceding = end[..end.len() - 1].iter().rposition(|byte| *byte == b'\n');
        let line = match preceding {
            Some(position) => &end[position + 1..],
            None if start == 0 => &end,
            None => {
                return Err(io::Error::other(tr(
                    "Temp-Ereignis überschreitet Größenlimit",
                    "The temporary file event exceeds the size limit",
                )))
            }
        };
        decode_intent_event(line)?;
        return Ok(());
    }
    file.rewind()?;
    let mut reader = std::io::BufReader::new(file);
    let mut prefix_len = 0u64;
    let tail = loop {
        let line = read_intent_line(&mut reader)?;
        if !line.ends_with(b"\n") {
            break line;
        }
        // Eine vollständige kaputte Zeile ist keine abgebrochene letzte Wirkung.
        decode_intent_event(&line)?;
        prefix_len += line.len() as u64;
    };
    if tail.is_empty() || tail.len() > INTENT_EVENT_LIMIT || tail.first() != Some(&b'[') {
        return Err(io::Error::other(tr(
            "Temp-Ereignisjournal besitzt keinen reparierbaren Tail",
            "The temporary file event journal has no repairable tail",
        )));
    }
    if ![
        b"[\"start\",".as_slice(),
        b"[\"update\",",
        b"[\"neighbor\",",
        b"[\"finish\",",
        b"[\"recovery_before\",",
        b"[\"recovery_after\",",
    ]
    .iter()
    .any(|prefix| tail.starts_with(prefix) || prefix.starts_with(&tail))
    {
        return Err(io::Error::other(tr(
            "Temp-Ereignisjournal besitzt einen fremden Tail",
            "The temporary file event journal has an unrelated tail",
        )));
    }
    let complete_owner = match serde_json::from_slice::<(String, NeighborRecord)>(&tail) {
        Ok((phase, record))
            if matches!(phase.as_str(), "start" | "update" | "neighbor" | "finish")
                || (record.version == 5
                    && record.directory_dacl.is_some()
                    && matches!(phase.as_str(), "recovery_before" | "recovery_after")) =>
        {
            Some(record.owner)
        }
        Err(error) if error.is_eof() => None,
        _ => {
            return Err(io::Error::other(tr(
                "Temp-Ereignisjournal besitzt einen korrupten Tail",
                "The temporary file event journal has a corrupt tail",
            )))
        }
    };
    let mut source = reader.into_inner();
    source.rewind()?;
    let temp = crate::atomic_file::sibling_candidate(&config.path().join("temp-events"), "repair")?;
    let mut repaired = config.open_private_file_excl(temp.file_name().unwrap())?;
    let repair = (|| {
        // Die Historie bleibt unbegrenzt, der Arbeitspuffer dagegen nicht:
        // validierten Präfix streamen und jeden Index einzeln übernehmen.
        if io::copy(&mut source.take(prefix_len), &mut repaired)? != prefix_len {
            return Err(io::Error::other(tr(
                "Temp-Ereignisjournal änderte seinen gültigen Präfix",
                "The valid prefix of the temporary file event journal changed",
            )));
        }
        let mut found = false;
        let mut owner_found = complete_owner.is_none();
        for entry in crate::local_fs::list_beneath(config, config.path())? {
            if entry.name.starts_with(".neighbor.doppeldecker-recovery-")
                && entry.name.ends_with(".recovery.json")
            {
                let (record, _) = read_neighbor(config, &config.path().join(entry.name))?;
                found = true;
                owner_found |= complete_owner
                    .as_ref()
                    .is_some_and(|owner| owner == &record.owner);
                // Remote-Updates können im Index noch die vorige Phase besitzen.
                // Alle möglichen Owner bleiben daher unbekannt; ihre Rohbytes
                // werden weder erraten noch als sauberer Abschluss ausgegeben.
                serde_json::to_writer(&mut repaired, &("interrupted", record))
                    .map_err(io::Error::other)?;
                repaired.write_all(b"\n")?;
            }
        }
        if !found || !owner_found {
            return Err(io::Error::other(tr(
                "Abgebrochener Temp-Intent besitzt keinen erhaltenen Index",
                "The aborted temporary file intent has no retained index",
            )));
        }
        serde_json::to_writer(
            &mut repaired,
            &IntentEvent::Recovery {
                interrupted_tail: tail,
            },
        )
        .map_err(io::Error::other)?;
        repaired.write_all(b"\n")?;
        repaired.sync_all()?;
        if !config.is_current()? || !config.has_exclusive_namespace()? {
            return Err(io::Error::other(tr(
                "Temp-Registry wurde vor der Tail-Reparatur ausgetauscht",
                "The temporary file registry was replaced before repairing the tail",
            )));
        }
        drop(repaired);
        config.rename_child_to(
            temp.file_name().unwrap(),
            config,
            OsStr::new(INTENT_EVENTS),
            false,
        )?;
        crate::local_fs::accept_windows_dir_sync_gap(crate::local_fs::sync_dir_beneath(
        config,
        config.path(),
    )).map_err(|error| {
            crate::coded_error(
                io::ErrorKind::Other,
                crate::ErrorCode::OutcomeUnclear,
                if is_en() { format!("The repaired temporary file event journal was already replaced in the directory, but its parent folder could not be durably synced ({error})") } else { format!("Das reparierte Temp-Ereignisjournal wurde bereits sichtbar ersetzt, aber sein Elternordner konnte nicht dauerhaft synchronisiert werden ({error})") },
            )
        })
    })();
    repair.map_err(|error| {
        // Vor dem Commit bleibt der ursprüngliche Tail erhalten. Ein Fehler
        // löscht den privaten Reparaturtemp nicht ohne gebundenen Entfernbarkeitsbeleg.
        crate::error::with_recovery_paths(
            error,
            &[
                temp.to_string_lossy().into_owned(),
                config
                    .path()
                    .join(INTENT_EVENTS)
                    .to_string_lossy()
                    .into_owned(),
            ],
        )
    })
}

fn append_intent_event_locked(
    config: &RootHandle,
    record: &NeighborRecord,
    phase: &str,
) -> io::Result<()> {
    repair_intent_tail(config)?;
    let mut file = config.open_child_append_private(OsStr::new(INTENT_EVENTS))?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other(tr(
            "Temp-Ereignisjournal ist keine reguläre Datei",
            "The temporary file event journal is not a regular file",
        )));
    }
    let mut data = serde_json::to_vec(&(phase, record)).map_err(io::Error::other)?;
    if data.len() > 64 * 1024 {
        return Err(io::Error::other(tr(
            "Temp-Ereignis überschreitet Größenlimit",
            "The temporary file event exceeds the size limit",
        )));
    }
    data.push(b'\n');
    file.write_all(&data)?;
    file.sync_all()?;
    crate::local_fs::accept_windows_dir_sync_gap(crate::local_fs::sync_dir_beneath(
        config,
        config.path(),
    ))
}
fn same_namespace(left: &crate::EndpointBinding, right: &crate::EndpointBinding) -> bool {
    use crate::EndpointBinding::*;
    match (left, right) {
        (Sftp(a), Sftp(b)) | (Ftps(a), Ftps(b)) | (WebDav(a), WebDav(b)) | (Smb(a), Smb(b)) => {
            a.schema_version == b.schema_version
                && a.account_digest == b.account_digest
                && a.public_identity_digest == b.public_identity_digest
        }
        (Local(_), Local(_)) => true,
        _ => false,
    }
}
pub(crate) fn remote_account(binding: &crate::EndpointBinding) -> Option<[u8; 32]> {
    match binding {
        crate::EndpointBinding::Sftp(value)
        | crate::EndpointBinding::Ftps(value)
        | crate::EndpointBinding::WebDav(value)
        | crate::EndpointBinding::Smb(value) => Some(value.account_digest),
        _ => None,
    }
}
pub(crate) fn translate_namespace_path(
    identity: &crate::RootIdentity,
    path: &Path,
    target: &crate::RootIdentity,
    root: &Path,
) -> Option<PathBuf> {
    // Zwischenstandsrelevanz ist keine Mutationsfreigabe: neue Hostkeys,
    // Zertifikate oder ausgehandelte Fähigkeiten beweisen keinen anderen
    // Dateinamensraum am selben Endpunkt/Konto. Die strenge Laufidentität bleibt
    // in root_namespace_relation und den Providerpermits unverändert.
    let (same, canonical, target_canonical) = match (identity, target) {
        (crate::RootIdentity::Sftp(a), crate::RootIdentity::Sftp(b)) => (
            a.server.host == b.server.host && a.server.port == b.server.port,
            &a.server.canonical_root,
            &b.server.canonical_root,
        ),
        (crate::RootIdentity::Ftps(a), crate::RootIdentity::Ftps(b)) => (
            a.server.host == b.server.host && a.server.port == b.server.port,
            &a.server.canonical_root,
            &b.server.canonical_root,
        ),
        (crate::RootIdentity::WebDav(a), crate::RootIdentity::WebDav(b)) => (
            a.server.origin == b.server.origin
                && a.server.account_digest == b.server.account_digest,
            &a.server.canonical_root,
            &b.server.canonical_root,
        ),
        (crate::RootIdentity::Smb(a), crate::RootIdentity::Smb(b)) => (
            a.server.host == b.server.host
                && a.server.port == b.server.port
                && a.server.share == b.server.share
                && a.server.account_digest == b.server.account_digest,
            &a.server.canonical_root,
            &b.server.canonical_root,
        ),
        _ => return None,
    };
    if !same {
        return None;
    }
    let virtual_root = match target {
        crate::RootIdentity::Sftp(value) => &value.virtual_root,
        crate::RootIdentity::Ftps(value) => &value.virtual_root,
        crate::RootIdentity::WebDav(value) => &value.virtual_root,
        crate::RootIdentity::Smb(value) => &value.virtual_root,
        _ => return None,
    };
    let physical = Path::new(canonical).join(path.strip_prefix("/").ok()?);
    let target_root =
        Path::new(target_canonical).join(Path::new(virtual_root).strip_prefix("/").ok()?);
    physical
        .strip_prefix(target_root)
        .ok()
        .map(|relative| root.join(relative))
}
fn record_paths(
    record: &NeighborRecord,
    binding: &crate::EndpointBinding,
    target_identity: Option<&crate::RootIdentity>,
    root: &Path,
) -> io::Result<Vec<(StagingObject, bool)>> {
    let mut paths = Vec::new();
    if let Some(identity) = &record.endpoint_root {
        let endpoint = record.endpoint.as_ref().ok_or_else(|| {
            io::Error::other(tr(
                "Temp-Namespace besitzt keine Kontobindung",
                "The temporary file namespace has no account binding",
            ))
        })?;
        let account = remote_account(endpoint).ok_or_else(|| {
            io::Error::other(tr(
                "Remote-Temp besitzt keine Remote-Kontobindung",
                "The remote temporary file has no remote account binding",
            ))
        })?;
        if crate::EndpointBinding::remote(identity, account)? != *endpoint {
            return Err(io::Error::other(tr(
                "Temp-Root und Kontobindung unterscheiden sich",
                "The temporary file root and account binding differ",
            )));
        }
    }
    if let Some(dacl) = &record.directory_dacl {
        dacl.validate()?;
        let endpoint = record.endpoint.as_ref().ok_or_else(|| {
            io::Error::other(tr(
                "DACL-Intent ohne Endpunkt",
                "DACL intent has no endpoint",
            ))
        })?;
        if remote_account(endpoint) != remote_account(binding) {
            return Ok(paths);
        }
        let base = match (&record.endpoint_root, target_identity) {
            (Some(identity), Some(target)) => {
                translate_namespace_path(identity, &dacl.directory, target, root)
            }
            (_, None) if same_namespace(endpoint, binding) && dacl.directory.starts_with(root) => {
                Some(dacl.directory.clone())
            }
            _ => None,
        };
        if let Some(base) = base {
            paths.push((StagingObject::DirectoryDacl(base), false));
        }
        return Ok(paths);
    }
    if let Some(stream) = &record.named_stream {
        stream.validate()?;
        let endpoint = record.endpoint.as_ref().ok_or_else(|| {
            io::Error::other(tr(
                "Streamintent ohne Endpunkt",
                "Stream intent has no endpoint",
            ))
        })?;
        if remote_account(endpoint) != remote_account(binding) {
            return Ok(paths);
        }
        let base = match (&record.endpoint_root, target_identity) {
            (Some(identity), Some(target)) => {
                translate_namespace_path(identity, &stream.base_directory, target, root)
            }
            (_, None)
                if same_namespace(endpoint, binding) && stream.base_directory.starts_with(root) =>
            {
                Some(stream.base_directory.clone())
            }
            _ => None,
        };
        if let Some(base) = base {
            paths.extend(
                stream
                    .objects()
                    .into_iter()
                    .map(|object| (object.with_base_path(base.clone()), false)),
            );
        }
        return Ok(paths);
    }
    if let Some(ftps) = &record.ftps {
        validate_ftps_intent(ftps, &record.target)?;
        for namespace in &ftps.roots {
            let identity = crate::EndpointBinding::remote(
                &crate::RootIdentity::Ftps(namespace.clone()),
                ftps.account_digest,
            )?;
            if remote_account(&identity) != remote_account(binding) {
                continue;
            }
            if target_identity.is_none() && !same_namespace(&identity, binding) {
                continue;
            }
            for path in &ftps.paths {
                let virtual_path = Path::new("/").join(
                    path.strip_prefix(&namespace.server.canonical_root)
                        .map_err(|_| {
                            io::Error::other(tr(
                                "FTPS-Intentpfad verlässt Namespace",
                                "FTPS intent path is outside its namespace",
                            ))
                        })?,
                );
                let translated = target_identity.and_then(|target| {
                    translate_namespace_path(
                        &crate::RootIdentity::Ftps(namespace.clone()),
                        &virtual_path,
                        target,
                        root,
                    )
                });
                if let Some(path) = translated {
                    paths.push((StagingObject::Path(path), ftps.stou_name_unknown));
                } else if target_identity.is_none()
                    && (virtual_path.starts_with(root)
                        || (ftps.stou_name_unknown
                            && root.starts_with(virtual_path.parent().unwrap_or(&virtual_path))))
                {
                    paths.push((StagingObject::Path(virtual_path), ftps.stou_name_unknown));
                }
            }
        }
    } else {
        let local = matches!(binding, crate::EndpointBinding::Local(_));
        if record.remote == local {
            return Ok(paths);
        }
        let candidate = record.candidate.as_ref().unwrap_or(&record.target);
        if let (Some(endpoint), Some(identity), Some(target)) =
            (&record.endpoint, &record.endpoint_root, target_identity)
        {
            if remote_account(endpoint) != remote_account(binding) {
                return Ok(paths);
            }
            if let Some(path) = translate_namespace_path(identity, candidate, target, root) {
                paths.push((StagingObject::Path(path), record.candidate.is_none()));
            } else {
                // Ein Sync kann direkt unter einem erhaltenen Zwischenordner
                // beginnen. Dessen Elternpfad liegt dann außerhalb des Scans und
                // darf deshalb nicht als unbetroffener Nachbar verschwinden.
                let original_root = match identity {
                    crate::RootIdentity::Sftp(value) => &value.virtual_root,
                    crate::RootIdentity::Ftps(value) => &value.virtual_root,
                    crate::RootIdentity::WebDav(value) => &value.virtual_root,
                    crate::RootIdentity::Smb(value) => &value.virtual_root,
                    _ => {
                        return Err(io::Error::other(tr(
                            "Remote-Intent ohne Remote-Namensraum",
                            "Remote intent has no remote namespace",
                        )))
                    }
                };
                if translate_namespace_path(target, root, identity, Path::new(original_root))
                    .is_some_and(|translated_root| translated_root.starts_with(candidate))
                {
                    paths.push((StagingObject::Path(root.to_path_buf()), true));
                }
            }
            return Ok(paths);
        }
        if let Some(endpoint) = &record.endpoint {
            if !same_namespace(endpoint, binding)
                && remote_account(endpoint) != remote_account(binding)
            {
                return Ok(paths);
            }
        }
        if candidate.starts_with(root) {
            paths.push((
                StagingObject::Path(candidate.clone()),
                record.candidate.is_none(),
            ));
            if !record.remote && record.candidate.is_some() {
                paths.push((StagingObject::Path(apple_double(candidate)), false));
            }
        }
    }
    Ok(paths)
}
fn interrupted_record_affects(
    record: &NeighborRecord,
    binding: &crate::EndpointBinding,
    target: Option<&crate::RootIdentity>,
    root: &Path,
) -> bool {
    if record.named_stream.is_some() || record.directory_dacl.is_some() {
        return record_paths(record, binding, target, root)
            .map_or(true, |objects| !objects.is_empty());
    }
    let scope = |identity: &crate::RootIdentity| -> Option<PathBuf> {
        match identity {
            crate::RootIdentity::Sftp(value) => Some(value.virtual_root.clone().into()),
            crate::RootIdentity::Ftps(value) => Some(value.virtual_root.clone().into()),
            crate::RootIdentity::WebDav(value) => Some(value.virtual_root.clone().into()),
            crate::RootIdentity::Smb(value) => Some(value.virtual_root.clone().into()),
            _ => None,
        }
    };
    let overlaps = |identity: &crate::RootIdentity| {
        let (Some(target), Some(source_scope)) = (target, scope(identity)) else {
            return false;
        };
        let Some(target_scope) = scope(target) else {
            return false;
        };
        translate_namespace_path(identity, &source_scope, target, root).is_some()
            || translate_namespace_path(target, &target_scope, identity, &source_scope).is_some()
    };
    if let Some(ftps) = &record.ftps {
        return remote_account(binding) == Some(ftps.account_digest)
            && (target.is_none()
                || ftps
                    .roots
                    .iter()
                    .any(|identity| overlaps(&crate::RootIdentity::Ftps(identity.clone()))));
    }
    if let (Some(endpoint), Some(identity)) = (&record.endpoint, &record.endpoint_root) {
        return remote_account(endpoint) == remote_account(binding)
            && (target.is_none() || overlaps(identity));
    }
    if record.remote == matches!(binding, crate::EndpointBinding::Local(_)) {
        return false;
    }
    let parent = record.target.parent().unwrap_or(&record.target);
    parent.starts_with(root) || root.starts_with(parent)
}

fn read_neighbor(config: &RootHandle, path: &Path) -> io::Result<(NeighborRecord, Vec<u8>)> {
    let mut data = Vec::new();
    crate::local_fs::open_read_beneath(config, path)?
        .take(64 * 1024 + 1)
        .read_to_end(&mut data)?;
    if data.len() > 64 * 1024 {
        return Err(io::Error::other(tr(
            "Temp-Recoveryindex überschreitet Größenlimit",
            "The temporary file recovery index exceeds the size limit",
        )));
    }
    let record: NeighborRecord = serde_json::from_slice(&data).map_err(io::Error::other)?;
    validate_neighbor(&record, config.path())?;
    Ok((record, data))
}
fn validate_neighbor(record: &NeighborRecord, config_path: &Path) -> io::Result<()> {
    let paths_valid = if record.remote {
        crate::path::is_remote_absolute(&record.target)
            && record.candidate.as_ref().is_none_or(|path| {
                remote_intent_parent(path).is_some()
                    && remote_intent_parent(path) == remote_intent_parent(&record.target)
            })
    } else {
        record.target.is_absolute()
            && record
                .candidate
                .as_ref()
                .is_none_or(|path| path.is_absolute() && path.parent() == record.target.parent())
    };
    if !matches!(record.version, 1..=5)
        || record.owner.queue.parent() != Some(config_path)
        || record.owner.operation.is_empty()
        || !paths_valid
        || (record.version != 5 && record.directory_dacl.is_some())
        || (record.version == 5
            && (!record.remote
                || record.stage_guard
                || record.ftps.is_some()
                || record.candidate.is_some()
                || record.named_stream.is_some()
                || record.directory_dacl.is_none()
                || !matches!(record.endpoint, Some(crate::EndpointBinding::Smb(_)))
                || !matches!(record.endpoint_root, Some(crate::RootIdentity::Smb(_)))))
        || (record.version != 4 && record.named_stream.is_some())
        || (record.version == 4
            && (!record.remote
                || record.stage_guard
                || record.ftps.is_some()
                || record.candidate.is_some()
                || record.named_stream.is_none()
                || !matches!(record.endpoint, Some(crate::EndpointBinding::Smb(_)))
                || !matches!(record.endpoint_root, Some(crate::RootIdentity::Smb(_)))))
        || (record.version == 1 && (record.ftps.is_some() || record.endpoint.is_some()))
        || (record.version == 2
            && (!record.remote
                || record.ftps.is_none()
                || record.endpoint.is_some()
                || record.candidate.is_some()))
        || (record.version == 3
            && (!record.remote || record.endpoint.is_none() || record.ftps.is_some()))
    {
        return Err(io::Error::other(tr(
            "Ungültiger gebundener Temp-Recoveryvertrag",
            "Invalid bound temporary file recovery contract",
        )));
    }
    if let Some(ftps) = &record.ftps {
        validate_ftps_intent(ftps, &record.target)?;
    }
    if let Some(binding) = &record.directory_dacl {
        binding.validate()?;
        let (Some(endpoint), Some(crate::RootIdentity::Smb(root))) =
            (&record.endpoint, &record.endpoint_root)
        else {
            return Err(io::Error::other(tr(
                "Verzeichnis-DACL ohne SMB-Namespace",
                "Directory DACL has no SMB namespace",
            )));
        };
        root.validate()?;
        if crate::EndpointBinding::remote(
            &crate::RootIdentity::Smb(root.clone()),
            root.server.account_digest,
        )? != *endpoint
            || binding.namespace != root.server.server_guid
            || !binding.directory.starts_with(&root.virtual_root)
            || binding.directory == Path::new(&root.virtual_root)
            || binding.directory != record.target
        {
            return Err(io::Error::other(tr(
                "Verzeichnis-DACL verlässt ihre gebundene Basis",
                "The directory DACL is outside its bound base",
            )));
        }
    }
    if let Some(binding) = &record.named_stream {
        binding.validate()?;
        let (Some(endpoint), Some(crate::RootIdentity::Smb(root))) =
            (&record.endpoint, &record.endpoint_root)
        else {
            return Err(io::Error::other(tr(
                "Verzeichnisstream-Intent ohne SMB-Namespace",
                "Directory stream intent has no SMB namespace",
            )));
        };
        root.validate()?;
        if crate::EndpointBinding::remote(
            &crate::RootIdentity::Smb(root.clone()),
            root.server.account_digest,
        )? != *endpoint
            || !binding.base_directory.starts_with(&root.virtual_root)
            || binding.base_directory != record.target
        {
            return Err(io::Error::other(tr(
                "Verzeichnisstream-Basis und Intentziel unterscheiden sich",
                "Directory stream base and intent destination differ",
            )));
        }
    }
    Ok(())
}
struct NamedStreamJournalState {
    binding: NamedStreamIntentBinding,
    report: crate::directory_streams::DirectoryStreamReport,
}
fn named_stream_key(record: &NeighborRecord) -> io::Result<Vec<u8>> {
    let binding = record
        .named_stream
        .as_ref()
        .ok_or_else(|| io::Error::other(tr("Kein Streamintent", "No stream intent")))?;
    serde_json::to_vec(&(
        &record.owner,
        &record.endpoint,
        &record.endpoint_root,
        &binding.base_directory,
        &binding.temporary_name,
        &binding.final_name,
        &binding.effect,
    ))
    .map_err(io::Error::other)
}
fn named_stream_journal(
    config: &RootHandle,
) -> io::Result<std::collections::BTreeMap<Vec<u8>, NamedStreamJournalState>> {
    let mut states = std::collections::BTreeMap::<Vec<u8>, NamedStreamJournalState>::new();
    let file = match crate::local_fs::open_read_beneath(config, &config.path().join(INTENT_EVENTS))
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(states),
        Err(error) => return Err(error),
    };
    let mut reader = std::io::BufReader::new(file);
    loop {
        let line = read_intent_line(&mut reader)?;
        if line.is_empty() {
            break;
        }
        if !line.ends_with(b"\n") {
            return Err(io::Error::other(tr(
                "Temp-Ereignisjournal ist unvollständig",
                "The temporary file event journal is incomplete",
            )));
        }
        let IntentEvent::Record((phase, record)) = decode_intent_event(&line)? else {
            continue;
        };
        let Some(mut binding) = record.named_stream.clone() else {
            continue;
        };
        validate_neighbor(&record, config.path())?;
        let key = named_stream_key(&record)?;
        if phase == "interrupted" {
            // Der erhaltene Index kann vor dem abgebrochenen Phasenwrite liegen.
            // Beide bekannten Namen bleiben prüfbar; kein Besitz wird unterstellt.
            binding.phase = match binding.phase {
                NamedStreamIntentPhase::Prepared if binding.temporary_name.is_some() => {
                    NamedStreamIntentPhase::Committing
                }
                NamedStreamIntentPhase::Prepared => NamedStreamIntentPhase::Removing,
                phase => phase,
            };
        }
        let state = states
            .entry(key)
            .or_insert_with(|| NamedStreamJournalState {
                binding: binding.clone(),
                report: Default::default(),
            });
        state.report.merge(&binding.report());
        state.binding = binding;
    }
    Ok(states)
}
fn apply_named_stream_journal(
    record: &mut NeighborRecord,
    states: &std::collections::BTreeMap<Vec<u8>, NamedStreamJournalState>,
) -> io::Result<()> {
    if record.named_stream.is_some() {
        if let Some(state) = states.get(&named_stream_key(record)?) {
            record.named_stream = Some(state.binding.clone());
        }
    }
    Ok(())
}
fn record_stamp(record: &NeighborRecord, data: &[u8]) -> io::Result<[u8; 32]> {
    if let Some(binding) = &record.directory_dacl {
        let mut hash = blake3::Hasher::new();
        hash.update(data);
        hash.update(&serde_json::to_vec(binding).map_err(io::Error::other)?);
        Ok(*hash.finalize().as_bytes())
    } else if let Some(binding) = &record.named_stream {
        let mut hash = blake3::Hasher::new();
        hash.update(data);
        hash.update(&serde_json::to_vec(binding).map_err(io::Error::other)?);
        Ok(*hash.finalize().as_bytes())
    } else {
        Ok(*blake3::hash(data).as_bytes())
    }
}
fn writer_active(config: &RootHandle, index: &Path, record: &NeighborRecord) -> io::Result<bool> {
    #[cfg(unix)]
    let lease_open = crate::local_fs::open_read_beneath(config, &intent_lease_path(index));
    #[cfg(windows)]
    let lease_open = config.open_child_rdwr_nofollow(intent_lease_path(index).file_name().unwrap());
    match lease_open {
        Ok(lease) => Ok(!crate::os_lock::try_lock_exclusive(&lease)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            // Nur Legacy-Indizes dürfen ohne Lease existieren. Keine fremde
            // Fensterqueue öffnen: deren gespeicherten Zustand ausschließlich lesen.
            if record.version >= 3 {
                return Ok(true);
            }
            let mut data = Vec::new();
            crate::local_fs::open_read_beneath(config, &record.owner.queue)?
                .take(32 * 1024 * 1024 + 1)
                .read_to_end(&mut data)?;
            if data.len() > 32 * 1024 * 1024 {
                return Err(io::Error::other(tr(
                    "Queue-Recoveryprüfung überschreitet Größenlimit",
                    "Queue recovery check exceeds the size limit",
                )));
            }
            let queue: serde_json::Value =
                serde_json::from_slice(&data).map_err(io::Error::other)?;
            let state = queue
                .get("entries")
                .and_then(|entries| entries.as_array())
                .and_then(|entries| {
                    entries.iter().find(|entry| {
                        entry.get("operation_id").and_then(|id| id.as_str())
                            == Some(record.owner.operation.as_str())
                    })
                })
                .and_then(|entry| entry.get("state"))
                .and_then(|state| state.as_str());
            Ok(!matches!(
                state,
                Some(
                    "Interrupted"
                        | "Failed"
                        | "Completed"
                        | "Cancelled"
                        | "Pending"
                        | "AwaitingConfirmation"
                )
            ))
        }
        Err(error) => Err(error),
    }
}
fn stage_registry_state(
    config: &RootHandle,
    index_path: &Path,
    index: &Journal,
    twin_active: Option<bool>,
) -> io::Result<(bool, bool)> {
    let path = &index.staging_identity.display_path;
    let inspect = || -> io::Result<bool> {
        let anchor = RootHandle::open_nofollow(&index.anchor_identity.display_path)?;
        if !anchor.is_private()?
            || crate::local_fs::root_identity_beneath(&anchor, anchor.path())?
                != index.anchor_identity
            || path.parent() != Some(anchor.path())
        {
            return Err(io::Error::other(tr(
                "Stage-Ankeridentität änderte sich",
                "The staging anchor identity changed",
            )));
        }
        let stage = RootHandle::open_beneath(&anchor, path)?;
        if !stage.is_private()?
            || crate::local_fs::root_identity_beneath(&stage, path)? != index.staging_identity
        {
            return Err(io::Error::other(tr(
                "Stage-Objektidentität änderte sich",
                "The staging object identity changed",
            )));
        }
        #[cfg(unix)]
        let lease = crate::local_fs::open_read_beneath(&stage, &path.join("lease"))?;
        #[cfg(windows)]
        let lease = stage.open_child_rdwr_nofollow(OsStr::new("lease"))?;
        Ok(!crate::os_lock::try_lock_exclusive(&lease)?)
    };
    match inspect() {
        Ok(active) => Ok((active || twin_active.unwrap_or(false), false)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let exists = crate::local_fs::stat(path);
            if !matches!(exists, Err(ref error) if error.kind() == io::ErrorKind::NotFound) {
                return Ok((twin_active.unwrap_or(false), true));
            }
            let active = match twin_active {
                Some(active) => active,
                None => {
                    let owner = index.owner.as_ref().ok_or_else(|| {
                        io::Error::other(tr("Stage-Owner fehlt", "Staging owner is missing"))
                    })?;
                    let hint = NeighborRecord {
                        version: 1,
                        owner: owner.clone(),
                        target: path.clone(),
                        candidate: Some(path.clone()),
                        remote: false,
                        stage_guard: false,
                        ftps: None,
                        endpoint: None,
                        endpoint_root: None,
                        named_stream: None,
                        directory_dacl: None,
                    };
                    writer_active(config, index_path, &hint)?
                }
            };
            Ok((active, false))
        }
        Err(_) => Ok((twin_active.unwrap_or(false), true)),
    }
}

pub(crate) struct NamespaceStagingCandidate {
    pub(crate) side: usize,
    pub(crate) object: StagingObject,
    pub(crate) active: bool,
    pub(crate) requires_absence: bool,
    pub(crate) unknown: bool,
}
pub(crate) struct NamespaceStagingView {
    pub(crate) candidates: Vec<NamespaceStagingCandidate>,
    pub(crate) epoch: [u8; 32],
}
/// Alle Fenster desselben privaten Stagingbereichs lesen. Die Endpunktbindung
/// bestimmt die Relevanz; gleiche virtuelle Pfade sind kein Kontobeweis.
#[cfg(test)]
pub(crate) fn namespace_staging_view(
    config_path: &Path,
    endpoints: &[(&crate::EndpointBinding, Option<&crate::RootIdentity>, &Path)],
) -> io::Result<NamespaceStagingView> {
    namespace_staging_view_excluding(config_path, endpoints, None)
}
pub(crate) fn namespace_staging_view_excluding(
    config_path: &Path,
    endpoints: &[(&crate::EndpointBinding, Option<&crate::RootIdentity>, &Path)],
    ignore_target_owner: Option<&StagingOwner>,
) -> io::Result<NamespaceStagingView> {
    namespace_staging_view_excluding_scope(config_path, endpoints, ignore_target_owner, false)
}

pub(crate) fn namespace_staging_view_excluding_both(
    config_path: &Path,
    endpoints: &[(&crate::EndpointBinding, Option<&crate::RootIdentity>, &Path)],
    owner: Option<&StagingOwner>,
) -> io::Result<NamespaceStagingView> {
    namespace_staging_view_excluding_scope(config_path, endpoints, owner, true)
}
pub(crate) fn namespace_staging_view_excluding_scope(
    config_path: &Path,
    endpoints: &[(&crate::EndpointBinding, Option<&crate::RootIdentity>, &Path)],
    ignore_target_owner: Option<&StagingOwner>,
    exclude_owner_on_both_sides: bool,
) -> io::Result<NamespaceStagingView> {
    let config = RootHandle::open_nofollow(config_path)?;
    if !config.is_current()? || !config.has_exclusive_namespace()? {
        return Err(io::Error::other(tr(
            "Temp-Registry ist nicht privat gebunden",
            "The temporary file registry is not privately bound",
        )));
    }
    let _lock = lock_intent_events(&config)?;
    repair_intent_tail(&config)?;
    let named_stream_states = named_stream_journal(&config)?;
    let directory_dacl_states = directory_dacl_journal(&config)?;
    let exclude_record = |record: &NeighborRecord, side: usize| -> io::Result<bool> {
        if !(side == 1 || exclude_owner_on_both_sides)
            || !ignore_target_owner.is_some_and(|owner| *owner == record.owner)
        {
            return Ok(false);
        }
        // Eine eigene bekannte Einzelwirkung darf den Fremdepoch nicht ändern.
        // Die Ausnahme beginnt erst beim dauerhaften Abschluss; jeder offene
        // Prepared/Applying/Applied-Intent bleibt auch für denselben Owner sichtbar.
        Ok(record.directory_dacl.is_none()
            || directory_dacl_states
                .get(&directory_dacl_key(record)?)
                .is_some_and(|state| state.closed))
    };
    let mut candidates = Vec::new();
    let mut records = Vec::new();
    let mut neighbor_activity = std::collections::BTreeMap::new();
    let mut seen_directory_dacl = std::collections::BTreeSet::new();
    let entries = crate::local_fs::list_beneath(&config, config.path())?;
    for entry in &entries {
        if !entry.name.starts_with(".neighbor.doppeldecker-recovery-")
            || !entry.name.ends_with(".recovery.json")
        {
            continue;
        }
        if !entry.is_file || entry.is_symlink {
            return Err(io::Error::other(tr(
                "Temp-Registryindex ist keine reguläre Datei",
                "The temporary file registry index is not a regular file",
            )));
        }
        let index = config.path().join(&entry.name);
        let (mut record, data) = read_neighbor(&config, &index)?;
        apply_named_stream_journal(&mut record, &named_stream_states)?;
        apply_directory_dacl_journal(&mut record, &directory_dacl_states)?;
        if record.directory_dacl.is_some() {
            let key = directory_dacl_key(&record)?;
            seen_directory_dacl.insert(key.clone());
            // Nach dauerhaftem Abschluss ist ein nicht entfernter lokaler Index
            // nur noch Forensik. Er darf den geprüften Ordner nicht erneut sperren.
            if directory_dacl_states
                .get(&key)
                .is_some_and(|state| state.closed)
            {
                continue;
            }
        }
        for (side, (binding, identity, root)) in endpoints.iter().enumerate() {
            if exclude_record(&record, side)? {
                continue;
            }
            let paths = record_paths(&record, binding, *identity, root)?;
            if paths.is_empty() {
                continue;
            }
            let active = writer_active(&config, &index, &record)?;
            if !record.remote {
                if let Some(candidate) = &record.candidate {
                    neighbor_activity.insert(
                        (
                            record.owner.queue.clone(),
                            record.owner.operation.clone(),
                            candidate.clone(),
                        ),
                        active,
                    );
                }
            }
            for (path, unknown) in paths {
                candidates.push(NamespaceStagingCandidate {
                    side,
                    object: path,
                    active,
                    requires_absence: !record.named_stream.as_ref().is_some_and(|binding| {
                        binding.phase == NamedStreamIntentPhase::Prepared
                            && binding.temporary_name.is_none()
                    }),
                    unknown,
                });
            }
            records.push((
                index.clone(),
                if record.directory_dacl.is_some() {
                    record_stamp(&record, &data)?
                } else {
                    *blake3::hash(&data).as_bytes()
                },
                active,
            ));
        }
    }
    for (key, state) in &directory_dacl_states {
        if state.closed || seen_directory_dacl.contains(key) {
            continue;
        }
        for (side, (binding, identity, root)) in endpoints.iter().enumerate() {
            for (object, _) in record_paths(&state.record, binding, *identity, root)? {
                candidates.push(NamespaceStagingCandidate {
                    side,
                    object,
                    active: false,
                    requires_absence: true,
                    unknown: true,
                });
            }
        }
    }
    for entry in &entries {
        if !entry.name.starts_with(".stage.doppeldecker-stage-")
            || !entry.name.ends_with(".recovery.json")
        {
            continue;
        }
        if !entry.is_file || entry.is_symlink {
            return Err(io::Error::other(tr(
                "Stage-Registryindex ist keine reguläre Datei",
                "The staging registry index is not a regular file",
            )));
        }
        let index_path = config.path().join(&entry.name);
        let mut data = Vec::new();
        crate::local_fs::open_read_beneath(&config, &index_path)?
            .take(64 * 1024 + 1)
            .read_to_end(&mut data)?;
        if data.len() > 64 * 1024 {
            return Err(io::Error::other(tr(
                "Stage-Registryindex überschreitet Größenlimit",
                "The staging registry index exceeds the size limit",
            )));
        }
        let index: Journal = serde_json::from_slice(&data).map_err(io::Error::other)?;
        let owner = index.owner.as_ref().ok_or_else(|| {
            io::Error::other(tr(
                "Stage-Registryindex besitzt keinen Owner",
                "The staging registry index has no owner",
            ))
        })?;
        if index.version != 1
            || owner.queue.parent() != Some(config.path())
            || owner.operation.is_empty()
        {
            return Err(io::Error::other(tr(
                "Ungültiger Stage-Registryvertrag",
                "Invalid staging registry contract",
            )));
        }
        let path = &index.staging_identity.display_path;
        for (side, (binding, _, root)) in endpoints.iter().enumerate() {
            if (side == 1 || exclude_owner_on_both_sides)
                && ignore_target_owner.is_some_and(|ignored| ignored == owner)
            {
                continue;
            }
            if !matches!(binding, crate::EndpointBinding::Local(_)) || !path.starts_with(root) {
                continue;
            }
            let twin_active = neighbor_activity
                .get(&(owner.queue.clone(), owner.operation.clone(), path.clone()))
                .copied();
            let (active, unknown) =
                stage_registry_state(&config, &index_path, &index, twin_active)?;
            candidates.push(NamespaceStagingCandidate {
                side,
                object: StagingObject::Path(path.clone()),
                active,
                requires_absence: true,
                unknown,
            });
            records.push((index_path.clone(), *blake3::hash(&data).as_bytes(), active));
        }
    }
    records.sort();
    let mut hash = blake3::Hasher::new();
    hash.update(&serde_json::to_vec(&records).map_err(io::Error::other)?);
    match crate::local_fs::open_read_beneath(&config, &config.path().join(INTENT_EVENTS)) {
        Ok(file) => {
            let mut reader = std::io::BufReader::new(file);
            loop {
                let line = read_intent_line(&mut reader)?;
                if line.is_empty() {
                    break;
                }
                if !line.ends_with(b"\n") {
                    return Err(io::Error::other(tr(
                        "Temp-Ereignisjournal ist unvollständig",
                        "The temporary file event journal is incomplete",
                    )));
                }
                let (phase, record) = match decode_intent_event(&line)? {
                    IntentEvent::Record(event) => event,
                    IntentEvent::Recovery { .. } => {
                        // Auch alte unabhängige Permits verfallen einmalig nach
                        // einer Reparatur; frische Scans binden diese Generation.
                        hash.update(&line);
                        continue;
                    }
                };
                if phase == "interrupted" {
                    if record.directory_dacl.is_some()
                        && directory_dacl_states
                            .get(&directory_dacl_key(&record)?)
                            .is_some_and(|state| state.closed)
                    {
                        let mut relevant = false;
                        for (side, (binding, identity, root)) in endpoints.iter().enumerate() {
                            if !exclude_record(&record, side)? {
                                relevant |=
                                    !record_paths(&record, binding, *identity, root)?.is_empty();
                            }
                        }
                        if relevant {
                            hash.update(&line);
                        }
                        continue;
                    }
                    if record.named_stream.is_some() || record.directory_dacl.is_some() {
                        let mut record = *record;
                        apply_named_stream_journal(&mut record, &named_stream_states)?;
                        apply_directory_dacl_journal(&mut record, &directory_dacl_states)?;
                        for (side, (binding, identity, root)) in endpoints.iter().enumerate() {
                            if exclude_record(&record, side)? {
                                continue;
                            }
                            for (object, unknown) in
                                record_paths(&record, binding, *identity, root)?
                            {
                                candidates.push(NamespaceStagingCandidate {
                                    side,
                                    object,
                                    active: false,
                                    requires_absence: true,
                                    unknown,
                                });
                            }
                        }
                        hash.update(&line);
                        continue;
                    }
                    for (side, (binding, identity, root)) in endpoints.iter().enumerate() {
                        if interrupted_record_affects(&record, binding, *identity, root) {
                            candidates.push(NamespaceStagingCandidate {
                                side,
                                object: StagingObject::Path(root.to_path_buf()),
                                active: false,
                                requires_absence: true,
                                unknown: true,
                            });
                        }
                    }
                    hash.update(&line);
                    continue;
                }
                let mut relevant = false;
                for (side, (binding, identity, root)) in endpoints.iter().enumerate() {
                    if exclude_record(&record, side)? {
                        continue;
                    }
                    relevant |= !record_paths(&record, binding, *identity, root)?.is_empty();
                }
                if relevant {
                    hash.update(&line);
                }
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    if !config.is_current()? {
        return Err(io::Error::other(tr(
            "Temp-Registry wurde während des Lesens ausgetauscht",
            "The temporary file registry was replaced while being read",
        )));
    }
    Ok(NamespaceStagingView {
        candidates,
        epoch: *hash.finalize().as_bytes(),
    })
}

/// Konkrete Nachbar-Kandidaten, getrennt von lokalen Index-/Quarantänepfaden.
/// Der Aufrufer bindet sie an den dauerhaft gespeicherten Projektionsendpunkt.
pub(crate) struct ForwardStagingCandidate {
    pub(crate) index: PathBuf,
    pub(crate) stamp: [u8; 32],
    pub(crate) remote: bool,
    pub(crate) object: StagingObject,
    pub(crate) active: bool,
    pub(crate) requires_absence: bool,
    pub(crate) endpoint: Option<crate::EndpointBinding>,
    pub(crate) endpoint_root: Option<crate::RootIdentity>,
    pub(crate) ftps: Option<FtpsIntentBinding>,
}

pub(crate) fn forward_staging_candidates(
    owner: &StagingOwner,
) -> io::Result<Vec<ForwardStagingCandidate>> {
    let config = RootHandle::open_nofollow(owner.queue.parent().ok_or_else(|| {
        io::Error::other(tr("Queue ohne Elternordner", "Queue has no parent folder"))
    })?)?;
    // Bestehenden Parser samt Privatheits-, Versions- und Pfadprüfung verwenden.
    recover_queue_beneath(&owner.queue, &config)?;
    let _lock = lock_intent_events(&config)?;
    repair_intent_tail(&config)?;
    let named_stream_states = named_stream_journal(&config)?;
    let directory_dacl_states = directory_dacl_journal(&config)?;
    if let Some(state) = directory_dacl_states
        .values()
        .find(|state| state.record.owner == *owner && !state.closed)
    {
        return Err(crate::error::with_recovery_paths(
            crate::coded_error(
                io::ErrorKind::WouldBlock,
                crate::ErrorCode::OutcomeUnclear,
                tr(
                    "Verzeichnis-DACL benötigt ihren eigenen Recoveryabschluss",
                    "Directory DACL needs its own recovery completion step",
                ),
            ),
            &[state.record.target.to_string_lossy().into_owned()],
        ));
    }
    let mut candidates = Vec::new();
    for entry in crate::local_fs::list_beneath(&config, config.path())? {
        if !entry.name.starts_with(".neighbor.doppeldecker-recovery-")
            || !entry.name.ends_with(".recovery.json")
        {
            continue;
        }
        let mut data = Vec::new();
        crate::local_fs::open_read_beneath(&config, &config.path().join(&entry.name))?
            .take(64 * 1024 + 1)
            .read_to_end(&mut data)?;
        if data.len() > 64 * 1024 {
            return Err(io::Error::other(tr(
                "Temp-Recoveryindex überschreitet Größenlimit",
                "The temporary file recovery index exceeds the size limit",
            )));
        }
        let mut record: NeighborRecord = serde_json::from_slice(&data).map_err(io::Error::other)?;
        validate_neighbor(&record, config.path())?;
        apply_named_stream_journal(&mut record, &named_stream_states)?;
        apply_directory_dacl_journal(&mut record, &directory_dacl_states)?;
        let stamp = record_stamp(&record, &data)?;
        if record.owner != *owner {
            continue;
        }
        let index = config.path().join(&entry.name);
        if let Some(binding) = &record.directory_dacl {
            if directory_dacl_states
                .get(&directory_dacl_key(&record)?)
                .is_some_and(|state| state.closed)
            {
                continue;
            }
            return Err(crate::error::with_recovery_paths(
                crate::coded_error(
                    io::ErrorKind::WouldBlock,
                    crate::ErrorCode::OutcomeUnclear,
                    tr(
                        "Verzeichnis-DACL benötigt ihren eigenen Recoveryabschluss",
                        "Directory DACL needs its own recovery completion step",
                    ),
                ),
                &[
                    binding.directory.to_string_lossy().into_owned(),
                    index.to_string_lossy().into_owned(),
                ],
            ));
        }
        let active = writer_active(&config, &index, &record)?;
        if let Some(stream) = &record.named_stream {
            for object in stream.objects() {
                candidates.push(ForwardStagingCandidate {
                    index: index.clone(),
                    stamp,
                    remote: true,
                    object,
                    active,
                    requires_absence: !(stream.phase == NamedStreamIntentPhase::Prepared
                        && stream.temporary_name.is_none()),
                    endpoint: record.endpoint.clone(),
                    endpoint_root: record.endpoint_root.clone(),
                    ftps: None,
                });
            }
        } else if let Some(binding) = record.ftps {
            if binding.stou_name_unknown {
                candidates.push(ForwardStagingCandidate {
                    index: config.path().join(&entry.name),
                    stamp,
                    remote: true,
                    object: StagingObject::Path(record.target),
                    active,
                    requires_absence: true,
                    endpoint: record.endpoint.clone(),
                    endpoint_root: record.endpoint_root.clone(),
                    ftps: Some(binding),
                });
            } else {
                for path in &binding.paths {
                    candidates.push(ForwardStagingCandidate {
                        index: config.path().join(&entry.name),
                        stamp,
                        remote: true,
                        object: StagingObject::Path(path.clone()),
                        active,
                        requires_absence: true,
                        endpoint: record.endpoint.clone(),
                        endpoint_root: record.endpoint_root.clone(),
                        ftps: Some(binding.clone()),
                    });
                }
            }
        } else if let Some(path) = record.candidate {
            candidates.push(ForwardStagingCandidate {
                index: config.path().join(&entry.name),
                stamp,
                remote: record.remote,
                object: StagingObject::Path(path),
                active,
                requires_absence: true,
                endpoint: record.endpoint.clone(),
                endpoint_root: record.endpoint_root.clone(),
                ftps: None,
            });
        }
    }
    Ok(candidates)
}

pub(crate) struct StagingRecovery {
    pub(crate) operation: String,
    pub(crate) paths: Vec<String>,
    pub(crate) ftps_root: Option<(crate::remote::FtpsRootIdentity, [u8; 32])>,
    pub(crate) directory_stream_report: crate::directory_streams::DirectoryStreamReport,
    pub(crate) directory_dacl_report: crate::directory_dacl::DirectoryDaclReport,
    pub(crate) file_dacl_report: crate::file_dacl::FileDaclReport,
    pub(crate) file_dacl_recovery: bool,
    pub(crate) file_dacl_acknowledged: bool,
    pub(crate) file_dacl_acknowledged_paths: Vec<String>,
    pub(crate) file_dacl_resolved: Vec<crate::file_dacl::FileDaclOutcome>,
    pub(crate) created_directory_dacl_report:
        crate::created_directory_dacl::CreatedDirectoryDaclReport,
    pub(crate) created_directory_dacl_recovery: bool,
    pub(crate) before_children_recovery: crate::created_directory_dacl::BeforeChildrenRecovery,
    pub(crate) created_directory_dacl_acknowledged: bool,
    pub(crate) created_directory_dacl_acknowledged_paths: Vec<String>,
    pub(crate) created_directory_dacl_resolved:
        Vec<crate::created_directory_dacl::CreatedDirectoryDaclOutcome>,
    pub(crate) directory_dacl_acknowledged: bool,
    pub(crate) directory_dacl_recovery: bool,
    pub(crate) directory_dacl_acknowledged_paths: Vec<String>,
}

/// Unter der gemeinsamen Prozesssperre lesen, aber niemals allein aufgrund eines
/// alten Journals löschen oder einen alten Permit wiederbeleben. Ein laufendes
/// anderes Fenster hält seine zusätzliche Staging-Sperre und bleibt ausgeschlossen.
#[cfg(test)]
pub(crate) fn recover_queue(queue: &Path) -> io::Result<Vec<StagingRecovery>> {
    let config = RootHandle::open_nofollow(queue.parent().ok_or_else(|| {
        io::Error::other(tr("Queue ohne Elternordner", "Queue has no parent folder"))
    })?)?;
    recover_queue_beneath(queue, &config)
}

pub(crate) fn recover_queue_beneath(
    queue: &Path,
    config: &RootHandle,
) -> io::Result<Vec<StagingRecovery>> {
    inspect_queue_indices(queue, config, true)
}

/// Eine Meldung zu schließen darf keinen abgebrochenen Indexeintrag reparieren.
pub(crate) fn inspect_queue_indices(
    queue: &Path,
    config: &RootHandle,
    repair: bool,
) -> io::Result<Vec<StagingRecovery>> {
    if queue.parent() != Some(config.path()) || !config.is_current()? {
        return Err(io::Error::other(tr(
            "Queue-Recoveryordner wurde ausgetauscht",
            "The queue recovery folder was replaced",
        )));
    }
    if !config.has_exclusive_namespace()? {
        if crate::local_fs::list_beneath(config, config.path())?
            .iter()
            .any(|entry| {
                ((entry.name.starts_with(".stage.doppeldecker-stage-")
                    || entry.name.starts_with(".neighbor.doppeldecker-recovery-"))
                    && entry.name.ends_with(".recovery.json"))
                    || ((entry.name.starts_with(".file-dacl-v6-")
                        || entry.name.starts_with(".created-directory-dacl-v7-"))
                        && (entry.is_dir
                            || entry.name.ends_with(".json")
                            || entry.name.ends_with(".lease")))
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                tr(
                    "Recoveryindex verlor seinen gegen fremdes Schreiben geschützten Namensraum",
                    "The recovery index lost its namespace protected from other users’ writes",
                ),
            ));
        }
        return Ok(Vec::new());
    }
    let _lock = lock_intent_events(config)?;
    if repair {
        repair_intent_tail(config)?;
    }
    let named_stream_states = named_stream_journal(config)?;
    let directory_dacl_states = directory_dacl_journal(config)?;
    let mut recovered = Vec::new();
    let mut seen_directory_dacl = std::collections::BTreeSet::new();
    let mut directory_dacl_index_paths = std::collections::BTreeMap::<String, Vec<String>>::new();
    for entry in crate::local_fs::list_beneath(config, config.path())? {
        if entry.name.starts_with(".neighbor.doppeldecker-recovery-")
            && entry.name.ends_with(".recovery.json")
        {
            if !entry.is_file || entry.is_symlink {
                return Err(io::Error::other(tr(
                    "Temp-Recoveryindex ist keine reguläre Datei",
                    "The temporary file recovery index is not a regular file",
                )));
            }
            let mut data = Vec::new();
            crate::local_fs::open_read_beneath(config, &config.path().join(&entry.name))?
                .take(64 * 1024 + 1)
                .read_to_end(&mut data)?;
            if data.len() > 64 * 1024 {
                return Err(io::Error::other(tr(
                    "Temp-Recoveryindex überschreitet Größenlimit",
                    "The temporary file recovery index exceeds the size limit",
                )));
            }
            let mut record: NeighborRecord =
                serde_json::from_slice(&data).map_err(io::Error::other)?;
            if record.owner.queue != queue {
                continue;
            }
            validate_neighbor(&record, config.path())?;
            apply_named_stream_journal(&mut record, &named_stream_states)?;
            apply_directory_dacl_journal(&mut record, &directory_dacl_states)?;
            if record.stage_guard {
                let candidate = record.candidate.as_ref().ok_or_else(|| {
                    io::Error::other(tr(
                        "Stage-Creationguard ohne Kandidat",
                        "The staging creation guard has no candidate",
                    ))
                })?;
                let name = candidate.file_name().ok_or_else(|| {
                    io::Error::other(tr(
                        "Stage-Creationguard ohne Namen",
                        "The staging creation guard has no name",
                    ))
                })?;
                let mut index_name = name.to_os_string();
                index_name.push(".recovery.json");
                match crate::local_fs::stat_beneath(config, &config.path().join(index_name)) {
                    Ok(entry) if entry.is_file && !entry.is_symlink => continue,
                    Ok(_) => {
                        return Err(io::Error::other(tr(
                            "Stageindex wurde ausgetauscht",
                            "The staging index was replaced",
                        )))
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        if writer_active(config, &config.path().join(&entry.name), &record)? {
                            continue;
                        }
                    }
                    Err(error) => return Err(error),
                }
            }
            if let Some(binding) = &record.directory_dacl {
                seen_directory_dacl.insert(directory_dacl_key(&record)?);
                directory_dacl_index_paths
                    .entry(record.owner.operation.clone())
                    .or_default()
                    .push(
                        config
                            .path()
                            .join(&entry.name)
                            .to_string_lossy()
                            .into_owned(),
                    );
                recovered.push(StagingRecovery {
                    operation: record.owner.operation.clone(),
                    paths: vec![
                        binding.directory.to_string_lossy().into_owned(),
                        config
                            .path()
                            .join(&entry.name)
                            .to_string_lossy()
                            .into_owned(),
                    ],
                    ftps_root: None,
                    directory_stream_report: Default::default(),
                    directory_dacl_report: Default::default(),
                    file_dacl_report: Default::default(),
                    file_dacl_recovery: false,
                    file_dacl_acknowledged: false,
                    file_dacl_acknowledged_paths: Vec::new(),
                    file_dacl_resolved: Vec::new(),
                    created_directory_dacl_report: Default::default(),
                    created_directory_dacl_recovery: false,
                    before_children_recovery: Default::default(),
                    created_directory_dacl_acknowledged: false,
                    created_directory_dacl_acknowledged_paths: Vec::new(),
                    created_directory_dacl_resolved: Vec::new(),
                    directory_dacl_acknowledged: false,
                    directory_dacl_acknowledged_paths: Vec::new(),
                    directory_dacl_recovery: directory_dacl_states
                        .get(&directory_dacl_key(&record)?)
                        .is_none_or(|state| !state.closed),
                });
                continue;
            }
            if let Some(binding) = &record.named_stream {
                let mut paths = binding
                    .objects()
                    .iter()
                    .map(StagingObject::recovery_hint)
                    .collect::<Vec<_>>();
                paths.push(
                    config
                        .path()
                        .join(&entry.name)
                        .to_string_lossy()
                        .into_owned(),
                );
                recovered.push(StagingRecovery {
                    operation: record.owner.operation.clone(),
                    paths,
                    ftps_root: None,
                    directory_dacl_report: Default::default(),
                    file_dacl_report: Default::default(),
                    file_dacl_recovery: false,
                    file_dacl_acknowledged: false,
                    file_dacl_acknowledged_paths: Vec::new(),
                    file_dacl_resolved: Vec::new(),
                    created_directory_dacl_report: Default::default(),
                    created_directory_dacl_recovery: false,
                    before_children_recovery: Default::default(),
                    created_directory_dacl_acknowledged: false,
                    created_directory_dacl_acknowledged_paths: Vec::new(),
                    created_directory_dacl_resolved: Vec::new(),
                    directory_dacl_acknowledged: false,
                    directory_dacl_recovery: false,
                    directory_dacl_acknowledged_paths: Vec::new(),
                    directory_stream_report: named_stream_states
                        .get(&named_stream_key(&record)?)
                        .map_or_else(|| binding.report(), |state| state.report.clone()),
                });
                continue;
            }
            if let Some(binding) = record.ftps {
                validate_ftps_intent(&binding, &record.target)?;
                if record.owner.operation.len() != 32
                    || !record
                        .owner
                        .operation
                        .bytes()
                        .all(|byte| byte.is_ascii_hexdigit())
                {
                    return Err(io::Error::other(tr(
                        "Ungültiger FTPS-Intentowner",
                        "Invalid FTPS intent owner",
                    )));
                }
                let mut paths = binding.paths;
                paths.push(config.path().join(&entry.name));
                paths.push(record.target.clone());
                if binding.stou_name_unknown {
                    if let Some(parent) = record.target.parent() {
                        paths.push(parent.to_path_buf());
                    }
                }
                paths.sort();
                paths.dedup();
                recovered.push(StagingRecovery {
                    operation: record.owner.operation,
                    paths: paths
                        .iter()
                        .map(|path| path.to_string_lossy().into_owned())
                        .collect(),
                    ftps_root: Some((binding.roots[0].clone(), binding.account_digest)),
                    directory_stream_report: Default::default(),
                    directory_dacl_report: Default::default(),
                    file_dacl_report: Default::default(),
                    file_dacl_recovery: false,
                    file_dacl_acknowledged: false,
                    file_dacl_acknowledged_paths: Vec::new(),
                    file_dacl_resolved: Vec::new(),
                    created_directory_dacl_report: Default::default(),
                    created_directory_dacl_recovery: false,
                    before_children_recovery: Default::default(),
                    created_directory_dacl_acknowledged: false,
                    created_directory_dacl_acknowledged_paths: Vec::new(),
                    created_directory_dacl_resolved: Vec::new(),
                    directory_dacl_acknowledged: false,
                    directory_dacl_recovery: false,
                    directory_dacl_acknowledged_paths: Vec::new(),
                });
                continue;
            }
            if let Some(candidate) = record.candidate {
                let mut paths = vec![candidate.to_string_lossy().into_owned()];
                if !record.remote {
                    paths.push(apple_double(&candidate).to_string_lossy().into_owned());
                }
                paths.push(record.target.to_string_lossy().into_owned());
                recovered.push(StagingRecovery {
                    operation: record.owner.operation,
                    paths,
                    ftps_root: None,
                    directory_stream_report: Default::default(),
                    directory_dacl_report: Default::default(),
                    file_dacl_report: Default::default(),
                    file_dacl_recovery: false,
                    file_dacl_acknowledged: false,
                    file_dacl_acknowledged_paths: Vec::new(),
                    file_dacl_resolved: Vec::new(),
                    created_directory_dacl_report: Default::default(),
                    created_directory_dacl_recovery: false,
                    before_children_recovery: Default::default(),
                    created_directory_dacl_acknowledged: false,
                    created_directory_dacl_acknowledged_paths: Vec::new(),
                    created_directory_dacl_resolved: Vec::new(),
                    directory_dacl_acknowledged: false,
                    directory_dacl_recovery: false,
                    directory_dacl_acknowledged_paths: Vec::new(),
                });
            }
            continue;
        }
        if !entry.is_file
            || entry.is_symlink
            || !entry.name.starts_with(".stage.doppeldecker-stage-")
            || !entry.name.ends_with(".recovery.json")
        {
            continue;
        }
        let mut data = Vec::new();
        crate::local_fs::open_read_beneath(config, &config.path().join(&entry.name))?
            .take(64 * 1024 + 1)
            .read_to_end(&mut data)?;
        if data.len() > 64 * 1024 {
            return Err(io::Error::other(tr(
                "Staging-Recoveryindex überschreitet Größenlimit",
                "The staging recovery index exceeds the size limit",
            )));
        }
        let index: Journal = serde_json::from_slice(&data).map_err(io::Error::other)?;
        let Some(owner) = &index.owner else {
            continue;
        };
        if owner.queue != queue {
            continue;
        }
        if index.version != 1 || owner.operation.is_empty() {
            return Err(io::Error::other(tr(
                "Unbekannter Staging-Recoveryvertrag",
                "Unknown staging recovery contract",
            )));
        }
        let stage_path = &index.staging_identity.display_path;
        let mut recovery = StagingRecovery {
            operation: owner.operation.clone(),
            paths: Vec::new(),
            ftps_root: None,
            directory_stream_report: Default::default(),
            directory_dacl_report: Default::default(),
            file_dacl_report: Default::default(),
            file_dacl_recovery: false,
            file_dacl_acknowledged: false,
            file_dacl_acknowledged_paths: Vec::new(),
            file_dacl_resolved: Vec::new(),
            created_directory_dacl_report: Default::default(),
            created_directory_dacl_recovery: false,
            before_children_recovery: Default::default(),
            created_directory_dacl_acknowledged: false,
            created_directory_dacl_acknowledged_paths: Vec::new(),
            created_directory_dacl_resolved: Vec::new(),
            directory_dacl_acknowledged: false,
            directory_dacl_recovery: false,
            directory_dacl_acknowledged_paths: Vec::new(),
        };
        let validated = (|| -> io::Result<RootHandle> {
            let anchor = RootHandle::open_nofollow(&index.anchor_identity.display_path)?;
            if !anchor.is_private()?
                || crate::local_fs::root_identity_beneath(&anchor, anchor.path())?
                    != index.anchor_identity
            {
                return Err(io::Error::other(tr(
                    "Staging-Ankeridentität änderte sich",
                    "The staging anchor identity changed",
                )));
            }
            if stage_path.parent() != Some(anchor.path()) {
                return Err(io::Error::other(tr(
                    "Staging liegt außerhalb des manifestierten Ankers",
                    "The staging area is outside the anchor recorded in the manifest",
                )));
            }
            let stage = RootHandle::open_beneath(&anchor, stage_path)?;
            if !stage.is_private()?
                || crate::local_fs::root_identity_beneath(&stage, stage_path)?
                    != index.staging_identity
            {
                return Err(io::Error::other(tr(
                    "Staging-Identität änderte sich",
                    "The staging identity changed",
                )));
            }
            Ok(stage)
        })();
        let stage = match validated {
            Ok(stage) => stage,
            Err(_) => {
                recovery
                    .paths
                    .push(stage_path.to_string_lossy().into_owned());
                recovered.push(recovery);
                continue;
            }
        };
        let lease = match stage.open_child_rdwr_nofollow(OsStr::new("lease")) {
            Ok(file) => file,
            Err(_) => {
                // Ein Abbruch beim abschließenden Entfernen darf weder blindes
                // Aufräumen noch den Verlust des privaten Recoveryhinweises bewirken.
                recovery
                    .paths
                    .push(stage_path.to_string_lossy().into_owned());
                recovered.push(recovery);
                continue;
            }
        };
        if !crate::os_lock::try_lock_exclusive(&lease)? {
            continue;
        }
        let mut data = Vec::new();
        let journal_file =
            match crate::local_fs::open_read_beneath(&stage, &stage_path.join("journal.json")) {
                Ok(file) => file,
                Err(_) => {
                    recovery
                        .paths
                        .push(stage_path.to_string_lossy().into_owned());
                    recovered.push(recovery);
                    continue;
                }
            };
        journal_file.take(1024 * 1024 + 1).read_to_end(&mut data)?;
        if data.len() > 1024 * 1024 {
            return Err(io::Error::other(tr(
                "Stagingjournal überschreitet Größenlimit",
                "The staging journal exceeds the size limit",
            )));
        }
        let journal: Journal = serde_json::from_slice(&data).map_err(io::Error::other)?;
        if journal.version != index.version
            || journal.staging_identity != index.staging_identity
            || journal
                .owner
                .as_ref()
                .map(|owner| (&owner.queue, &owner.operation))
                != index
                    .owner
                    .as_ref()
                    .map(|owner| (&owner.queue, &owner.operation))
        {
            return Err(io::Error::other(tr(
                "Stagingjournal passt nicht zum Recoveryindex",
                "The staging journal does not match the recovery index",
            )));
        }
        for item in crate::local_fs::list_beneath(&stage, stage_path)? {
            if !matches!(
                item.name.as_str(),
                "journal.json" | "journal.next" | "lease"
            ) {
                recovery
                    .paths
                    .push(stage_path.join(item.name).to_string_lossy().into_owned());
            }
        }
        if recovery.paths.is_empty()
            && journal
                .actions
                .last()
                .is_none_or(|action| action.phase != "complete")
        {
            recovery
                .paths
                .push(stage_path.to_string_lossy().into_owned());
        }
        if !recovery.paths.is_empty() {
            recovered.push(recovery);
        }
    }
    // Ein einziger Ownerbeleg ersetzt bei bestätigtem Abschluss auch einen
    // älteren uncertain-Queuecheckpoint. Einzelne geschlossene Intents dürfen
    // dagegen keine andere noch offene DACL-Wirkung desselben Owners verdecken.
    let mut owner_reports = std::collections::BTreeMap::<
        String,
        (
            crate::directory_dacl::DirectoryDaclReport,
            bool,
            Vec<String>,
        ),
    >::new();
    for (key, state) in directory_dacl_states
        .iter()
        .filter(|(_, state)| state.record.owner.queue == queue)
    {
        let aggregate = owner_reports
            .entry(state.record.owner.operation.clone())
            .or_insert_with(|| (Default::default(), true, Vec::new()));
        aggregate.0.merge(&state.report);
        aggregate.1 &= state.closed;
        if !state.closed && !seen_directory_dacl.contains(key) {
            aggregate
                .2
                .push(state.record.target.to_string_lossy().into_owned());
        }
    }
    for (operation, (directory_dacl_report, directory_dacl_acknowledged, paths)) in owner_reports {
        let mut directory_dacl_acknowledged_paths = if directory_dacl_acknowledged {
            directory_dacl_states
                .values()
                .filter(|state| {
                    state.record.owner.queue == queue
                        && state.record.owner.operation == operation
                        && state.closed
                })
                .map(|state| state.record.target.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        if directory_dacl_acknowledged {
            directory_dacl_acknowledged_paths.extend(
                directory_dacl_index_paths
                    .remove(&operation)
                    .unwrap_or_default(),
            );
        }
        directory_dacl_acknowledged_paths.sort();
        directory_dacl_acknowledged_paths.dedup();
        recovered.push(StagingRecovery {
            operation,
            paths,
            ftps_root: None,
            directory_stream_report: Default::default(),
            directory_dacl_report,
            file_dacl_report: Default::default(),
            file_dacl_recovery: false,
            file_dacl_acknowledged: false,
            file_dacl_acknowledged_paths: Vec::new(),
            file_dacl_resolved: Vec::new(),
            created_directory_dacl_report: Default::default(),
            created_directory_dacl_recovery: false,
            before_children_recovery: Default::default(),
            created_directory_dacl_acknowledged: false,
            created_directory_dacl_acknowledged_paths: Vec::new(),
            created_directory_dacl_resolved: Vec::new(),
            directory_dacl_acknowledged,
            directory_dacl_recovery: !directory_dacl_acknowledged,
            directory_dacl_acknowledged_paths,
        });
    }
    if repair {
        recovered.extend(crate::file_dacl_registry::recover_queue(queue, config)?);
        recovered.extend(crate::created_directory_dacl_registry::recover_queue(
            queue, config,
        )?);
    } else {
        recovered.extend(crate::file_dacl_registry::inspect_queue(
            queue, config, false,
        )?);
        recovered.extend(crate::created_directory_dacl_registry::inspect_queue(
            queue, config, false,
        )?);
    }
    Ok(recovered)
}

#[cfg(test)]
#[path = "local_staging/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "local_staging_directory_dacl_tests.rs"]
mod directory_dacl_registry_tests;
