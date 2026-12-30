//! Persistente Baseline, Drei-Wege-Planung und Ausführung für bidirektionalen Sync.
//!
//! Dieses Modul erstellt vollständige, inhaltsgebundene Baumsichten, leitet daraus
//! gebundene Projektionen ab und führt sie über die atomare Einweg-Engine aus. Das
//! Laufjournal hält Teilcommits, Resume, Rollback und atomare Typwechsel so fest,
//! dass ein neuer Normalplan keinen unvollständigen Lauf überschreiben kann.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::i18n::{is_en, tr};
use crate::metadata::MetadataProfile;
use crate::metadata::{ForkKind, MetadataCapabilities, MetadataManifest, XattrValue};
use crate::path::validate_relative_path;
use crate::real_mode::RootIdentity;
use crate::vfs::{
    CompleteDirectoryListing, Entry, LocalRootIdentity, ProofListEntry, SparseRead, Vfs,
};

pub mod forward;
mod recovery;
#[cfg(any(windows, test))]
mod windows_exchange;

#[cfg(test)]
use recovery::finish_bidirectional_run_completion_using;
use recovery::reject_completed_run_recovery;
pub use recovery::{
    classify_bidirectional_run_recovery, discard_unchanged_bidirectional_run,
    finish_bidirectional_rollback_completion, finish_bidirectional_run_completion,
    load_bidirectional_run_journal, BidirectionalRunRecovery,
};

const LEGACY_BASELINE_VERSION: u32 = 1;
const BASELINE_VERSION: u32 = 2;
const MAX_BASELINE_BYTES: u64 = 64 * 1024 * 1024;
const LEGACY_RUN_JOURNAL_VERSION: u32 = 7;
const RUN_JOURNAL_VERSION: u32 = 8;
const MAX_RUN_JOURNAL_BYTES: u64 = 256 * 1024 * 1024;
const COPY_BUFFER_BYTES: usize = 128 * 1024;

/// Schreibgeschützte Sicht einer Gewinnerauswahl im Namespace des Ziels. Nicht
/// ausgewählte Pfade stammen aus dem Ziel und erscheinen der Einweg-Engine deshalb
/// bereits identisch; ausgewählte Pfade werden bytegenau aus der Gegenseite gelesen.
struct LocalProjectedVfs {
    source: Arc<dyn Vfs>,
    source_root: PathBuf,
    target: Arc<dyn Vfs>,
    target_root: PathBuf,
    selected: BTreeSet<PathBuf>,
    deleted: BTreeSet<PathBuf>,
    aliases: BTreeMap<PathBuf, PathBuf>,
    selection_digest: [u8; 32],
}

impl LocalProjectedVfs {
    fn new(
        source: Arc<dyn Vfs>,
        source_root: PathBuf,
        target: Arc<dyn Vfs>,
        target_root: PathBuf,
        selected: BTreeSet<PathBuf>,
        deleted: BTreeSet<PathBuf>,
    ) -> io::Result<Self> {
        Self::new_with_aliases(
            source,
            source_root,
            target,
            target_root,
            selected,
            deleted,
            BTreeMap::new(),
        )
    }

    fn new_with_aliases(
        source: Arc<dyn Vfs>,
        source_root: PathBuf,
        target: Arc<dyn Vfs>,
        target_root: PathBuf,
        selected: BTreeSet<PathBuf>,
        deleted: BTreeSet<PathBuf>,
        aliases: BTreeMap<PathBuf, PathBuf>,
    ) -> io::Result<Self> {
        if selected.is_empty() && deleted.is_empty() {
            return Err(invalid_input(tr(
                "Projektion benötigt mindestens einen Wirkungspfad",
                "Projection requires at least one affected path",
            )));
        }
        if selected.iter().any(|path| deleted.contains(path)) {
            return Err(invalid_input(tr(
                "Projektionspfad darf nicht zugleich gewählt und gelöscht sein",
                "A projection path cannot be both selected and deleted",
            )));
        }
        if aliases.keys().any(|path| !selected.contains(path)) {
            return Err(invalid_input(tr(
                "Alias muss zugleich ein ausgewählter Projektionspfad sein",
                "An alias must also be a selected projection path",
            )));
        }
        let mut hash = blake3::Hasher::new();
        hash.update(&[1]);
        for path in &selected {
            validate_projected_relative(path)?;
            let bytes = path.as_os_str().as_encoded_bytes();
            hash.update(&(bytes.len() as u64).to_be_bytes());
            hash.update(bytes);
        }
        for path in &deleted {
            validate_projected_relative(path)?;
            let bytes = path.as_os_str().as_encoded_bytes();
            hash.update(&[2]);
            hash.update(&(bytes.len() as u64).to_be_bytes());
            hash.update(bytes);
        }
        for (target, source) in &aliases {
            validate_projected_relative(source)?;
            hash.update(&[3]);
            for path in [target, source] {
                let bytes = path.as_os_str().as_encoded_bytes();
                hash.update(&(bytes.len() as u64).to_be_bytes());
                hash.update(bytes);
            }
        }
        Ok(Self {
            source,
            source_root,
            target,
            target_root,
            selected,
            deleted,
            aliases,
            selection_digest: *hash.finalize().as_bytes(),
        })
    }

    fn relative<'a>(&self, path: &'a Path) -> io::Result<&'a Path> {
        path.strip_prefix(&self.target_root).map_err(|_| {
            invalid_input(tr(
                "Pfad liegt außerhalb der projizierten Zielwurzel",
                "Path lies outside the projected target root",
            ))
        })
    }

    fn source_path(&self, relative: &Path) -> io::Result<PathBuf> {
        let relative = self
            .aliases
            .get(relative)
            .map(PathBuf::as_path)
            .unwrap_or(relative);
        if relative.as_os_str().is_empty() {
            return Ok(self.source_root.clone());
        }
        if self.source.is_local() {
            return Ok(self.source_root.join(relative));
        }
        Ok(crate::path::join_remote_path(
            &self.source_root,
            &crate::path::relative_path_string(relative)?,
        ))
    }

    fn uses_source(&self, relative: &Path) -> bool {
        self.selected.contains(relative)
    }

    fn has_selected_descendant(&self, relative: &Path) -> bool {
        self.selected
            .iter()
            .any(|selected| selected.starts_with(relative) && selected != relative)
    }

    fn is_deleted(&self, relative: &Path) -> bool {
        self.deleted.contains(relative)
    }

    fn has_deleted_descendant(&self, relative: &Path) -> bool {
        self.deleted
            .iter()
            .any(|deleted| deleted.starts_with(relative) && deleted != relative)
    }

    fn read_vfs_and_path<'a>(&'a self, path: &Path) -> io::Result<(&'a dyn Vfs, PathBuf)> {
        let relative = self.relative(path)?;
        if self.is_deleted(relative) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                tr(
                    "Pfad fehlt absichtlich in der Löschprojektion",
                    "Path is intentionally absent from the deletion projection",
                ),
            ));
        }
        if self.uses_source(relative) {
            Ok((self.source.as_ref(), self.source_path(relative)?))
        } else {
            Ok((self.target.as_ref(), path.to_path_buf()))
        }
    }

    fn read_only() -> io::Error {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            tr(
                "ProjectedVfs ist strikt schreibgeschützt",
                "ProjectedVfs is strictly read-only",
            ),
        )
    }
}

impl Vfs for LocalProjectedVfs {
    fn child_path(&self, parent: &Path, name: &str) -> PathBuf {
        self.target.child_path(parent, name)
    }

    fn supports_mode_write(&self) -> bool {
        false
    }

    fn supports_mtime_write(&self) -> bool {
        false
    }

    fn list(&self, path: &Path) -> io::Result<Vec<Entry>> {
        Ok(self
            .list_complete(path)?
            .entries
            .into_iter()
            .map(|listed| listed.entry)
            .collect())
    }

    fn list_complete(&self, path: &Path) -> io::Result<CompleteDirectoryListing> {
        let relative = self.relative(path)?;
        let uses_source = self.uses_source(relative);
        let has_selected_descendant = self.has_selected_descendant(relative);
        let has_deleted_descendant = self.has_deleted_descendant(relative);
        if !uses_source && !has_selected_descendant && !has_deleted_descendant {
            let target_listing = self.target.list_complete(path)?;
            if !target_listing.complete {
                return Err(invalid_data(tr(
                    "Projiziertes Ziellisting ist unvollständig",
                    "Projected target listing is incomplete",
                )));
            }
            return Ok(target_listing);
        }
        let source_listing = if uses_source || has_selected_descendant {
            let source_path = self.source_path(relative)?;
            let listing = self.source.list_complete(&source_path)?;
            if !listing.complete {
                return Err(invalid_data(tr(
                    "Projiziertes Quelllisting ist unvollständig",
                    "Projected source listing is incomplete",
                )));
            }
            Some(listing)
        } else {
            None
        };

        let target_listing = match self.target.list_complete(path) {
            Ok(listing) if listing.complete => Some(listing),
            Ok(_) => {
                return Err(invalid_data(tr(
                    "Projiziertes Ziellisting ist unvollständig",
                    "Projected target listing is incomplete",
                )));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound && uses_source => None,
            Err(error) => return Err(error),
        };

        let mut merged: BTreeMap<Vec<u8>, ProofListEntry> = target_listing
            .as_ref()
            .into_iter()
            .flat_map(|listing| listing.entries.iter().cloned())
            .map(|listed| (listed.raw_name.clone(), listed))
            .collect();
        let mut source_names = BTreeSet::new();
        if let Some(source_listing) = &source_listing {
            for listed in &source_listing.entries {
                let child = relative.join(&listed.entry.name);
                source_names.insert(listed.raw_name.clone());
                if self.uses_source(&child) || self.has_selected_descendant(&child) {
                    merged.insert(listed.raw_name.clone(), listed.clone());
                }
            }
        }
        for (target, source) in &self.aliases {
            if target.parent().unwrap_or_else(|| Path::new("")) != relative {
                continue;
            }
            let source_parent = source.parent().unwrap_or_else(|| Path::new(""));
            if source_parent != relative {
                // Unterhalb eines umbenannten Alias-Roots bleiben die Kindnamen
                // gleich. Das bereits auf den Quellordner abgebildete Listing fügt
                // sie normal ein; nur der umbenannte Root selbst braucht Injektion.
                if source.file_name() == target.file_name() {
                    continue;
                }
                return Err(invalid_data(tr(
                    "Verschachtelter Konfliktalias ändert einen Kindnamen",
                    "A nested conflict alias changes a child name",
                )));
            }
            let source_name = source.file_name().ok_or_else(|| {
                invalid_data(tr(
                    "Konfliktalias besitzt keinen Quellnamen",
                    "Conflict alias has no source name",
                ))
            })?;
            let target_name = target.file_name().ok_or_else(|| {
                invalid_data(tr(
                    "Konfliktalias besitzt keinen Zielnamen",
                    "Conflict alias has no target name",
                ))
            })?;
            let source_raw = source_name.as_encoded_bytes();
            let mut listed = source_listing
                .as_ref()
                .and_then(|listing| {
                    listing
                        .entries
                        .iter()
                        .find(|listed| listed.raw_name == source_raw)
                })
                .cloned()
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::Interrupted,
                        tr(
                            "Quelle des Konfliktalias fehlt im vollständigen Listing",
                            "Conflict alias source is missing from the complete listing",
                        ),
                    )
                })?;
            let target_name = target_name.to_str().ok_or_else(|| {
                invalid_data(tr(
                    "Konfliktalias ist nicht verlustfrei UTF-8",
                    "Conflict alias cannot be represented losslessly in UTF-8",
                ))
            })?;
            listed.entry.name = target_name.to_owned();
            listed.raw_name = target_name.as_bytes().to_vec();
            source_names.insert(listed.raw_name.clone());
            merged.insert(listed.raw_name.clone(), listed);
        }
        merged.retain(|_, listed| !self.is_deleted(&relative.join(&listed.entry.name)));
        for selected in self
            .selected
            .iter()
            .filter(|item| item.starts_with(relative))
        {
            let remainder = selected.strip_prefix(relative).map_err(|_| {
                invalid_data(tr(
                    "Projektionsauswahl verlor ihren Elternpfad",
                    "Projection selection lost its parent path",
                ))
            })?;
            let Some(first) = remainder.components().next() else {
                continue;
            };
            let raw = first.as_os_str().as_encoded_bytes();
            if !source_names.contains(raw) {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    tr(
                        "Ausgewählter Quellpfad fehlt im vollständigen Listing",
                        "Selected source path is missing from the complete listing",
                    ),
                ));
            }
        }

        let mut token_hash = blake3::Hasher::new();
        token_hash.update(&[1]);
        token_hash.update(&self.selection_digest);
        token_hash.update(relative.as_os_str().as_encoded_bytes());
        encode_optional_bytes(
            &mut token_hash,
            target_listing
                .as_ref()
                .and_then(|listing| listing.provider_token.as_deref()),
        );
        encode_optional_bytes(
            &mut token_hash,
            source_listing
                .as_ref()
                .and_then(|listing| listing.provider_token.as_deref()),
        );
        Ok(CompleteDirectoryListing {
            entries: merged.into_values().collect(),
            provider_token: Some(token_hash.finalize().as_bytes().to_vec()),
            complete: true,
        })
    }

    fn stat(&self, path: &Path) -> io::Result<Entry> {
        let (vfs, mapped) = self.read_vfs_and_path(path)?;
        vfs.stat(&mapped)
    }

    fn exists(&self, path: &Path) -> bool {
        self.stat(path).is_ok()
    }

    fn create_dir_all(&self, _path: &Path) -> io::Result<()> {
        Err(Self::read_only())
    }

    fn create_dir(&self, _path: &Path) -> io::Result<()> {
        Err(Self::read_only())
    }

    fn open_read(&self, path: &Path) -> io::Result<Box<dyn Read + Send>> {
        let (vfs, mapped) = self.read_vfs_and_path(path)?;
        vfs.open_read(&mapped)
    }

    fn open_write(&self, _path: &Path) -> io::Result<Box<dyn Write + Send>> {
        Err(Self::read_only())
    }

    fn open_write_new(&self, _path: &Path) -> io::Result<Box<dyn Write + Send>> {
        Err(Self::read_only())
    }

    fn open_sparse_read(&self, path: &Path) -> io::Result<Box<dyn SparseRead>> {
        let (vfs, mapped) = self.read_vfs_and_path(path)?;
        vfs.open_sparse_read(&mapped)
    }

    fn sync_file(&self, _path: &Path) -> io::Result<()> {
        Err(Self::read_only())
    }

    fn sync_dir(&self, _path: &Path) -> io::Result<()> {
        Err(Self::read_only())
    }

    fn set_mtime(&self, _path: &Path, _mtime: i64) -> io::Result<()> {
        Err(Self::read_only())
    }

    fn set_mode(&self, _path: &Path, _mode: u32) -> io::Result<()> {
        Err(Self::read_only())
    }

    fn metadata_capabilities(&self, root: &Path) -> io::Result<MetadataCapabilities> {
        let (vfs, mapped) = self.read_vfs_and_path(root)?;
        vfs.metadata_capabilities(&mapped)
    }

    fn metadata_manifest(&self, path: &Path) -> io::Result<MetadataManifest> {
        let (vfs, mapped) = self.read_vfs_and_path(path)?;
        vfs.metadata_manifest(&mapped)
    }

    fn read_xattrs(&self, path: &Path) -> io::Result<Vec<XattrValue>> {
        let (vfs, mapped) = self.read_vfs_and_path(path)?;
        vfs.read_xattrs(&mapped)
    }

    fn open_fork_read(&self, path: &Path, kind: ForkKind) -> io::Result<Box<dyn Read + Send>> {
        let (vfs, mapped) = self.read_vfs_and_path(path)?;
        vfs.open_fork_read(&mapped, kind)
    }

    fn open_named_stream_read(&self, path: &Path, name: &[u8]) -> io::Result<Box<dyn Read + Send>> {
        let (vfs, mapped) = self.read_vfs_and_path(path)?;
        vfs.open_named_stream_read(&mapped, name)
    }

    fn remove_file(&self, _path: &Path) -> io::Result<()> {
        Err(Self::read_only())
    }

    fn remove_dir_all(&self, _path: &Path) -> io::Result<()> {
        Err(Self::read_only())
    }

    fn rename(&self, _from: &Path, _to: &Path) -> io::Result<()> {
        Err(Self::read_only())
    }

    fn rename_noreplace(&self, _from: &Path, _to: &Path) -> io::Result<()> {
        Err(Self::read_only())
    }

    fn anchored_root(&self) -> Option<&Path> {
        self.target.anchored_root()
    }

    fn anchored_identity(&self) -> Option<(u64, u64)> {
        self.target.anchored_identity()
    }

    fn anchor_is_current(&self) -> io::Result<bool> {
        Ok(self.source.anchor_is_current()? && self.target.anchor_is_current()?)
    }

    fn local_root_identity(&self, path: &Path) -> io::Result<LocalRootIdentity> {
        self.target.local_root_identity(path)
    }

    fn root_identity(&self, path: &Path) -> io::Result<RootIdentity> {
        // Die Projektion lebt im Namespace des Ziels. Der Selektionsdigest steckt
        // zusätzlich im vollständigen Listingtoken; die Provider-/Sitzungsidentität
        // selbst muss deshalb exakt die echte Zielwurzel bleiben.
        self.target.root_identity(path)
    }

    fn available_bytes(&self, path: &Path) -> io::Result<u64> {
        self.target.available_bytes(path)
    }
}

fn validate_projected_relative(path: &Path) -> io::Result<()> {
    validate_relative_path(path)
}

/// Grenzen verhindern, dass ein unerwartet großer oder zyklisch wirkender Provider
/// den Prozess während einer vermeintlich lesenden Vorschau erschöpft.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnapshotLimits {
    pub max_entries: u64,
    pub max_depth: usize,
    pub max_file_bytes: u64,
    pub max_total_bytes: u64,
}

impl Default for SnapshotLimits {
    fn default() -> Self {
        Self {
            max_entries: 2_000_000,
            max_depth: 256,
            max_file_bytes: 16 * 1024 * 1024 * 1024 * 1024,
            max_total_bytes: 64 * 1024 * 1024 * 1024 * 1024,
        }
    }
}

/// Zufällige, dauerhaft stabile Identität eines Sync-Paars.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PairId(pub [u8; 16]);

impl PairId {
    pub fn generate() -> io::Result<Self> {
        let mut value = [0_u8; 16];
        getrandom::fill(&mut value).map_err(|error| io::Error::other(error.to_string()))?;
        if value == [0; 16] {
            return Err(invalid_data(tr(
                "Zufallsgenerator lieferte eine leere Paar-ID",
                "Random generator returned an empty pair ID",
            )));
        }
        Ok(Self(value))
    }

    /// Stabile ID für ein bisher unregistriertes Paar in einer lesenden Vorschau.
    pub fn preview_for_key(key: &str) -> Self {
        let mut hash = blake3::Hasher::new();
        hash.update(b"doppeldecker-preview-pair-v1");
        hash.update(key.as_bytes());
        Self(hash.finalize().as_bytes()[..16].try_into().unwrap())
    }

    fn validate(self) -> io::Result<()> {
        if self.0 == [0; 16] {
            Err(invalid_data(tr(
                "Paar-ID darf nicht leer sein",
                "Pair ID must not be empty",
            )))
        } else {
            Ok(())
        }
    }
}

/// Dauerhafte, geheimnisfreie Bindung eines Endpunkts. Kurzlebige Sitzungswerte sind
/// absichtlich nur Teil von [`TreeSnapshot::root_identity`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "provider", content = "identity", rename_all = "snake_case")]
pub enum EndpointBinding {
    Local(LocalEndpointBinding),
    Sftp(RemoteEndpointBinding),
    Ftps(RemoteEndpointBinding),
    WebDav(RemoteEndpointBinding),
    Smb(RemoteEndpointBinding),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalEndpointBinding {
    pub canonical_root: PathBuf,
    pub device: u64,
    pub inode: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inode_high: Option<u64>,
    pub fsid: Vec<u8>,
    pub volume_id: Option<[u8; 16]>,
    pub fs_type: String,
}

/// Provider-spezifische öffentliche Felder werden kanonisch serialisiert und als
/// Digest gebunden. Das DTO nimmt absichtlich keine Zugangsdatenreferenz an.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteEndpointBinding {
    #[serde(default = "legacy_endpoint_binding_schema")]
    pub schema_version: u32,
    pub canonical_root: String,
    pub account_digest: [u8; 32],
    pub public_identity_digest: [u8; 32],
}

/// Exakte Serialisierungsform der vor Schemafeld-Einführung geschriebenen
/// Endpunktbindungen. Serde-Defaults reparieren das Lesen, dürfen aber den
/// historischen Digest nicht nachträglich um ein neues Feld erweitern.
#[derive(Serialize)]
#[serde(tag = "provider", content = "identity", rename_all = "snake_case")]
enum LegacyEndpointBindingRef<'a> {
    Local(&'a LocalEndpointBinding),
    Sftp(LegacyRemoteEndpointBindingRef<'a>),
    Ftps(LegacyRemoteEndpointBindingRef<'a>),
    WebDav(LegacyRemoteEndpointBindingRef<'a>),
    Smb(LegacyRemoteEndpointBindingRef<'a>),
}

#[derive(Clone, Copy, Serialize)]
struct LegacyRemoteEndpointBindingRef<'a> {
    canonical_root: &'a str,
    account_digest: [u8; 32],
    public_identity_digest: [u8; 32],
}

impl<'a> LegacyEndpointBindingRef<'a> {
    fn new(binding: &'a EndpointBinding) -> Self {
        let remote = |value: &'a RemoteEndpointBinding| LegacyRemoteEndpointBindingRef {
            canonical_root: &value.canonical_root,
            account_digest: value.account_digest,
            public_identity_digest: value.public_identity_digest,
        };
        match binding {
            EndpointBinding::Local(value) => Self::Local(value),
            EndpointBinding::Sftp(value) => Self::Sftp(remote(value)),
            EndpointBinding::Ftps(value) => Self::Ftps(remote(value)),
            EndpointBinding::WebDav(value) => Self::WebDav(remote(value)),
            EndpointBinding::Smb(value) => Self::Smb(remote(value)),
        }
    }
}

const fn legacy_endpoint_binding_schema() -> u32 {
    1
}

impl EndpointBinding {
    pub fn local(identity: &RootIdentity) -> io::Result<Self> {
        let RootIdentity::Local(identity) = identity else {
            return Err(invalid_input(tr(
                "Root-Identität ist nicht lokal",
                "Root identity is not local",
            )));
        };
        Ok(Self::Local(LocalEndpointBinding {
            canonical_root: identity.display_path.clone(),
            device: identity.device,
            inode: identity.inode,
            inode_high: identity.inode_high,
            fsid: identity.mount.fsid.clone(),
            volume_id: identity.mount.volume_id,
            fs_type: identity.mount.fs_type.clone(),
        }))
    }

    /// Baut die dauerhafte, geheimnisfreie Bindung aus einer frischen Remote-
    /// Rootidentität. Sitzungsgeneration und kurzlebige Tree-IDs bleiben bewusst
    /// draußen; Konto, Serveridentität und konkreter virtueller Root bleiben gebunden.
    pub fn remote(identity: &RootIdentity, account_digest: [u8; 32]) -> io::Result<Self> {
        if account_digest == [0; 32] {
            return Err(invalid_data(tr(
                "Remote-Kontodigest darf nicht leer sein",
                "Remote account digest must not be empty",
            )));
        }
        let (schema_version, canonical_root, public_identity_digest) = match identity {
            RootIdentity::Sftp(value) => {
                value.validate()?;
                let public = serializable_digest(&(1_u32, "sftp", &value.server))?;
                (1, value.virtual_root.clone(), public)
            }
            RootIdentity::Ftps(value) => {
                value.validate()?;
                let public = serializable_digest(&(2_u32, "ftps", &value.server))?;
                (2, value.virtual_root.clone(), public)
            }
            RootIdentity::WebDav(value) => {
                value.validate()?;
                if value.server.account_digest != account_digest {
                    return Err(invalid_data(tr(
                        "WebDAV-Kontodigest passt nicht zur Serveridentität",
                        "WebDAV account digest does not match the server identity",
                    )));
                }
                let public = serializable_digest(&(2_u32, "webdav", &value.server))?;
                (2, value.virtual_root.clone(), public)
            }
            RootIdentity::Smb(value) => {
                value.validate()?;
                if value.server.account_digest != account_digest {
                    return Err(invalid_data(tr(
                        "SMB-Kontodigest passt nicht zur Serveridentität",
                        "SMB account digest does not match the server identity",
                    )));
                }
                let public = serializable_digest(&(1_u32, "smb", &value.server))?;
                (1, value.virtual_root.clone(), public)
            }
            RootIdentity::Local(_) => {
                return Err(invalid_input(tr(
                    "Root-Identität ist nicht remote",
                    "Root identity is not remote",
                )));
            }
        };
        let value = RemoteEndpointBinding {
            schema_version,
            canonical_root,
            account_digest,
            public_identity_digest,
        };
        let result = match identity {
            RootIdentity::Sftp(_) => Self::Sftp(value),
            RootIdentity::Ftps(_) => Self::Ftps(value),
            RootIdentity::WebDav(_) => Self::WebDav(value),
            RootIdentity::Smb(_) => Self::Smb(value),
            RootIdentity::Local(_) => unreachable!("oben bereits abgelehnt"),
        };
        result.validate()?;
        Ok(result)
    }

    fn validate(&self) -> io::Result<()> {
        match self {
            Self::Local(value) => {
                if !value.canonical_root.is_absolute()
                    || value.fsid.is_empty()
                    || value.fs_type.is_empty()
                {
                    return Err(invalid_data(tr(
                        "Lokale Endpunktbindung ist unvollständig",
                        "Local endpoint binding is incomplete",
                    )));
                }
            }
            Self::Sftp(value) | Self::Ftps(value) | Self::WebDav(value) | Self::Smb(value) => {
                if value.canonical_root.is_empty()
                    || !matches!(value.schema_version, 1 | 2)
                    || value.account_digest == [0; 32]
                    || value.public_identity_digest == [0; 32]
                {
                    return Err(invalid_data(tr(
                        "Remote-Endpunktbindung ist unvollständig",
                        "Remote endpoint binding is incomplete",
                    )));
                }
            }
        }
        Ok(())
    }
}

fn serializable_digest(value: &impl Serialize) -> io::Result<[u8; 32]> {
    serde_json::to_vec(value)
        .map(|payload| *blake3::hash(&payload).as_bytes())
        .map_err(io::Error::other)
}

/// Bytegenauer relativer Pfad. Die Komponentenform schließt absolute Pfade und
/// Mehrdeutigkeiten durch Trennzeichen aus.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct BinaryRelativePath(pub Vec<Vec<u8>>);

impl BinaryRelativePath {
    fn validate(&self) -> io::Result<()> {
        if self.0.is_empty() || self.0.len() > 256 {
            return Err(invalid_data(tr(
                "Relativer Pfad hat eine ungültige Tiefe",
                "Relative path has an invalid depth",
            )));
        }
        for component in &self.0 {
            if component.is_empty()
                || component == b"."
                || component == b".."
                || component.contains(&0)
                || component.contains(&b'/')
            {
                return Err(invalid_data(tr(
                    "Relativer Pfad enthält eine ungültige Komponente",
                    "Relative path contains an invalid component",
                )));
            }
        }
        Ok(())
    }

    pub fn display_lossy(&self) -> String {
        self.0
            .iter()
            .map(|part| String::from_utf8_lossy(part))
            .collect::<Vec<_>>()
            .join("/")
    }

    fn to_path_buf(&self) -> io::Result<PathBuf> {
        self.validate()?;
        let mut path = PathBuf::new();
        for component in &self.0 {
            let component = std::str::from_utf8(component).map_err(|_| {
                invalid_data(tr(
                    "Projektionspfad ist nicht verlustfrei UTF-8",
                    "Projection path cannot be represented losslessly in UTF-8",
                ))
            })?;
            path.push(component);
        }
        validate_projected_relative(&path)?;
        Ok(path)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotEntryKind {
    File,
    Directory,
}

/// Vollständiger semantischer Zustand eines Pfads. `mtime` und Provider-ID dienen
/// der Diagnose bzw. zusätzlichen Drift-Erkennung, nicht der Gewinnerwahl.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotEntry {
    pub kind: SnapshotEntryKind,
    pub size: u64,
    pub mtime: Option<i64>,
    pub content_digest: Option<[u8; 32]>,
    pub metadata_digest: [u8; 32],
    pub provider_id: Option<Vec<u8>>,
    pub entry_digest: [u8; 32],
}

impl SnapshotEntry {
    fn validate(&self) -> io::Result<()> {
        if (self.kind == SnapshotEntryKind::File) != self.content_digest.is_some() {
            return Err(invalid_data(tr(
                "Inhaltsdigest passt nicht zum Eintragstyp",
                "Content digest does not match the entry type",
            )));
        }
        if self.entry_digest != self.canonical_digest() {
            return Err(invalid_data(tr(
                "Eintragsdigest ist ungültig",
                "Entry digest is invalid",
            )));
        }
        Ok(())
    }

    fn semantically_equal(&self, other: &Self) -> bool {
        self.kind == other.kind
            // Verzeichnisgrößen sind provider- und dateisystemspezifische
            // Verwaltungswerte. Nur die rekursiv gebundenen Kinder bestimmen den
            // Inhalt eines Ordners; Dateigrößen bleiben dagegen semantisch.
            && (self.kind == SnapshotEntryKind::Directory || self.size == other.size)
            && self.content_digest == other.content_digest
            && self.metadata_digest == other.metadata_digest
    }

    fn canonical_digest(&self) -> [u8; 32] {
        let mut hash = blake3::Hasher::new();
        hash.update(&[
            1,
            match self.kind {
                SnapshotEntryKind::File => 1,
                SnapshotEntryKind::Directory => 2,
            },
        ]);
        hash.update(&self.size.to_be_bytes());
        encode_optional_bytes(
            &mut hash,
            self.content_digest.as_ref().map(|value| value.as_slice()),
        );
        hash.update(&self.metadata_digest);
        *hash.finalize().as_bytes()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotRecord {
    pub path: BinaryRelativePath,
    pub entry: SnapshotEntry,
}

/// Unveränderliche, vollständig gelesene Baumsicht eines Endpunkts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeSnapshot {
    pub root_identity: RootIdentity,
    pub metadata_profile: MetadataProfile,
    pub entries: Vec<SnapshotRecord>,
    // Nur die Eltern merken. Sicherungsinhalte gehören weder in die Baseline
    // noch in eine Projektion. Der leere Satz erhält alte Journal-Digests.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub protected_parents: BTreeSet<BinaryRelativePath>,
    pub total_file_bytes: u64,
    pub snapshot_digest: [u8; 32],
}

impl TreeSnapshot {
    fn validate(&self) -> io::Result<()> {
        if self.metadata_profile != MetadataProfile::Portable {
            return Err(invalid_data(tr(
                "Bidirektionaler Snapshot verwendet kein portables Metadatenprofil",
                "Bidirectional snapshot does not use a portable metadata profile",
            )));
        }
        validate_records(&self.entries)?;
        let total_file_bytes = self.entries.iter().try_fold(0_u64, |total, record| {
            if record.entry.kind == SnapshotEntryKind::File {
                total.checked_add(record.entry.size).ok_or_else(|| {
                    invalid_data(tr(
                        "Snapshot-Dateisumme läuft über",
                        "Total snapshot file size overflowed",
                    ))
                })
            } else {
                Ok(total)
            }
        })?;
        if self.total_file_bytes != total_file_bytes {
            return Err(invalid_data(tr(
                "Snapshot-Dateisumme ist ungültig",
                "Total snapshot file size is invalid",
            )));
        }
        if self.snapshot_digest
            != snapshot_digest(
                self.metadata_profile,
                &self.entries,
                &self.protected_parents,
            )
        {
            return Err(invalid_data(tr(
                "Snapshot-Digest ist ungültig",
                "Snapshot digest is invalid",
            )));
        }
        Ok(())
    }

    fn map(&self) -> BTreeMap<&BinaryRelativePath, &SnapshotEntry> {
        self.entries
            .iter()
            .map(|record| (&record.path, &record.entry))
            .collect()
    }
}

/// Erstellt einen vollständigen lesenden Snapshot. Jeder unsichere Eintrag bricht den
/// gesamten Scan ab; eine partielle Sicht wird niemals als Planbasis ausgegeben.
pub fn build_tree_snapshot(
    vfs: &dyn Vfs,
    root: &Path,
    metadata_profile: MetadataProfile,
    limits: SnapshotLimits,
) -> io::Result<TreeSnapshot> {
    build_tree_snapshot_with_options(vfs, root, metadata_profile, limits, false)
}

/// Interner Scanmodus für das Verwerfen unveränderter Altjournale, die vor dem
/// Ausschluss von `.doppeldecker-quarantine` gespeichert wurden: Nur so lässt
/// sich der unveränderte Alt-Digest einschließlich des Quarantäne-Teilbaums
/// bytegenau beweisen.
fn build_tree_snapshot_with_quarantine(
    vfs: &dyn Vfs,
    root: &Path,
    metadata_profile: MetadataProfile,
    limits: SnapshotLimits,
) -> io::Result<TreeSnapshot> {
    build_tree_snapshot_with_options(vfs, root, metadata_profile, limits, true)
}

fn build_tree_snapshot_with_options(
    vfs: &dyn Vfs,
    root: &Path,
    metadata_profile: MetadataProfile,
    limits: SnapshotLimits,
    include_quarantine: bool,
) -> io::Result<TreeSnapshot> {
    crate::sync::exclude::validate_not_quarantine_target(root)?;
    if crate::resumable_copy::is_stage_path(root) {
        return Err(invalid_data(tr(
            "Arbeitsordner einer fortsetzbaren Kopie sind keine Sync-Endpunkte",
            "Working folders for resumable copies cannot be used as sync endpoints",
        )));
    }
    if metadata_profile != MetadataProfile::Portable {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            tr(
                "Native bidirektionale Profile benötigen den symmetrischen Fähigkeitsvertrag",
                "Native bidirectional profiles require symmetric capabilities",
            ),
        ));
    }
    let identity_before = vfs.root_identity(root).map_err(|error| {
        crate::error::with_recovery_context(
            crate::coded_error(
                error.kind(),
                crate::error_code(&error),
                if is_en() {
                    format!("Could not read the root identity before the scan: {error}")
                } else {
                    format!("Root-Identität vor dem Scan konnte nicht gelesen werden: {error}")
                },
            ),
            &[&error],
            &[],
        )
    })?;
    let mut state = ScanState {
        limits,
        include_quarantine,
        records: Vec::new(),
        total_file_bytes: 0,
        protected_parents: BTreeSet::new(),
    };
    scan_directory(vfs, root, &[], &mut state)?;
    let identity_after = vfs.root_identity(root).map_err(|error| {
        crate::error::with_recovery_context(
            crate::coded_error(
                error.kind(),
                crate::error_code(&error),
                if is_en() {
                    format!("Could not read the root identity after the scan: {error}")
                } else {
                    format!("Root-Identität nach dem Scan konnte nicht gelesen werden: {error}")
                },
            ),
            &[&error],
            &[],
        )
    })?;
    if identity_before != identity_after {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            tr(
                "Root-Identität änderte sich während des bidirektionalen Scans",
                "Root identity changed during the bidirectional scan",
            ),
        ));
    }
    state
        .records
        .sort_by(|left, right| left.path.cmp(&right.path));
    validate_records(&state.records)?;
    let digest = snapshot_digest(metadata_profile, &state.records, &state.protected_parents);
    Ok(TreeSnapshot {
        root_identity: identity_before,
        metadata_profile,
        entries: state.records,
        protected_parents: state.protected_parents,
        total_file_bytes: state.total_file_bytes,
        snapshot_digest: digest,
    })
}

struct ScanState {
    limits: SnapshotLimits,
    include_quarantine: bool,
    records: Vec<SnapshotRecord>,
    total_file_bytes: u64,
    protected_parents: BTreeSet<BinaryRelativePath>,
}

fn scan_directory(
    vfs: &dyn Vfs,
    physical: &Path,
    relative: &[Vec<u8>],
    state: &mut ScanState,
) -> io::Result<()> {
    if relative.len() > state.limits.max_depth {
        return Err(invalid_data(tr(
            "Bidirektionaler Scan überschreitet die maximale Pfadtiefe",
            "Bidirectional scan exceeds the maximum path depth",
        )));
    }
    let listing = vfs.list_complete(physical).map_err(|error| {
        crate::error::with_recovery_context(
            crate::coded_error(
                error.kind(),
                crate::error_code(&error),
                if is_en() {
                    format!("Could not read the complete directory listing: {error}")
                } else {
                    format!("Verzeichnisliste konnte nicht vollständig gelesen werden: {error}")
                },
            ),
            &[&error],
            &[],
        )
    })?;
    if !listing.complete {
        return Err(invalid_data(tr(
            "Provider bestätigte die Verzeichnisliste nicht als vollständig",
            "Provider did not confirm that the directory listing was complete",
        )));
    }
    let listing_token_before = listing.provider_token;
    let mut entries = listing.entries;
    entries.sort_by(|left, right| left.raw_name.cmp(&right.raw_name));
    if entries
        .windows(2)
        .any(|pair| pair[0].raw_name == pair[1].raw_name)
    {
        return Err(invalid_data(tr(
            "Verzeichnisliste enthält doppelte rohe Namen",
            "Directory listing contains duplicate raw names",
        )));
    }
    let listing_before = canonical_listing_digest(&entries);
    for listed in entries {
        validate_listed_entry(&listed)?;
        if !state.include_quarantine
            && crate::sync::exclude::is_quarantine_dir_name(&listed.entry.name)
        {
            if !relative.is_empty() {
                state
                    .protected_parents
                    .insert(BinaryRelativePath(relative.to_vec()));
            }
            continue;
        }
        if state.records.len() as u64 >= state.limits.max_entries {
            return Err(invalid_data(tr(
                "Bidirektionaler Scan überschreitet die Pfadgrenze",
                "Bidirectional scan exceeds the path limit",
            )));
        }
        let mut child_relative = relative.to_vec();
        child_relative.push(listed.raw_name.clone());
        let relative_path = BinaryRelativePath(child_relative.clone());
        relative_path.validate()?;
        let child = vfs.child_path(physical, &listed.entry.name);
        let content_digest = if listed.entry.is_file {
            if listed.entry.size > state.limits.max_file_bytes {
                return Err(invalid_data(tr(
                    "Datei überschreitet die bidirektionale Scangrenze",
                    "File exceeds the bidirectional scan limit",
                )));
            }
            state.total_file_bytes = state
                .total_file_bytes
                .checked_add(listed.entry.size)
                .ok_or_else(|| {
                    invalid_data(tr("Dateisumme läuft über", "Total file size overflowed"))
                })?;
            if state.total_file_bytes > state.limits.max_total_bytes {
                return Err(invalid_data(tr(
                    "Bidirektionaler Scan überschreitet die Bytegrenze",
                    "Bidirectional scan exceeds the byte limit",
                )));
            }
            Some(hash_file_stable(vfs, &child, &listed.entry)?)
        } else {
            None
        };
        let kind = if listed.entry.is_file {
            SnapshotEntryKind::File
        } else {
            SnapshotEntryKind::Directory
        };
        let metadata_digest = portable_metadata_digest(listed.entry.mode);
        let mut snapshot = SnapshotEntry {
            kind,
            size: listed.entry.size,
            mtime: listed.entry.mtime,
            content_digest,
            metadata_digest,
            provider_id: listed.provider_token,
            entry_digest: [0; 32],
        };
        snapshot.entry_digest = snapshot.canonical_digest();
        state.records.push(SnapshotRecord {
            path: relative_path,
            entry: snapshot,
        });
        if listed.entry.is_dir {
            scan_directory(vfs, &child, &child_relative, state)?;
        }
    }
    // Ein zweites Listing nach allen Kindscans schließt die Lücke, in der parallel
    // ein neuer Name auftauchen oder verschwinden könnte. Die spätere Ausführung
    // wiederholt zusätzlich den ganzen Snapshot und bindet dessen Digest.
    let final_listing = vfs.list_complete(physical)?;
    if !final_listing.complete {
        return Err(invalid_data(tr(
            "Provider bestätigte das abschließende Verzeichnislisting nicht",
            "Provider did not confirm the final directory listing",
        )));
    }
    let mut final_entries = final_listing.entries;
    final_entries.sort_by(|left, right| left.raw_name.cmp(&right.raw_name));
    if final_entries
        .windows(2)
        .any(|pair| pair[0].raw_name == pair[1].raw_name)
    {
        return Err(invalid_data(tr(
            "Abschließendes Verzeichnislisting enthält doppelte rohe Namen",
            "Final directory listing contains duplicate raw names",
        )));
    }
    for listed in &final_entries {
        validate_listed_entry(listed)?;
    }
    if final_listing.provider_token != listing_token_before
        || canonical_listing_digest(&final_entries) != listing_before
    {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            if is_en() {
                format!("Folder changed during the snapshot: {}", physical.display())
            } else {
                format!(
                    "Verzeichnis änderte sich während des Snapshots: {}",
                    physical.display()
                )
            },
        ));
    }
    Ok(())
}

fn canonical_listing_digest(entries: &[ProofListEntry]) -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    hash.update(&[1]);
    for listed in entries {
        hash.update(&(listed.raw_name.len() as u64).to_be_bytes());
        hash.update(&listed.raw_name);
        hash.update(&[
            u8::from(listed.entry.is_file),
            u8::from(listed.entry.is_dir),
            u8::from(listed.entry.is_symlink),
        ]);
        hash.update(&listed.entry.size.to_be_bytes());
        hash.update(&listed.entry.mtime.unwrap_or(i64::MIN).to_be_bytes());
        hash.update(&listed.entry.mode.unwrap_or(u32::MAX).to_be_bytes());
        encode_optional_bytes(&mut hash, listed.provider_token.as_deref());
    }
    *hash.finalize().as_bytes()
}

fn validate_listed_entry(listed: &ProofListEntry) -> io::Result<()> {
    if !listed.safely_decoded || listed.entry.name.as_bytes() != listed.raw_name {
        return Err(invalid_data(tr(
            "Dateiname ist nicht verlustfrei als UTF-8 gebunden",
            "File name cannot be represented losslessly in UTF-8",
        )));
    }
    if listed.entry.is_symlink || listed.entry.is_dir == listed.entry.is_file {
        return Err(invalid_data(tr(
            "Symlink, Spezialdatei oder mehrdeutiger Dateityp im Baum",
            "Tree contains a symlink, special file, or ambiguous file type",
        )));
    }
    if crate::resumable_copy::is_stage_name(&listed.entry.name) {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            tr(
                "Ein Sync-Ordner enthält eine Teilkopie. Kopie abschließen oder in der Queue prüfen.",
                "A sync folder contains a partial copy. Finish the copy or check the queue.",
            ),
        ));
    }
    Ok(())
}

fn hash_file_stable(
    vfs: &dyn Vfs,
    path: &Path,
    expected: &crate::vfs::Entry,
) -> io::Result<[u8; 32]> {
    let first = hash_file(vfs, path, expected.size)?;
    let second = hash_file(vfs, path, expected.size)?;
    let after = vfs.stat(path)?;
    if first != second
        || after.is_symlink
        || !after.is_file
        || after.size != expected.size
        || after.mtime != expected.mtime
        || after.mode != expected.mode
    {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            if is_en() {
                format!("File changed during the snapshot: {}", path.display())
            } else {
                format!(
                    "Datei änderte sich während des Snapshots: {}",
                    path.display()
                )
            },
        ));
    }
    Ok(first)
}

fn hash_file(vfs: &dyn Vfs, path: &Path, expected_size: u64) -> io::Result<[u8; 32]> {
    let mut reader = vfs.open_read(path)?;
    let mut hasher = blake3::Hasher::new();
    let mut buffer = vec![0_u8; COPY_BUFFER_BYTES];
    let mut remaining = expected_size;
    while remaining > 0 {
        let chunk = usize::try_from(remaining.min(buffer.len() as u64)).unwrap();
        let read = reader.read(&mut buffer[..chunk])?;
        if read == 0 {
            return Err(snapshot_size_drift(path));
        }
        hasher.update(&buffer[..read]);
        remaining -= read as u64;
    }
    // Das Listing begrenzt auch den tatsächlichen Stream. Ein falsches oder während
    // des Lesens wachsendes Providerobjekt darf das Scanbudget nicht umgehen.
    if reader.read(&mut [0_u8; 1])? != 0 {
        return Err(snapshot_size_drift(path));
    }
    Ok(*hasher.finalize().as_bytes())
}

fn snapshot_size_drift(path: &Path) -> io::Error {
    crate::coded_error(
        io::ErrorKind::Interrupted,
        crate::ErrorCode::PlanDrift,
        if is_en() {
            format!(
                "File stream does not match the expected size: {}",
                path.display()
            )
        } else {
            format!(
                "Dateistream entspricht nicht der gebundenen Größe: {}",
                path.display()
            )
        },
    )
}

fn portable_metadata_digest(mode: Option<u32>) -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    hash.update(&[1]);
    hash.update(&(mode.map(|value| value & 0o777).unwrap_or(u32::MAX)).to_be_bytes());
    *hash.finalize().as_bytes()
}

fn snapshot_digest(
    profile: MetadataProfile,
    records: &[SnapshotRecord],
    protected_parents: &BTreeSet<BinaryRelativePath>,
) -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    hash.update(&[1, metadata_profile_byte(profile)]);
    for record in records {
        encode_path(&mut hash, &record.path);
        hash.update(&record.entry.entry_digest);
        hash.update(&record.entry.mtime.unwrap_or(i64::MIN).to_be_bytes());
        encode_optional_bytes(&mut hash, record.entry.provider_id.as_deref());
    }
    if !protected_parents.is_empty() {
        hash.update(b"protected-parents");
        for path in protected_parents {
            encode_path(&mut hash, path);
        }
    }
    *hash.finalize().as_bytes()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaselineRecord {
    pub path: BinaryRelativePath,
    pub entry: SnapshotEntry,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeletionDirection {
    LeftToRight,
    RightToLeft,
    Both,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tombstone {
    pub path: BinaryRelativePath,
    pub previous_entry_digest: [u8; 32],
    pub baseline_generation: u64,
    pub direction: DeletionDirection,
    pub committed_unix_ms: u64,
}

/// Dauerhafte letzte gemeinsame Sicht. Records sind statt einer JSON-Map gespeichert,
/// damit binäre Pfade ohne verlustbehaftete Stringschlüssel serialisierbar bleiben.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BidirectionalBaseline {
    pub version: u32,
    pub pair_id: PairId,
    pub generation: u64,
    pub left_binding: EndpointBinding,
    pub right_binding: EndpointBinding,
    pub metadata_profile: MetadataProfile,
    pub entries: Vec<BaselineRecord>,
    pub tombstones: Vec<Tombstone>,
    pub body_digest: [u8; 32],
}

impl BidirectionalBaseline {
    pub fn from_identical_snapshots(
        pair_id: PairId,
        left_binding: EndpointBinding,
        right_binding: EndpointBinding,
        left: &TreeSnapshot,
        right: &TreeSnapshot,
    ) -> io::Result<Self> {
        left.validate()?;
        right.validate()?;
        validate_binding_matches_snapshot(&left_binding, left)?;
        validate_binding_matches_snapshot(&right_binding, right)?;
        if left.metadata_profile != right.metadata_profile
            || !snapshots_semantically_equal(left, right)
        {
            return Err(invalid_input(tr(
                "Erstbaseline benötigt zwei semantisch identische Bäume",
                "The first baseline requires two semantically identical trees",
            )));
        }
        let mut baseline = Self {
            version: BASELINE_VERSION,
            pair_id,
            generation: 1,
            left_binding,
            right_binding,
            metadata_profile: left.metadata_profile,
            entries: left
                .entries
                .iter()
                .map(|record| BaselineRecord {
                    path: record.path.clone(),
                    entry: record.entry.clone(),
                })
                .collect(),
            tombstones: Vec::new(),
            body_digest: [0; 32],
        };
        baseline.body_digest = baseline.canonical_digest()?;
        baseline.validate()?;
        Ok(baseline)
    }

    pub fn validate(&self) -> io::Result<()> {
        if !matches!(self.version, LEGACY_BASELINE_VERSION | BASELINE_VERSION) {
            return Err(invalid_data(tr(
                "Unbekannte bidirektionale Baseline-Version",
                "Unknown bidirectional baseline version",
            )));
        }
        self.pair_id.validate()?;
        if self.generation == 0 || self.metadata_profile == MetadataProfile::NativeBestEffort {
            return Err(invalid_data(tr(
                "Baseline-Generation oder Metadatenprofil ist ungültig",
                "Baseline generation or metadata profile is invalid",
            )));
        }
        self.left_binding.validate()?;
        self.right_binding.validate()?;
        validate_baseline_records(&self.entries)?;
        validate_tombstones(&self.tombstones, &self.entries)?;
        if self.body_digest != self.canonical_digest()? {
            return Err(invalid_data(tr(
                "Baseline-Digest ist ungültig",
                "Baseline digest is invalid",
            )));
        }
        Ok(())
    }

    fn advance_from_resolved_snapshots(
        &self,
        left_binding: EndpointBinding,
        right_binding: EndpointBinding,
        left: &TreeSnapshot,
        right: &TreeSnapshot,
        plan: &BidirectionalPlan,
    ) -> io::Result<Self> {
        self.validate()?;
        left.validate()?;
        right.validate()?;
        validate_binding_matches_snapshot(&self.left_binding, left)?;
        validate_binding_matches_snapshot(&self.right_binding, right)?;
        validate_binding_matches_snapshot(&left_binding, left)?;
        validate_binding_matches_snapshot(&right_binding, right)?;
        if left.metadata_profile != self.metadata_profile
            || right.metadata_profile != self.metadata_profile
            || !snapshots_equal_except_skipped(left, right, plan)
        {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                tr(
                    "Finale Bäume stimmen nicht mit dem Baseline-Vertrag überein",
                    "Final trees do not match the baseline requirements",
                ),
            ));
        }
        if plan.pair_id != self.pair_id || plan.baseline_digest != Some(self.body_digest) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                tr(
                    "Finaler Plan gehört nicht zur fortzuschreibenden Baseline",
                    "Final plan does not match the baseline to be updated",
                ),
            ));
        }
        let generation = self.generation.checked_add(1).ok_or_else(|| {
            invalid_data(tr(
                "Baseline-Generation läuft über",
                "Baseline generation overflowed",
            ))
        })?;
        let committed_unix_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_millis()
            .try_into()
            .unwrap_or(u64::MAX);
        let skipped = skipped_paths(plan);
        let mut tombstones = self.tombstones.clone();
        for action in &plan.actions {
            let tombstone = match action {
                BidirectionalAction::Delete {
                    path,
                    direction,
                    expected_target,
                } => Some(Tombstone {
                    path: path.clone(),
                    previous_entry_digest: *expected_target,
                    baseline_generation: generation,
                    direction: match direction {
                        SyncDirection::LeftToRight => DeletionDirection::LeftToRight,
                        SyncDirection::RightToLeft => DeletionDirection::RightToLeft,
                    },
                    committed_unix_ms,
                }),
                BidirectionalAction::Tombstone {
                    path,
                    previous_entry_digest,
                } => Some(Tombstone {
                    path: path.clone(),
                    previous_entry_digest: *previous_entry_digest,
                    baseline_generation: generation,
                    direction: DeletionDirection::Both,
                    committed_unix_ms,
                }),
                _ => None,
            };
            if let Some(tombstone) = tombstone {
                tombstones.retain(|existing| existing.path != tombstone.path);
                tombstones.push(tombstone);
            }
        }
        let entries = resolved_baseline_entries(Some(self), left, right, &skipped)?;
        // Eine ausdrücklich wiederbelebte und nun wieder gleiche Datei darf nicht
        // gleichzeitig als gelöscht markiert bleiben. Übersprungene Pfade behalten
        // dagegen ihren alten Tombstone unverändert. Reservierte Quarantänepfade
        // aus Alt-Baselines werden beim Commit ohne Löschmarkierung entfernt.
        tombstones.retain(|item| {
            !path_has_quarantine_component(&item.path)
                && (path_is_skipped(&item.path, &skipped)
                    || !entries.iter().any(|record| record.path == item.path))
        });
        tombstones.sort_by(|left, right| left.path.cmp(&right.path));
        let mut baseline = Self {
            version: BASELINE_VERSION,
            pair_id: self.pair_id,
            generation,
            left_binding,
            right_binding,
            metadata_profile: self.metadata_profile,
            entries,
            tombstones,
            body_digest: [0; 32],
        };
        baseline.body_digest = baseline.canonical_digest()?;
        baseline.validate()?;
        Ok(baseline)
    }

    fn canonical_digest(&self) -> io::Result<[u8; 32]> {
        #[derive(Serialize)]
        struct Body<'a> {
            version: u32,
            pair_id: PairId,
            generation: u64,
            left_binding: &'a EndpointBinding,
            right_binding: &'a EndpointBinding,
            metadata_profile: MetadataProfile,
            entries: &'a [BaselineRecord],
            tombstones: &'a [Tombstone],
        }
        let bytes = if self.version == LEGACY_BASELINE_VERSION {
            #[derive(Serialize)]
            struct LegacyBody<'a> {
                version: u32,
                pair_id: PairId,
                generation: u64,
                left_binding: LegacyEndpointBindingRef<'a>,
                right_binding: LegacyEndpointBindingRef<'a>,
                metadata_profile: MetadataProfile,
                entries: &'a [BaselineRecord],
                tombstones: &'a [Tombstone],
            }
            serde_json::to_vec(&LegacyBody {
                version: self.version,
                pair_id: self.pair_id,
                generation: self.generation,
                left_binding: LegacyEndpointBindingRef::new(&self.left_binding),
                right_binding: LegacyEndpointBindingRef::new(&self.right_binding),
                metadata_profile: self.metadata_profile,
                entries: &self.entries,
                tombstones: &self.tombstones,
            })
        } else {
            serde_json::to_vec(&Body {
                version: self.version,
                pair_id: self.pair_id,
                generation: self.generation,
                left_binding: &self.left_binding,
                right_binding: &self.right_binding,
                metadata_profile: self.metadata_profile,
                entries: &self.entries,
                tombstones: &self.tombstones,
            })
        }
        .map_err(io::Error::other)?;
        Ok(*blake3::hash(&bytes).as_bytes())
    }
}

/// Wendet ausschließlich explizite, snapshotgebundene Konfliktentscheidungen an.
/// Nicht genannte Konflikte bleiben offen; unbekannte oder doppelte Entscheidungen
/// werden abgelehnt, damit eine veraltete UI-Auswahl nie auf einen anderen Plan fällt.
pub fn resolve_conflicts(
    plan: &BidirectionalPlan,
    left: &TreeSnapshot,
    right: &TreeSnapshot,
    resolutions: &[ConflictResolution],
) -> io::Result<BidirectionalPlan> {
    left.validate()?;
    right.validate()?;
    validate_plan_derived_fields(plan)?;
    if plan.left_snapshot_digest != left.snapshot_digest
        || plan.right_snapshot_digest != right.snapshot_digest
        || plan.plan_digest != plan_digest(plan)?
    {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            tr(
                "Konfliktentscheidungen gehören nicht zu diesen Snapshots",
                "Conflict decisions do not belong to these snapshots",
            ),
        ));
    }

    let mut decisions = BTreeMap::new();
    for resolution in resolutions {
        resolution.path.validate()?;
        if decisions
            .insert(&resolution.path, &resolution.decision)
            .is_some()
        {
            return Err(invalid_input(tr(
                "Konfliktpfad wurde doppelt entschieden",
                "A decision was supplied twice for the same conflict path",
            )));
        }
    }
    let decision_paths: Vec<_> = decisions.keys().copied().collect();
    for (index, path) in decision_paths.iter().enumerate() {
        if decision_paths[index + 1..]
            .iter()
            .any(|other| binary_path_contains(path, other) || binary_path_contains(other, path))
        {
            return Err(invalid_input(tr(
                "Eltern- und Kindkonflikt dürfen nicht gemeinsam entschieden werden",
                "Parent and child conflicts cannot be resolved together",
            )));
        }
    }
    // Neue Konfliktnamen stehen noch in keinem Snapshot. Auch untereinander
    // dürfen sie auf case-insensitiven oder normalisierenden Zielen nicht kollidieren.
    // Die Kopien beider Seiten gehören zur selben Reservierung. Sie bleibt auch
    // erhalten, wenn weitere Entscheidungen auf dem teilweise aufgelösten Plan folgen.
    let mut conflict_names: BTreeSet<_> = plan
        .actions
        .iter()
        .filter_map(|action| match action {
            BidirectionalAction::ConflictCopy { target_path, .. } => Some(target_path),
            _ => None,
        })
        .collect();
    for (original, decision) in &decisions {
        if let ConflictDecision::KeepBoth { conflict_path, .. } = decision {
            conflict_path.validate()?;
            if !conflict_names.insert(conflict_path)
                || decisions.keys().any(|path| {
                    *path == conflict_path
                        || binary_path_contains(path, conflict_path)
                        || binary_path_contains(conflict_path, path)
                })
                || conflict_names.iter().any(|other| {
                    *other != conflict_path
                        && (sibling_paths_may_collide(other, conflict_path)
                            || binary_path_contains(other, conflict_path)
                            || binary_path_contains(conflict_path, other))
                })
            {
                return Err(invalid_input(tr(
                    "Konfliktname kollidiert mit einer anderen Pfadentscheidung",
                    "Conflict name collides with another path decision",
                )));
            }
            if *original == conflict_path {
                return Err(invalid_input(tr(
                    "Konfliktname entspricht dem Originalpfad",
                    "Conflict name matches the original path",
                )));
            }
        }
    }

    let left_map = left.map();
    let right_map = right.map();
    let mut used = BTreeSet::new();
    let mut actions = Vec::with_capacity(plan.actions.len());
    for action in &plan.actions {
        let action_path = bidirectional_action_path(action);
        if decisions
            .keys()
            .any(|root| binary_path_contains(root, action_path))
        {
            // Eine Elternentscheidung bilanziert den ganzen Unterbaum. Die alten
            // Kindaktionen dürfen deshalb weder doppelt laufen noch offen bleiben.
            continue;
        }
        let BidirectionalAction::Conflict {
            path,
            baseline,
            left: expected_left,
            right: expected_right,
            ..
        } = action
        else {
            actions.push(action.clone());
            continue;
        };
        let Some(decision) = decisions.get(path).copied() else {
            actions.push(action.clone());
            continue;
        };
        used.insert(path);
        let left_entry = left_map.get(path).copied();
        let right_entry = right_map.get(path).copied();
        if left_entry.map(|entry| entry.entry_digest) != *expected_left
            || right_entry.map(|entry| entry.entry_digest) != *expected_right
        {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                tr(
                    "Konflikteintrag änderte sich seit der Planung",
                    "Conflicting entry changed since planning",
                ),
            ));
        }
        match decision {
            ConflictDecision::Skip => actions.push(BidirectionalAction::SkippedConflict {
                path: path.clone(),
                baseline: *baseline,
                left: *expected_left,
                right: *expected_right,
            }),
            ConflictDecision::KeepLeft => actions.extend(resolve_subtree_winner(
                path,
                EndpointSide::Left,
                left,
                right,
            )?),
            ConflictDecision::KeepRight => actions.extend(resolve_subtree_winner(
                path,
                EndpointSide::Right,
                left,
                right,
            )?),
            ConflictDecision::KeepBoth {
                primary,
                conflict_path,
            } => actions.extend(resolve_keep_both(
                path,
                *primary,
                conflict_path,
                left_entry,
                right_entry,
                left,
                right,
            )?),
        }
    }
    if used.len() != decisions.len() {
        return Err(invalid_input(tr(
            "Entscheidung verweist nicht auf einen offenen Konflikt",
            "Decision does not refer to an unresolved conflict",
        )));
    }
    validate_internal_resolution_paths(&actions)?;
    // Auch ein später ausgeführter Typwechsel oder eine Löschung eines
    // Vorfahren würde die ausgesparte Sicherung mitnehmen. Vor dem Journal prüfen.
    for action in &actions {
        if let BidirectionalAction::Delete {
            path, direction, ..
        }
        | BidirectionalAction::TypeSwap {
            path, direction, ..
        } = action
        {
            let target = match direction {
                SyncDirection::LeftToRight => right,
                SyncDirection::RightToLeft => left,
            };
            if target
                .protected_parents
                .range(path..)
                .next()
                .is_some_and(|parent| parent.0.starts_with(&path.0))
            {
                return Err(invalid_input(tr(
                    "Ein zu entfernender oder zu ersetzender Ordner enthält frühere Versionen. Bitte zuerst die Sicherungen prüfen.",
                    "A folder marked for removal or replacement contains previous versions. Check the backups first.",
                )));
            }
        }
    }
    let conflicts = actions
        .iter()
        .filter(|action| matches!(action, BidirectionalAction::Conflict { .. }))
        .count() as u64;
    let mut resolved = plan.clone();
    resolved.actions = actions;
    resolved.conflicts = conflicts;
    resolved.executable = conflicts == 0;
    resolved.plan_digest = [0; 32];
    resolved.plan_digest = plan_digest(&resolved)?;
    validate_plan_derived_fields(&resolved)?;
    Ok(resolved)
}

fn validate_plan_derived_fields(plan: &BidirectionalPlan) -> io::Result<()> {
    let conflicts = plan
        .actions
        .iter()
        .filter(|action| matches!(action, BidirectionalAction::Conflict { .. }))
        .count() as u64;
    if plan.conflicts != conflicts || plan.executable != (conflicts == 0) {
        return Err(invalid_data(tr(
            "Konfliktzahl oder Ausführbarkeit passt nicht zu den Planaktionen",
            "Conflict count or executability does not match the planned actions",
        )));
    }
    Ok(())
}

fn validate_internal_resolution_paths(actions: &[BidirectionalAction]) -> io::Result<()> {
    let conflict_targets: Vec<_> = actions
        .iter()
        .filter_map(|action| match action {
            BidirectionalAction::ConflictCopy { target_path, .. } => Some(target_path),
            _ => None,
        })
        .collect();
    let mut staging_paths = BTreeSet::new();
    for action in actions {
        let BidirectionalAction::TypeSwap { staging_path, .. } = action else {
            continue;
        };
        if !staging_paths.insert(staging_path)
            || conflict_targets.iter().any(|target| {
                *target == staging_path
                    || binary_path_contains(target, staging_path)
                    || binary_path_contains(staging_path, target)
            })
        {
            return Err(invalid_input(tr(
                "Interner Typwechsel-Stagingpfad kollidiert mit einem Konfliktziel",
                "Internal staging path for the type change collides with a conflict destination",
            )));
        }
    }
    Ok(())
}

fn resolve_subtree_winner(
    root: &BinaryRelativePath,
    winner: EndpointSide,
    left: &TreeSnapshot,
    right: &TreeSnapshot,
) -> io::Result<Vec<BidirectionalAction>> {
    let left_map = left.map();
    let right_map = right.map();
    let (winner_map, target_map, direction) = match winner {
        EndpointSide::Left => (&left_map, &right_map, SyncDirection::LeftToRight),
        EndpointSide::Right => (&right_map, &left_map, SyncDirection::RightToLeft),
    };
    let paths: BTreeSet<_> = winner_map
        .keys()
        .chain(target_map.keys())
        .copied()
        .filter(|path| *path == root || binary_path_contains(root, path))
        .collect();
    if paths.is_empty() {
        return Err(invalid_data(tr(
            "Konfliktunterbaum besitzt auf keiner Seite Einträge",
            "The conflict subtree has no entries on either side",
        )));
    }
    let mut actions = Vec::new();
    let mut absorbed_type_roots = Vec::new();
    for path in paths {
        if absorbed_type_roots
            .iter()
            .any(|root| binary_path_contains(root, path))
        {
            continue;
        }
        let source = winner_map.get(path).copied();
        let target = target_map.get(path).copied();
        if let Some((source, target)) = source
            .zip(target)
            .filter(|(source, target)| source.kind != target.kind)
        {
            let staging_path = type_swap_staging_path(path, direction, source, target)?;
            if left_map.contains_key(&staging_path) || right_map.contains_key(&staging_path) {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    tr(
                        "Gebundener Typwechsel-Stagingname ist bereits belegt",
                        "The assigned staging name for the type change is already in use",
                    ),
                ));
            }
            let mut subtree = Vec::new();
            if source.kind == SnapshotEntryKind::Directory {
                for (source_path, source_entry) in winner_map
                    .iter()
                    .filter(|(candidate, _)| binary_path_contains(path, candidate))
                {
                    subtree.push(ConflictCopyPath {
                        source_path: (*source_path).clone(),
                        target_path: rebase_binary_path(source_path, path, &staging_path)?,
                        expected_source: source_entry.entry_digest,
                    });
                }
            }
            actions.push(BidirectionalAction::TypeSwap {
                path: path.clone(),
                staging_path,
                direction,
                expected_source: source.entry_digest,
                expected_target: target.entry_digest,
                subtree,
            });
            absorbed_type_roots.push(path.clone());
            continue;
        }
        match (source, target) {
            (Some(source), Some(target)) if !source.semantically_equal(target) => {
                actions.push(copy(path, direction, source, Some(target)));
            }
            (Some(source), None) => actions.push(copy(path, direction, source, None)),
            (None, Some(target)) => actions.push(BidirectionalAction::Delete {
                path: path.clone(),
                direction,
                expected_target: target.entry_digest,
            }),
            _ => {}
        }
    }
    if actions.is_empty() {
        return Err(invalid_data(tr(
            "Konfliktentscheidung erzeugte keine gebundene Unterbaumwirkung",
            "Conflict decision did not produce an effect tied to the subtree",
        )));
    }
    Ok(actions)
}

fn bidirectional_action_path(action: &BidirectionalAction) -> &BinaryRelativePath {
    match action {
        BidirectionalAction::ConflictCopy { source_path, .. } => source_path,
        BidirectionalAction::Copy { path, .. }
        | BidirectionalAction::TypeSwap { path, .. }
        | BidirectionalAction::Delete { path, .. }
        | BidirectionalAction::Converged { path, .. }
        | BidirectionalAction::Tombstone { path, .. }
        | BidirectionalAction::Conflict { path, .. }
        | BidirectionalAction::SkippedConflict { path, .. } => path,
    }
}

fn resolve_keep_both(
    original: &BinaryRelativePath,
    primary: EndpointSide,
    conflict_path: &BinaryRelativePath,
    left_entry: Option<&SnapshotEntry>,
    right_entry: Option<&SnapshotEntry>,
    left: &TreeSnapshot,
    right: &TreeSnapshot,
) -> io::Result<Vec<BidirectionalAction>> {
    conflict_path.validate()?;
    let conflict_fs_path = conflict_path.to_path_buf()?;
    let original_fs_path = original.to_path_buf()?;
    if conflict_path == original
        || conflict_fs_path.parent() != original_fs_path.parent()
        || left.map().contains_key(conflict_path)
        || right.map().contains_key(conflict_path)
        || !snapshot_name_available(conflict_path, left, right)
    {
        return Err(invalid_input(tr(
            "Konfliktname kollidiert oder liegt nicht neben dem Original",
            "Conflict name collides with another path or is not beside the original",
        )));
    }
    let (Some(left_entry), Some(right_entry)) = (left_entry, right_entry) else {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            tr(
                "Beide behalten benötigt zwei vorhandene Versionen",
                "Keep Both requires two existing versions",
            ),
        ));
    };
    let losing_side = match primary {
        EndpointSide::Left => EndpointSide::Right,
        EndpointSide::Right => EndpointSide::Left,
    };
    let losing_entry = match losing_side {
        EndpointSide::Left => left_entry,
        EndpointSide::Right => right_entry,
    };
    let losing_map = match losing_side {
        EndpointSide::Left => left.map(),
        EndpointSide::Right => right.map(),
    };
    let left_map = left.map();
    let right_map = right.map();
    let mut subtree = Vec::new();
    if losing_entry.kind == SnapshotEntryKind::Directory {
        for (source_path, source_entry) in losing_map
            .iter()
            .filter(|(path, _)| binary_path_contains(original, path))
        {
            let target_path = rebase_binary_path(source_path, original, conflict_path)?;
            if left_map.contains_key(&target_path) || right_map.contains_key(&target_path) {
                return Err(invalid_input(tr(
                    "Ein Pfad des Konflikt-Unterbaums ist bereits belegt",
                    "A path in the conflict subtree is already in use",
                )));
            }
            subtree.push(ConflictCopyPath {
                source_path: (*source_path).clone(),
                target_path,
                expected_source: source_entry.entry_digest,
            });
        }
    }
    let mut actions = vec![
        BidirectionalAction::ConflictCopy {
            source_path: original.clone(),
            target_path: conflict_path.clone(),
            source_side: losing_side,
            target_side: EndpointSide::Left,
            expected_source: losing_entry.entry_digest,
            subtree: subtree.clone(),
        },
        BidirectionalAction::ConflictCopy {
            source_path: original.clone(),
            target_path: conflict_path.clone(),
            source_side: losing_side,
            target_side: EndpointSide::Right,
            expected_source: losing_entry.entry_digest,
            subtree,
        },
    ];
    actions.extend(resolve_subtree_winner(original, primary, left, right)?);
    Ok(actions)
}

fn type_swap_staging_path(
    original: &BinaryRelativePath,
    direction: SyncDirection,
    source: &SnapshotEntry,
    target: &SnapshotEntry,
) -> io::Result<BinaryRelativePath> {
    original.validate()?;
    let mut hash = blake3::Hasher::new();
    hash.update(b"doppeldecker-type-swap-v1");
    hash.update(&[match direction {
        SyncDirection::LeftToRight => 1,
        SyncDirection::RightToLeft => 2,
    }]);
    for component in &original.0 {
        hash.update(&(component.len() as u64).to_be_bytes());
        hash.update(component);
    }
    hash.update(&source.entry_digest);
    hash.update(&target.entry_digest);
    let suffix = hash.finalize().to_hex()[..20].to_string();
    let mut components = original.0.clone();
    *components.last_mut().ok_or_else(|| {
        invalid_data(tr(
            "Typwechselpfad besitzt keinen Namen",
            "Path for the type change has no name",
        ))
    })? = format!(".doppeldecker-swap-{suffix}").into_bytes();
    let staging = BinaryRelativePath(components);
    staging.validate()?;
    Ok(staging)
}

fn rebase_binary_path(
    path: &BinaryRelativePath,
    old_root: &BinaryRelativePath,
    new_root: &BinaryRelativePath,
) -> io::Result<BinaryRelativePath> {
    if path == old_root || !binary_path_contains(old_root, path) {
        return Err(invalid_input(tr(
            "Unterbaumpfad liegt nicht unter seinem Alias-Root",
            "Subtree path is outside its alias root",
        )));
    }
    let mut components = new_root.0.clone();
    components.extend_from_slice(&path.0[old_root.0.len()..]);
    let rebased = BinaryRelativePath(components);
    rebased.validate()?;
    Ok(rebased)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncDirection {
    LeftToRight,
    RightToLeft,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictKind {
    InitialDifference,
    BothChanged,
    ChangedAgainstDeletion,
    TypeChanged,
    RecreatedAfterDeletion,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndpointSide {
    Left,
    Right,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum ConflictDecision {
    KeepLeft,
    KeepRight,
    KeepBoth {
        primary: EndpointSide,
        conflict_path: BinaryRelativePath,
    },
    Skip,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictResolution {
    pub path: BinaryRelativePath,
    pub decision: ConflictDecision,
}

/// Erzeugt den bei „Beide behalten“ sichtbaren Namen bereits für die Vorschau.
/// Der Name bindet Verliererseite, UTC-Zeit und Zufall; seine tatsächliche
/// Kollisionsfreiheit wird anschließend gegen beide vollständigen Snapshots geprüft.
pub fn generate_conflict_path(
    original: &BinaryRelativePath,
    losing_side: EndpointSide,
) -> io::Result<BinaryRelativePath> {
    let label = match losing_side {
        EndpointSide::Left => tr("Konflikt links", "Conflict left"),
        EndpointSide::Right => tr("Konflikt rechts", "Conflict right"),
    };
    generate_named_copy_path(original, label)
}

pub(crate) fn generate_file_copy_path(
    original: &BinaryRelativePath,
) -> io::Result<BinaryRelativePath> {
    generate_named_copy_path(original, tr("Kopie", "Copy"))
}

fn generate_named_copy_path(
    original: &BinaryRelativePath,
    label: &str,
) -> io::Result<BinaryRelativePath> {
    original.validate()?;
    let mut parts = original.0.clone();
    let raw_name = parts.pop().ok_or_else(|| {
        invalid_input(tr(
            "Originalpfad besitzt keinen Dateinamen",
            "Original path has no file name",
        ))
    })?;
    let name = std::str::from_utf8(&raw_name).map_err(|_| {
        invalid_input(tr(
            "Konfliktname benötigt einen verlustfreien UTF-8-Namen",
            "Conflict name requires a losslessly encoded UTF-8 name",
        ))
    })?;
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() && !extension.is_empty() => {
            (stem, format!(".{extension}"))
        }
        _ => (name, String::new()),
    };
    let seconds: i64 = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_secs()
        .try_into()
        .map_err(|_| {
            invalid_data(tr(
                "UTC-Zeit liegt außerhalb des unterstützten Bereichs",
                "UTC time is outside the supported range",
            ))
        })?;
    let timestamp = utc_filename_timestamp(seconds)?;
    let mut nonce = [0_u8; 4];
    getrandom::fill(&mut nonce).map_err(|error| io::Error::other(error.to_string()))?;
    let suffix: String = nonce.iter().map(|byte| format!("{byte:02x}")).collect();
    let suffix = format!(" ({label} {timestamp} {suffix})");
    let generated = shortened_conflict_name(stem, &extension, &suffix);
    parts.push(generated.into_bytes());
    let path = BinaryRelativePath(parts);
    path.validate()?;
    Ok(path)
}

/// Kürzt nur an UTF-8-Grenzen. Die übliche Erweiterung bleibt vollständig;
/// extrem lange Erweiterungen teilen sich das begrenzte Namensbudget mit dem Stamm.
fn shortened_conflict_name(stem: &str, extension: &str, suffix: &str) -> String {
    fn prefix(value: &str, limit: usize) -> &str {
        let mut end = value.len().min(limit);
        while !value.is_char_boundary(end) {
            end -= 1;
        }
        &value[..end]
    }
    let extension = prefix(extension, 240 - suffix.len() - 4);
    let budget = 240 - suffix.len() - extension.len();
    format!("{}{}{}", prefix(stem, budget), suffix, extension)
}

fn utc_filename_timestamp(seconds: i64) -> io::Result<String> {
    // Exakte gregorianische UTC-Zerlegung nach Howard Hinnant (`civil_from_days`),
    // plattformunabhängig und ohne prozessweiten Zeitzonen-Zustand.
    let days = seconds.div_euclid(86_400);
    let secs_of_day = seconds.rem_euclid(86_400);
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;

    let z = days.checked_add(719_468).ok_or_else(|| {
        invalid_data(tr(
            "UTC-Zeit liegt außerhalb des darstellbaren Bereichs",
            "UTC time is outside the representable range",
        ))
    })?;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    Ok(format!(
        "{year:04}{month:02}{day:02}T{hour:02}{minute:02}{second:02}Z"
    ))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BidirectionalAction {
    ConflictCopy {
        source_path: BinaryRelativePath,
        target_path: BinaryRelativePath,
        source_side: EndpointSide,
        target_side: EndpointSide,
        expected_source: [u8; 32],
        #[serde(default)]
        subtree: Vec<ConflictCopyPath>,
    },
    Copy {
        path: BinaryRelativePath,
        direction: SyncDirection,
        expected_source: [u8; 32],
        expected_target: Option<[u8; 32]>,
    },
    /// Ein Gewinner-Unterbaum ersetzt am Originalpfad einen Eintrag anderen Typs.
    /// Der vollständige Gewinner wird zuerst unter `staging_path` materialisiert;
    /// erst eine eigene Journalprojektion tauscht beide Namen atomar aus.
    TypeSwap {
        path: BinaryRelativePath,
        staging_path: BinaryRelativePath,
        direction: SyncDirection,
        expected_source: [u8; 32],
        expected_target: [u8; 32],
        #[serde(default)]
        subtree: Vec<ConflictCopyPath>,
    },
    Delete {
        path: BinaryRelativePath,
        direction: SyncDirection,
        expected_target: [u8; 32],
    },
    Converged {
        path: BinaryRelativePath,
        entry_digest: [u8; 32],
    },
    Tombstone {
        path: BinaryRelativePath,
        previous_entry_digest: [u8; 32],
    },
    Conflict {
        path: BinaryRelativePath,
        kind: ConflictKind,
        baseline: Option<[u8; 32]>,
        left: Option<[u8; 32]>,
        right: Option<[u8; 32]>,
    },
    SkippedConflict {
        path: BinaryRelativePath,
        baseline: Option<[u8; 32]>,
        left: Option<[u8; 32]>,
        right: Option<[u8; 32]>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictCopyPath {
    pub source_path: BinaryRelativePath,
    pub target_path: BinaryRelativePath,
    pub expected_source: [u8; 32],
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BidirectionalPlan {
    pub pair_id: PairId,
    pub baseline_generation: Option<u64>,
    pub baseline_digest: Option<[u8; 32]>,
    pub left_root_identity: RootIdentity,
    pub right_root_identity: RootIdentity,
    pub left_snapshot_digest: [u8; 32],
    pub right_snapshot_digest: [u8; 32],
    pub actions: Vec<BidirectionalAction>,
    pub conflicts: u64,
    pub executable: bool,
    pub plan_digest: [u8; 32],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BidirectionalRunState {
    Prepared,
    Running,
    RollingBack,
    /// Alle Datenwirkungen des Rollbacks sind anhand zweier stabiler Scans auf
    /// den ursprünglichen Stand zurückgeführt. Das Journal bleibt absichtlich
    /// bestehen, bis die Queue ihren terminalen Rollbackzustand persistiert hat.
    RollbackCommitted,
    BaselineCommitted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BidirectionalProjectionState {
    Prepared,
    Running,
    Committed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BidirectionalProjectionKind {
    ConflictCopy {
        source_path: BinaryRelativePath,
        target_path: BinaryRelativePath,
        source_side: EndpointSide,
        target_side: EndpointSide,
        subtree: Vec<ConflictCopyPath>,
    },
    Copy {
        direction: SyncDirection,
        replacement: bool,
        paths: Vec<BinaryRelativePath>,
    },
    TypeSwap {
        path: BinaryRelativePath,
        staging_path: BinaryRelativePath,
        direction: SyncDirection,
    },
    Delete {
        direction: SyncDirection,
        paths: Vec<BinaryRelativePath>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BidirectionalProjectionJournal {
    pub ordinal: u64,
    pub projection: BidirectionalProjectionKind,
    pub state: BidirectionalProjectionState,
    pub quarantine: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BidirectionalRollbackQuarantine {
    pub side: EndpointSide,
    pub run_root: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BidirectionalRollbackPhase {
    QuarantineCurrent,
    RestorePrevious,
    RestoreTypePreviousToStaging,
    ExchangeTypeNames,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BidirectionalRollbackStep {
    pub ordinal: u64,
    #[serde(default)]
    pub unit_index: u64,
    pub side: EndpointSide,
    pub path: BinaryRelativePath,
    #[cfg(any(windows, test))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    exchange: Option<windows_exchange::Exchange>,
    pub phase: BidirectionalRollbackPhase,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BidirectionalTypeSwapPhase {
    Exchange,
    QuarantinePrevious,
}

/// Dauerhafter Intent rund um den atomaren Namensaustausch. So kann Recovery auch
/// einen Prozessabbruch zwischen Kernel-Swap und Quarantäne-Rename sicher erkennen.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BidirectionalTypeSwapStep {
    pub ordinal: u64,
    pub side: EndpointSide,
    pub path: BinaryRelativePath,
    pub staging_path: BinaryRelativePath,
    pub quarantine_root: PathBuf,
    #[cfg(any(windows, test))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    exchange: Option<windows_exchange::Exchange>,
    pub phase: BidirectionalTypeSwapPhase,
}

/// Geheimnisfreies Crash-Journal eines Mehrprojektionslaufs. Handles, Sitzungen und
/// Permits bleiben ausschließlich im RAM; dauerhaft sind nur Identitäten und Digests.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BidirectionalRunJournal {
    pub version: u32,
    pub run_id: [u8; 16],
    pub pair_id: PairId,
    pub plan_digest: [u8; 32],
    pub baseline_digest: Option<[u8; 32]>,
    pub left_binding: EndpointBinding,
    pub right_binding: EndpointBinding,
    pub left_snapshot_digest: [u8; 32],
    pub right_snapshot_digest: [u8; 32],
    /// Erwarteter Digest der bereits vollständig berechneten Folgebaseline. Er
    /// wird vor deren atomarem Schreiben journalisiert. So lässt sich ein Fehler
    /// beim letzten Zustandswechsel sicher von einer offenen Datenprojektion
    /// unterscheiden.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub committed_baseline_digest: Option<[u8; 32]>,
    pub plan: BidirectionalPlan,
    pub left_snapshot: TreeSnapshot,
    pub right_snapshot: TreeSnapshot,
    pub state: BidirectionalRunState,
    pub projections: Vec<BidirectionalProjectionJournal>,
    pub rollback_quarantines: Vec<BidirectionalRollbackQuarantine>,
    pub rollback_step: Option<BidirectionalRollbackStep>,
    pub type_swap_step: Option<BidirectionalTypeSwapStep>,
    pub body_digest: [u8; 32],
}

impl BidirectionalRunJournal {
    fn new(
        plan: &BidirectionalPlan,
        left_binding: EndpointBinding,
        right_binding: EndpointBinding,
        left_snapshot: &TreeSnapshot,
        right_snapshot: &TreeSnapshot,
    ) -> io::Result<Self> {
        let mut run_id = [0_u8; 16];
        getrandom::fill(&mut run_id).map_err(|error| io::Error::other(error.to_string()))?;
        if run_id == [0; 16] {
            return Err(invalid_data(tr(
                "Zufallsgenerator lieferte eine leere Lauf-ID",
                "Random generator returned an empty run ID",
            )));
        }
        let projections = planned_projections(plan)?;
        let mut journal = Self {
            version: RUN_JOURNAL_VERSION,
            run_id,
            pair_id: plan.pair_id,
            plan_digest: plan.plan_digest,
            baseline_digest: plan.baseline_digest,
            left_binding,
            right_binding,
            left_snapshot_digest: plan.left_snapshot_digest,
            right_snapshot_digest: plan.right_snapshot_digest,
            committed_baseline_digest: None,
            plan: plan.clone(),
            left_snapshot: left_snapshot.clone(),
            right_snapshot: right_snapshot.clone(),
            state: BidirectionalRunState::Prepared,
            projections,
            rollback_quarantines: Vec::new(),
            rollback_step: None,
            type_swap_step: None,
            body_digest: [0; 32],
        };
        journal.body_digest = journal.canonical_digest()?;
        journal.validate()?;
        Ok(journal)
    }

    pub fn validate(&self) -> io::Result<()> {
        if !matches!(
            self.version,
            LEGACY_RUN_JOURNAL_VERSION | RUN_JOURNAL_VERSION
        ) || self.run_id == [0; 16]
            || self.plan_digest == [0; 32]
        {
            return Err(invalid_data(tr(
                "Bidirektionales Laufjournal ist ungültig",
                "Bidirectional run journal is invalid",
            )));
        }
        self.pair_id.validate()?;
        self.left_binding.validate()?;
        self.right_binding.validate()?;
        validate_persisted_remote_root_identity(&self.plan.left_root_identity)?;
        validate_persisted_remote_root_identity(&self.plan.right_root_identity)?;
        validate_persisted_remote_root_identity(&self.left_snapshot.root_identity)?;
        validate_persisted_remote_root_identity(&self.right_snapshot.root_identity)?;
        self.left_snapshot.validate()?;
        self.right_snapshot.validate()?;
        validate_plan_derived_fields(&self.plan)?;
        if self.plan.plan_digest != self.plan_digest
            || self.plan.plan_digest != plan_digest(&self.plan)?
            || self.plan.pair_id != self.pair_id
            || self.plan.baseline_digest != self.baseline_digest
            || self.plan.left_snapshot_digest != self.left_snapshot_digest
            || self.plan.right_snapshot_digest != self.right_snapshot_digest
            || self.left_snapshot.snapshot_digest != self.left_snapshot_digest
            || self.right_snapshot.snapshot_digest != self.right_snapshot_digest
        {
            return Err(invalid_data(tr(
                "Plan oder Snapshots passen nicht zum Laufjournal",
                "Plan or snapshots do not match the run journal",
            )));
        }
        if self.committed_baseline_digest.is_some()
            && (self
                .projections
                .iter()
                .any(|projection| projection.state != BidirectionalProjectionState::Committed)
                || !matches!(
                    self.state,
                    BidirectionalRunState::Running | BidirectionalRunState::BaselineCommitted
                )
                || self.rollback_step.is_some()
                || self.type_swap_step.is_some())
        {
            return Err(invalid_data(tr(
                "Folgebaseline-Digest gehört nicht zu vollständig committed Projektionen",
                "The new baseline digest does not match a fully committed set of projections",
            )));
        }
        if self.state == BidirectionalRunState::BaselineCommitted
            && (self
                .projections
                .iter()
                .any(|projection| projection.state != BidirectionalProjectionState::Committed)
                || self.rollback_step.is_some()
                || self.type_swap_step.is_some())
        {
            return Err(invalid_data(tr(
                "Baseline-Abschluss besitzt noch eine offene Datenwirkung",
                "Baseline completion still has a pending data operation",
            )));
        }
        if self.state == BidirectionalRunState::RollbackCommitted
            && (self.committed_baseline_digest.is_some()
                || self
                    .projections
                    .iter()
                    .any(|projection| projection.state != BidirectionalProjectionState::Prepared)
                || self.rollback_step.is_some()
                || self.type_swap_step.is_some())
        {
            return Err(invalid_data(tr(
                "Rollback-Abschluss besitzt noch eine offene Datenwirkung",
                "Rollback completion still has a pending data operation",
            )));
        }
        for (index, projection) in self.projections.iter().enumerate() {
            if projection.ordinal != index as u64 {
                return Err(invalid_data(tr(
                    "Projektionsreihenfolge im Journal ist ungültig",
                    "Projection order in the journal is invalid",
                )));
            }
            validate_projection_kind(&projection.projection)?;
        }
        if self.rollback_quarantines.len() > 2
            || self
                .rollback_quarantines
                .windows(2)
                .any(|pair| pair[0].side == pair[1].side)
            || self
                .rollback_quarantines
                .iter()
                .any(|item| !item.run_root.is_absolute())
        {
            return Err(invalid_data(tr(
                "Rollback-Quarantänen im Journal sind ungültig",
                "Rollback quarantine entries in the journal are invalid",
            )));
        }
        if let Some(step) = &self.rollback_step {
            step.path.validate()?;
            if step.ordinal as usize >= self.projections.len()
                || self.state != BidirectionalRunState::RollingBack
            {
                return Err(invalid_data(tr(
                    "Rollback-Schritt im Journal ist ungültig",
                    "Rollback step in the journal is invalid",
                )));
            }
        }
        if let Some(step) = &self.type_swap_step {
            step.path.validate()?;
            step.staging_path.validate()?;
            if step.ordinal as usize >= self.projections.len()
                || !step.quarantine_root.is_absolute()
                || self.state != BidirectionalRunState::Running
                || self
                    .projections
                    .get(step.ordinal as usize)
                    .is_none_or(|projection| {
                        projection.state != BidirectionalProjectionState::Running
                            || !matches!(
                                &projection.projection,
                                BidirectionalProjectionKind::TypeSwap {
                                    path,
                                    staging_path,
                                    ..
                                } if path == &step.path && staging_path == &step.staging_path
                            )
                    })
            {
                return Err(invalid_data(tr(
                    "Typwechsel-Schritt im Journal ist ungültig",
                    "Type change step in the journal is invalid",
                )));
            }
        }
        let expected = planned_projections(&self.plan)?;
        if expected.len() != self.projections.len()
            || expected
                .iter()
                .zip(&self.projections)
                .any(|(expected, actual)| expected.projection != actual.projection)
        {
            return Err(invalid_data(tr(
                "Projektionsliste passt nicht zum gebundenen Plan",
                "Projection list does not match the bound plan",
            )));
        }
        let mut seen_running = false;
        let mut seen_prepared = false;
        for projection in &self.projections {
            match projection.state {
                BidirectionalProjectionState::Committed if seen_running || seen_prepared => {
                    return Err(invalid_data(tr(
                        "Committed-Projektionen bilden keinen geordneten Präfix",
                        "Committed projections do not form an ordered prefix",
                    )));
                }
                BidirectionalProjectionState::Running if seen_running || seen_prepared => {
                    return Err(invalid_data(tr(
                        "Journal besitzt mehrere laufende Projektionen",
                        "Journal has multiple projections in progress",
                    )));
                }
                BidirectionalProjectionState::Running => seen_running = true,
                BidirectionalProjectionState::Prepared => seen_prepared = true,
                BidirectionalProjectionState::Committed => {}
            }
        }
        if self.body_digest != self.canonical_digest()? {
            return Err(invalid_data(tr(
                "Laufjournal-Digest ist ungültig",
                "Run journal digest is invalid",
            )));
        }
        Ok(())
    }

    fn canonical_digest(&self) -> io::Result<[u8; 32]> {
        #[derive(Serialize)]
        struct Body<'a> {
            version: u32,
            run_id: [u8; 16],
            pair_id: PairId,
            plan_digest: [u8; 32],
            baseline_digest: Option<[u8; 32]>,
            left_binding: &'a EndpointBinding,
            right_binding: &'a EndpointBinding,
            left_snapshot_digest: [u8; 32],
            right_snapshot_digest: [u8; 32],
            #[serde(skip_serializing_if = "Option::is_none")]
            committed_baseline_digest: Option<[u8; 32]>,
            plan: &'a BidirectionalPlan,
            left_snapshot: &'a TreeSnapshot,
            right_snapshot: &'a TreeSnapshot,
            state: BidirectionalRunState,
            projections: &'a [BidirectionalProjectionJournal],
            rollback_quarantines: &'a [BidirectionalRollbackQuarantine],
            rollback_step: &'a Option<BidirectionalRollbackStep>,
            type_swap_step: &'a Option<BidirectionalTypeSwapStep>,
        }
        let payload = if self.version == LEGACY_RUN_JOURNAL_VERSION {
            #[derive(Serialize)]
            struct LegacyBody<'a> {
                version: u32,
                run_id: [u8; 16],
                pair_id: PairId,
                plan_digest: [u8; 32],
                baseline_digest: Option<[u8; 32]>,
                left_binding: LegacyEndpointBindingRef<'a>,
                right_binding: LegacyEndpointBindingRef<'a>,
                left_snapshot_digest: [u8; 32],
                right_snapshot_digest: [u8; 32],
                #[serde(skip_serializing_if = "Option::is_none")]
                committed_baseline_digest: Option<[u8; 32]>,
                plan: &'a BidirectionalPlan,
                left_snapshot: &'a TreeSnapshot,
                right_snapshot: &'a TreeSnapshot,
                state: BidirectionalRunState,
                projections: &'a [BidirectionalProjectionJournal],
                rollback_quarantines: &'a [BidirectionalRollbackQuarantine],
                rollback_step: &'a Option<BidirectionalRollbackStep>,
                type_swap_step: &'a Option<BidirectionalTypeSwapStep>,
            }
            serde_json::to_vec(&LegacyBody {
                version: self.version,
                run_id: self.run_id,
                pair_id: self.pair_id,
                plan_digest: self.plan_digest,
                baseline_digest: self.baseline_digest,
                left_binding: LegacyEndpointBindingRef::new(&self.left_binding),
                right_binding: LegacyEndpointBindingRef::new(&self.right_binding),
                left_snapshot_digest: self.left_snapshot_digest,
                right_snapshot_digest: self.right_snapshot_digest,
                committed_baseline_digest: self.committed_baseline_digest,
                plan: &self.plan,
                left_snapshot: &self.left_snapshot,
                right_snapshot: &self.right_snapshot,
                state: self.state,
                projections: &self.projections,
                rollback_quarantines: &self.rollback_quarantines,
                rollback_step: &self.rollback_step,
                type_swap_step: &self.type_swap_step,
            })
        } else {
            serde_json::to_vec(&Body {
                version: self.version,
                run_id: self.run_id,
                pair_id: self.pair_id,
                plan_digest: self.plan_digest,
                baseline_digest: self.baseline_digest,
                left_binding: &self.left_binding,
                right_binding: &self.right_binding,
                left_snapshot_digest: self.left_snapshot_digest,
                right_snapshot_digest: self.right_snapshot_digest,
                committed_baseline_digest: self.committed_baseline_digest,
                plan: &self.plan,
                left_snapshot: &self.left_snapshot,
                right_snapshot: &self.right_snapshot,
                state: self.state,
                projections: &self.projections,
                rollback_quarantines: &self.rollback_quarantines,
                rollback_step: &self.rollback_step,
                type_swap_step: &self.type_swap_step,
            })
        }
        .map_err(io::Error::other)?;
        Ok(*blake3::hash(&payload).as_bytes())
    }

    fn refresh_digest(&mut self) -> io::Result<()> {
        self.body_digest = self.canonical_digest()?;
        self.validate()
    }
}

fn validate_persisted_remote_root_identity(identity: &RootIdentity) -> io::Result<()> {
    match identity {
        RootIdentity::Local(_) => Ok(()),
        RootIdentity::Sftp(identity) => identity.validate(),
        RootIdentity::Ftps(identity) => identity.validate(),
        RootIdentity::WebDav(identity) => identity.validate(),
        RootIdentity::Smb(identity) => identity.validate(),
    }
}

fn contains_legacy_webdav_root_identity(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Array(values) => values.iter().any(contains_legacy_webdav_root_identity),
        serde_json::Value::Object(fields) => {
            let is_unbound_webdav_root = fields.get("provider").and_then(serde_json::Value::as_str)
                == Some("WebDav")
                && fields
                    .get("identity")
                    .and_then(serde_json::Value::as_object)
                    .is_some_and(|identity| !identity.contains_key("root_etag"));
            is_unbound_webdav_root || fields.values().any(contains_legacy_webdav_root_identity)
        }
        _ => false,
    }
}

fn legacy_webdav_journal_may_have_effect(value: &serde_json::Value) -> bool {
    if value.get("state").and_then(serde_json::Value::as_str) != Some("prepared") {
        return true;
    }
    let Some(projections) = value
        .get("projections")
        .and_then(serde_json::Value::as_array)
    else {
        return true;
    };
    projections.iter().any(|projection| {
        projection.get("state").and_then(serde_json::Value::as_str) != Some("prepared")
    }) || value
        .get("rollback_quarantines")
        .and_then(serde_json::Value::as_array)
        .is_none_or(|items| !items.is_empty())
        || !value
            .get("rollback_step")
            .is_none_or(serde_json::Value::is_null)
        || !value
            .get("type_swap_step")
            .is_none_or(serde_json::Value::is_null)
}

/// Reine Drei-Wege-Planung. Das Ergebnis enthält keine implizite Konfliktentscheidung
/// und kann deshalb gefahrlos in CLI, Tauri und Tests identisch verwendet werden.
pub fn plan_bidirectional(
    pair_id: PairId,
    left_binding: &EndpointBinding,
    right_binding: &EndpointBinding,
    baseline: Option<&BidirectionalBaseline>,
    left: &TreeSnapshot,
    right: &TreeSnapshot,
) -> io::Result<BidirectionalPlan> {
    pair_id.validate()?;
    left_binding.validate()?;
    right_binding.validate()?;
    left.validate()?;
    right.validate()?;
    validate_binding_matches_snapshot(left_binding, left)?;
    validate_binding_matches_snapshot(right_binding, right)?;
    if left.metadata_profile != right.metadata_profile {
        return Err(invalid_input(tr(
            "Snapshots verwenden verschiedene Metadatenprofile",
            "Snapshots use different metadata profiles",
        )));
    }
    if let Some(baseline) = baseline {
        baseline.validate()?;
        if baseline.pair_id != pair_id
            || !bindings_match_same_snapshot(&baseline.left_binding, left_binding, left)?
            || !bindings_match_same_snapshot(&baseline.right_binding, right_binding, right)?
            || baseline.metadata_profile != left.metadata_profile
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                tr(
                    "Baseline gehört nicht zu diesem Paar oder diesen Endpunkten",
                    "Baseline does not belong to this pair or these endpoints",
                ),
            ));
        }
    }

    let left_map = left.map();
    let right_map = right.map();
    let base_map: BTreeMap<_, _> = baseline
        .map(|value| {
            value
                .entries
                .iter()
                .filter(|record| !path_has_quarantine_component(&record.path))
                .map(|record| (&record.path, &record.entry))
                .collect()
        })
        .unwrap_or_default();
    let tombstones: BTreeSet<_> = baseline
        .map(|value| {
            value
                .tombstones
                .iter()
                .filter(|item| !path_has_quarantine_component(&item.path))
                .map(|item| &item.path)
                .collect()
        })
        .unwrap_or_default();
    let paths: BTreeSet<_> = left_map
        .keys()
        .chain(right_map.keys())
        .chain(base_map.keys())
        .chain(tombstones.iter())
        .copied()
        .collect();
    let mut actions = Vec::new();
    for path in paths {
        let left_entry = left_map.get(path).copied();
        let right_entry = right_map.get(path).copied();
        if baseline.is_none() {
            match (left_entry, right_entry) {
                (Some(left), Some(right)) if left.semantically_equal(right) => {
                    actions.push(BidirectionalAction::Converged {
                        path: path.clone(),
                        entry_digest: left.entry_digest,
                    })
                }
                _ => actions.push(conflict(
                    path,
                    ConflictKind::InitialDifference,
                    None,
                    left_entry,
                    right_entry,
                )),
            }
            continue;
        }
        if tombstones.contains(path) {
            if left_entry.is_some() || right_entry.is_some() {
                actions.push(conflict(
                    path,
                    ConflictKind::RecreatedAfterDeletion,
                    None,
                    left_entry,
                    right_entry,
                ));
            }
            continue;
        }
        let base = base_map.get(path).copied();
        actions.extend(plan_path(path, base, left_entry, right_entry));
    }
    let conflicts = actions
        .iter()
        .filter(|action| matches!(action, BidirectionalAction::Conflict { .. }))
        .count() as u64;
    let executable = conflicts == 0;
    let mut plan = BidirectionalPlan {
        pair_id,
        baseline_generation: baseline.map(|value| value.generation),
        baseline_digest: baseline.map(|value| value.body_digest),
        left_root_identity: left.root_identity.clone(),
        right_root_identity: right.root_identity.clone(),
        left_snapshot_digest: left.snapshot_digest,
        right_snapshot_digest: right.snapshot_digest,
        actions,
        conflicts,
        executable,
        plan_digest: [0; 32],
    };
    plan.plan_digest = plan_digest(&plan)?;
    validate_plan_derived_fields(&plan)?;
    Ok(plan)
}

/// Vorschau der gebundenen Projektionen mit konkreten Planblockern und den
/// erforderlichen Bestätigungen für Konflikte, Ersetzungen und Löschungen.
#[derive(Clone, Debug, Serialize)]
pub struct LocalBidirectionalPreview {
    pub conflict_details: Vec<BidirectionalConflictView>,
    pub plan: BidirectionalPlan,
    pub confirmation_phrase: String,
    pub scope_warnings: Vec<String>,
    pub expires_at_unix_ms: u128,
    pub backup_confirmation_required: bool,
    pub stage_blocker: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct BidirectionalConflictView {
    pub path: BinaryRelativePath,
    pub relative_name: String,
    pub left: crate::conflict_view::ConflictEntryView,
    pub right: crate::conflict_view::ConflictEntryView,
    pub choices: Vec<BidirectionalConflictChoice>,
    pub skip_blocker: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct BidirectionalConflictChoice {
    pub decision: ConflictDecision,
    pub explanation: String,
    pub generated_name: Option<String>,
    pub blocker: Option<String>,
}

fn snapshot_root_text(identity: &RootIdentity) -> String {
    match identity {
        RootIdentity::Local(value) => {
            format!(
                "{} · {}",
                tr("Lokal", "Local"),
                value.display_path.display()
            )
        }
        RootIdentity::Sftp(value) => format!(
            "SFTP · {}:{} · {}",
            value.server.host, value.server.port, value.virtual_root
        ),
        RootIdentity::Ftps(value) => format!(
            "{} · {}:{} · {}",
            if value.server.transport_security == crate::FtpTransportSecurity::Plaintext {
                "FTP"
            } else {
                "FTPS"
            },
            value.server.host,
            value.server.port,
            value.virtual_root
        ),
        RootIdentity::WebDav(value) => {
            format!("WebDAV · {} · {}", value.server.origin, value.virtual_root)
        }
        RootIdentity::Smb(value) => format!(
            "SMB · {}:{}/{} · {}",
            value.server.host, value.server.port, value.server.share, value.virtual_root
        ),
    }
}

fn snapshot_conflict_entry(
    snapshot: &TreeSnapshot,
    path: &BinaryRelativePath,
) -> crate::conflict_view::ConflictEntryView {
    use crate::conflict_view::ConflictEntryView;
    let endpoint = snapshot_root_text(&snapshot.root_identity);
    match snapshot.map().get(path) {
        None => ConflictEntryView::absent(endpoint),
        Some(entry) => ConflictEntryView {
            endpoint,
            exists: true,
            kind: Some(
                match entry.kind {
                    SnapshotEntryKind::File => "file",
                    SnapshotEntryKind::Directory => "directory",
                }
                .into(),
            ),
            size: (entry.kind == SnapshotEntryKind::File).then_some(entry.size),
            mtime: entry.mtime,
        },
    }
}

/// Die UI erhält nur Entscheidungen, die der Kern für genau diese Snapshots
/// auflösen kann. Auch generierte Namen werden vor der ersten Anzeige geprüft.
fn bidirectional_conflict_views(
    plan: &BidirectionalPlan,
    left: &TreeSnapshot,
    right: &TreeSnapshot,
) -> io::Result<Vec<BidirectionalConflictView>> {
    let mut views = Vec::new();
    for action in &plan.actions {
        let BidirectionalAction::Conflict {
            path,
            left: left_entry,
            right: right_entry,
            ..
        } = action
        else {
            continue;
        };
        // Eine Elternentscheidung umfasst die Kinder; dafür erscheint genau ein Dialog.
        if views
            .iter()
            .any(|view: &BidirectionalConflictView| binary_path_contains(&view.path, path))
        {
            continue;
        }
        let mut choices = Vec::new();
        let skip_blocker = (plan.baseline_generation.is_none() && left_entry.is_some() != right_entry.is_some())
            .then(|| tr("Die Erstbaseline kann diesen einseitigen Unterschied nicht als offenen Konflikt speichern. Eine Seite muss übernommen werden.", "The first baseline cannot store this one-sided difference as an unresolved conflict. Choose one side to keep.").into());
        for (decision, explanation) in [
            (
                ConflictDecision::KeepLeft,
                if left_entry.is_none() {
                    tr(
                        "Links fehlt: Den rechten Eintrag einschließlich Unterbaum in Quarantäne entfernen.",
                        "Left side is missing. Move the right entry and its subtree to quarantine.",
                    )
                } else {
                    tr(
                        "Linke Fassung am Originalpfad in beiden Bäumen übernehmen; abweichende rechte Fassung wird gesichert.",
                        "Keep the left version at the original path in both trees and back up the differing right version.",
                    )
                },
            ),
            (
                ConflictDecision::KeepRight,
                if right_entry.is_none() {
                    tr(
                        "Rechts fehlt: Den linken Eintrag einschließlich Unterbaum in Quarantäne entfernen.",
                        "Right side is missing. Move the left entry and its subtree to quarantine.",
                    )
                } else {
                    tr(
                        "Rechte Fassung am Originalpfad in beiden Bäumen übernehmen; abweichende linke Fassung wird gesichert.",
                        "Keep the right version at the original path in both trees and back up the differing left version.",
                    )
                },
            ),
            (
                ConflictDecision::Skip,
                tr(
                    "Beide Fassungen unverändert lassen. Eine bestehende Baseline bleibt für diesen Unterbaum erhalten.",
                    "Leave both versions unchanged. Keep the existing baseline for this subtree.",
                ),
            ),
        ] {
            if matches!(decision, ConflictDecision::Skip) && skip_blocker.is_some() {
                continue;
            }
            if resolve_conflicts(
                plan,
                left,
                right,
                &[ConflictResolution {
                    path: path.clone(),
                    decision: decision.clone(),
                }],
            )
            .is_ok()
            {
                choices.push(BidirectionalConflictChoice {
                    decision,
                    explanation: explanation.into(),
                    generated_name: None,
                    blocker: None,
                });
            }
        }
        if left_entry.is_some() && right_entry.is_some() {
            for primary in [EndpointSide::Left, EndpointSide::Right] {
                let losing = if primary == EndpointSide::Left {
                    EndpointSide::Right
                } else {
                    EndpointSide::Left
                };
                for _ in 0..32 {
                    let candidate = generate_conflict_path(path, losing)?;
                    let planned_collision = plan.actions.iter().any(|action| {
                        matches!(action, BidirectionalAction::ConflictCopy { target_path, .. }
                            if sibling_paths_may_collide(target_path, &candidate))
                    });
                    if planned_collision || !snapshot_name_available(&candidate, left, right) {
                        continue;
                    }
                    let decision = ConflictDecision::KeepBoth {
                        primary,
                        conflict_path: candidate.clone(),
                    };
                    if resolve_conflicts(
                        plan,
                        left,
                        right,
                        &[ConflictResolution {
                            path: path.clone(),
                            decision: decision.clone(),
                        }],
                    )
                    .is_ok()
                    {
                        choices.push(BidirectionalConflictChoice {
                            decision, explanation: tr("Beide vollständigen Fassungen in beiden Bäumen erhalten. Die zweite Fassung bekommt den angezeigten neuen Namen.", "Keep both complete versions in both trees. The second version gets the new name shown here.").into(),
                            generated_name: Some(crate::conflict_view::display_relative_name(&candidate.0)),
                            blocker: None,
                        });
                    }
                    break;
                }
            }
        }
        views.push(BidirectionalConflictView {
            path: path.clone(),
            relative_name: crate::conflict_view::display_relative_name(&path.0),
            left: snapshot_conflict_entry(left, path),
            right: snapshot_conflict_entry(right, path),
            choices,
            skip_blocker,
        });
    }
    Ok(views)
}

fn sibling_paths_may_collide(first: &BinaryRelativePath, second: &BinaryRelativePath) -> bool {
    let Some((first_name, first_parent)) = first.0.split_last() else {
        return false;
    };
    let Some((second_name, second_parent)) = second.0.split_last() else {
        return false;
    };
    first_parent == second_parent
        && match (
            std::str::from_utf8(first_name),
            std::str::from_utf8(second_name),
        ) {
            (Ok(first), Ok(second)) => crate::remote_rename::names_may_collide(first, second),
            _ => first_name == second_name,
        }
}

fn snapshot_name_available(
    candidate: &BinaryRelativePath,
    left: &TreeSnapshot,
    right: &TreeSnapshot,
) -> bool {
    let Some(name) = candidate
        .0
        .last()
        .and_then(|part| std::str::from_utf8(part).ok())
    else {
        return false;
    };
    left.entries.iter().chain(&right.entries).all(|record| {
        record.path.0.len() != candidate.0.len()
            || record.path.0[..record.path.0.len() - 1] != candidate.0[..candidate.0.len() - 1]
            || record
                .path
                .0
                .last()
                .and_then(|part| std::str::from_utf8(part).ok())
                .is_some_and(|existing| !crate::remote_rename::names_may_collide(existing, name))
    })
}

/// Reine providerneutrale Vorschau der Remote-Freigabestufe. Sie beweist bereits
/// dauerhafte Bindungen, vollständige Snapshots und Konfliktentscheidungen, enthält
/// aber absichtlich noch kein Permit und kann daher keine Nutzerdaten verändern.
#[derive(Clone, Debug, Serialize)]
pub struct ProviderBidirectionalPlanPreview {
    pub plan: BidirectionalPlan,
    pub left_binding: EndpointBinding,
    pub right_binding: EndpointBinding,
    pub stage_blocker: String,
}

/// Backend-gehaltene Vorbereitung. VFS-Handles, Einweg-Permits und Baseline-Lock
/// sind absichtlich weder serialisierbar noch klonbar.
pub struct PreparedLocalBidirectionalRun {
    staging: crate::real_mode::RunStagingBinding,
    pair_id: PairId,
    left_root: PathBuf,
    right_root: PathBuf,
    left_vfs: Arc<dyn Vfs>,
    right_vfs: Arc<dyn Vfs>,
    left_endpoint: crate::ProviderEndpoint,
    right_endpoint: crate::ProviderEndpoint,
    left_binding: EndpointBinding,
    right_binding: EndpointBinding,
    left_snapshot: TreeSnapshot,
    right_snapshot: TreeSnapshot,
    baseline: Option<BidirectionalBaseline>,
    store: BaselineStore,
    prepared_runs: Vec<crate::PreparedProviderRealRun>,
    prepared_run_ordinals: Vec<usize>,
    deferred_run_ordinals: Vec<usize>,
    preview: LocalBidirectionalPreview,
    expires_at: std::time::SystemTime,
    journal_required: bool,
    discard_allowed: bool,
}

pub struct LocalBidirectionalRun {
    staging: crate::real_mode::RunStagingBinding,
    pair_id: PairId,
    left_root: PathBuf,
    right_root: PathBuf,
    left_vfs: Arc<dyn Vfs>,
    right_vfs: Arc<dyn Vfs>,
    left_endpoint: crate::ProviderEndpoint,
    right_endpoint: crate::ProviderEndpoint,
    left_binding: EndpointBinding,
    right_binding: EndpointBinding,
    baseline: Option<BidirectionalBaseline>,
    plan: BidirectionalPlan,
    store: BaselineStore,
    runs: Vec<crate::ProviderRealRun>,
    run_ordinals: Vec<usize>,
    deferred_run_ordinals: Vec<usize>,
    commit_required: bool,
    journal_required: bool,
    backup_confirmed: bool,
    expires_at: std::time::SystemTime,
}

pub type PreparedProviderBidirectionalRun = PreparedLocalBidirectionalRun;
pub type ProviderBidirectionalRun = LocalBidirectionalRun;
pub type ProviderBidirectionalStats = LocalBidirectionalStats;

/// Liefert die dauerhafte, geheimnisfreie Paarbindung eines bereits validierten
/// Backend-Endpunkts. Die Tauri-Registry darf lokale Alias-Pfade oder bloße
/// Remote-Profilnamen nie selbst als Namespace-Identität erfinden.
pub fn bind_bidirectional_endpoint(
    endpoint: &crate::ProviderEndpoint,
) -> io::Result<EndpointBinding> {
    let (_, _, binding) = endpoint.bidirectional_snapshot_context()?;
    Ok(binding)
}

/// Liefert zusätzlich alle historischen Bindungen, die derselbe frisch
/// authentisierte Backend-Snapshot belegt. Die App-Registry darf damit einen alten
/// Schlüssel umschlüsseln, ohne eine neue Pair-ID oder eine Identität aus Pfadtext
/// abzuleiten.
pub fn bind_bidirectional_endpoint_compatibility(
    endpoint: &crate::ProviderEndpoint,
) -> io::Result<(EndpointBinding, Vec<EndpointBinding>)> {
    let (vfs, root, first_binding) = endpoint.bidirectional_snapshot_context()?;
    let identity = vfs.root_identity(&root)?;
    // `bidirectional_snapshot_context()` prüft den Root bereits einmal. Ein
    // lesender Reconnect zwischen beiden Prüfungen darf aber nicht die aktuelle
    // Bindung aus der ersten Identität mit Legacy-Kandidaten aus der zweiten
    // vermischen. Beide Rückgabeklassen werden daher aus demselben letzten
    // Root-Snapshot abgeleitet; vom ersten Beleg übernehmen wir nur das Konto.
    let current = match &first_binding {
        EndpointBinding::Local(_) => EndpointBinding::local(&identity)?,
        EndpointBinding::Sftp(value)
        | EndpointBinding::Ftps(value)
        | EndpointBinding::WebDav(value)
        | EndpointBinding::Smb(value) => EndpointBinding::remote(&identity, value.account_digest)?,
    };
    let legacy_expected = match &current {
        EndpointBinding::Ftps(value) => Some(EndpointBinding::Ftps(RemoteEndpointBinding {
            schema_version: 1,
            canonical_root: value.canonical_root.clone(),
            account_digest: value.account_digest,
            public_identity_digest: value.public_identity_digest,
        })),
        EndpointBinding::WebDav(value) => Some(EndpointBinding::WebDav(RemoteEndpointBinding {
            schema_version: 1,
            canonical_root: value.canonical_root.clone(),
            account_digest: value.account_digest,
            public_identity_digest: value.public_identity_digest,
        })),
        _ => None,
    };
    let mut compatible = vec![current.clone()];
    if let Some(expected) = legacy_expected {
        compatible.extend(legacy_endpoint_bindings(&identity, &expected)?);
    }
    let mut unique = Vec::with_capacity(compatible.len());
    for binding in compatible {
        if !unique.contains(&binding) {
            unique.push(binding);
        }
    }
    Ok((current, unique))
}

#[derive(Clone, Debug, Serialize)]
pub struct LocalBidirectionalStats {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution_class: Option<crate::sync::SyncExecutionClass>,
    pub runs: Vec<crate::SyncStats>,
    pub baseline_generation: u64,
    pub baseline_committed: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct LocalBidirectionalRollbackPreview {
    pub pair_id: PairId,
    pub committed_projections: u64,
    pub confirmation_phrase: String,
    pub expires_at_unix_ms: u128,
}

pub struct PreparedLocalBidirectionalRollback {
    staging: crate::real_mode::RunStagingBinding,
    left_root: PathBuf,
    right_root: PathBuf,
    left_vfs: Arc<dyn Vfs>,
    right_vfs: Arc<dyn Vfs>,
    left_snapshot: TreeSnapshot,
    right_snapshot: TreeSnapshot,
    store: BaselineStore,
    journal: BidirectionalRunJournal,
    preview: LocalBidirectionalRollbackPreview,
    expires_at: std::time::SystemTime,
}

pub struct LocalBidirectionalRollback {
    staging: crate::real_mode::RunStagingBinding,
    left_root: PathBuf,
    right_root: PathBuf,
    left_vfs: Arc<dyn Vfs>,
    right_vfs: Arc<dyn Vfs>,
    store: BaselineStore,
    journal: BidirectionalRunJournal,
}

#[derive(Clone, Debug, Serialize)]
pub struct LocalBidirectionalRollbackStats {
    pub projections_rolled_back: u64,
    pub rollback_quarantines: Vec<String>,
}

pub type PreparedProviderBidirectionalRollback = PreparedLocalBidirectionalRollback;
pub type ProviderBidirectionalRollback = LocalBidirectionalRollback;
pub type ProviderBidirectionalRollbackStats = LocalBidirectionalRollbackStats;

/// Bereitet additive und ersetzende lokale Gewinnerpfade vor. Die Funktion schreibt
/// nur exklusive, sofort wieder entfernte Realmodus-Proben; Nutzerdaten bleiben bis
/// zur Bestätigung unverändert.
pub fn prepare_local_bidirectional(
    pair_id: PairId,
    pair_name: &str,
    left: &Path,
    right: &Path,
    baseline_path: &Path,
) -> io::Result<PreparedLocalBidirectionalRun> {
    prepare_local_bidirectional_with_decisions(pair_id, pair_name, left, right, baseline_path, &[])
}

/// Plant ein beliebiges bereits verbundenes Providerpaar vollständig lesend.
/// Schreibproben, Quarantäne und Recovery werden erst in den folgenden
/// providerweisen Freigaben zu einer nicht serialisierbaren Vorbereitung kombiniert.
pub fn plan_provider_bidirectional(
    pair_id: PairId,
    left: &crate::ProviderEndpoint,
    right: &crate::ProviderEndpoint,
    baseline_path: &Path,
    resolutions: &[ConflictResolution],
) -> io::Result<ProviderBidirectionalPlanPreview> {
    let _ = (pair_id, left, right, baseline_path, resolutions);
    Err(strict_queue_context_required())
}

pub fn plan_provider_bidirectional_for_queue(
    queue: &crate::OperationQueue,
    pair_id: PairId,
    left: &crate::ProviderEndpoint,
    right: &crate::ProviderEndpoint,
    baseline_path: &Path,
    resolutions: &[ConflictResolution],
) -> io::Result<ProviderBidirectionalPlanPreview> {
    pair_id.validate()?;
    let (left_vfs, left_root, left_binding) = left.bidirectional_snapshot_context()?;
    let (right_vfs, right_root, right_binding) = right.bidirectional_snapshot_context()?;
    let staging = strict_staging_binding(
        queue,
        None,
        left_vfs.clone(),
        &left_root,
        right_vfs.clone(),
        &right_root,
        Some((&left_binding, &right_binding)),
    )?;
    let (left_snapshot, right_snapshot) = guarded_local_snapshots(
        left_vfs.as_ref(),
        &left_root,
        right_vfs.as_ref(),
        &right_root,
        &staging,
    )?;
    crate::remote_real_mode::reject_overlapping_roots(
        &left_snapshot.root_identity,
        &left_root,
        &right_snapshot.root_identity,
        &right_root,
    )?;
    let store = BaselineStore::open(baseline_path)?;
    if store.load_run_journal()?.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            tr(
                "Offenes bidirektionales Laufjournal verlangt zuerst Recovery",
                "An open bidirectional run journal requires recovery first",
            ),
        ));
    }
    let baseline = store.load()?;
    let unresolved = plan_bidirectional(
        pair_id,
        &left_binding,
        &right_binding,
        baseline.as_ref(),
        &left_snapshot,
        &right_snapshot,
    )?;
    let plan = resolve_conflicts(&unresolved, &left_snapshot, &right_snapshot, resolutions)?;
    Ok(ProviderBidirectionalPlanPreview {
        plan,
        left_binding,
        right_binding,
        stage_blocker: tr(
            "Remote-Ausführung wartet auf den providerweisen Quarantäne- und Recovery-Vertrag",
            "Remote execution requires the provider's quarantine and recovery support",
        )
        .into(),
    })
}

/// Kompatibler SFTP-Einstieg für die providerneutrale Remote-Matrix.
pub fn prepare_sftp_bidirectional_with_decisions(
    pair_id: PairId,
    pair_name: &str,
    left: crate::ProviderEndpoint,
    right: crate::ProviderEndpoint,
    baseline_path: &Path,
    resolutions: &[ConflictResolution],
) -> io::Result<PreparedProviderBidirectionalRun> {
    validate_sftp_pair(&left, &right)?;
    prepare_provider_bidirectional_with_decisions(
        pair_id,
        pair_name,
        left,
        right,
        baseline_path,
        resolutions,
    )
}

/// Bereitet ausschließlich die Wirkungsrichtungen vor, deren konkretes Ziel den
/// benötigten Quarantäne- und Dauerhaftigkeitsvertrag beweisen kann.
pub fn prepare_provider_bidirectional_with_decisions(
    pair_id: PairId,
    pair_name: &str,
    left: crate::ProviderEndpoint,
    right: crate::ProviderEndpoint,
    baseline_path: &Path,
    resolutions: &[ConflictResolution],
) -> io::Result<PreparedProviderBidirectionalRun> {
    prepare_provider_bidirectional_with_decisions_bound(
        pair_id,
        pair_name,
        left,
        right,
        baseline_path,
        resolutions,
        None,
    )
}

pub fn prepare_provider_bidirectional_with_decisions_bound(
    pair_id: PairId,
    pair_name: &str,
    left: crate::ProviderEndpoint,
    right: crate::ProviderEndpoint,
    baseline_path: &Path,
    resolutions: &[ConflictResolution],
    expected_unresolved_digest: Option<[u8; 32]>,
) -> io::Result<PreparedProviderBidirectionalRun> {
    let _ = (
        pair_id,
        pair_name,
        left,
        right,
        baseline_path,
        resolutions,
        expected_unresolved_digest,
    );
    Err(strict_queue_context_required())
}

#[allow(clippy::too_many_arguments)]
pub fn prepare_provider_bidirectional_with_decisions_bound_for_queue(
    queue: &crate::OperationQueue,
    pair_id: PairId,
    pair_name: &str,
    left: crate::ProviderEndpoint,
    right: crate::ProviderEndpoint,
    baseline_path: &Path,
    resolutions: &[ConflictResolution],
    expected_unresolved_digest: Option<[u8; 32]>,
) -> io::Result<PreparedProviderBidirectionalRun> {
    prepare_provider_bidirectional_with_decisions_bound_for_queue_owned(
        queue,
        None,
        pair_id,
        pair_name,
        left,
        right,
        baseline_path,
        resolutions,
        expected_unresolved_digest,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn prepare_provider_bidirectional_with_decisions_bound_for_queue_operation(
    queue: &crate::OperationQueue,
    operation_id: &str,
    pair_id: PairId,
    pair_name: &str,
    left: crate::ProviderEndpoint,
    right: crate::ProviderEndpoint,
    baseline_path: &Path,
    resolutions: &[ConflictResolution],
    expected_unresolved_digest: Option<[u8; 32]>,
) -> io::Result<PreparedProviderBidirectionalRun> {
    prepare_provider_bidirectional_with_decisions_bound_for_queue_owned(
        queue,
        Some(operation_id),
        pair_id,
        pair_name,
        left,
        right,
        baseline_path,
        resolutions,
        expected_unresolved_digest,
    )
}

#[allow(clippy::too_many_arguments)]
fn prepare_provider_bidirectional_with_decisions_bound_for_queue_owned(
    queue: &crate::OperationQueue,
    operation_id: Option<&str>,
    pair_id: PairId,
    pair_name: &str,
    left: crate::ProviderEndpoint,
    right: crate::ProviderEndpoint,
    baseline_path: &Path,
    resolutions: &[ConflictResolution],
    expected_unresolved_digest: Option<[u8; 32]>,
) -> io::Result<PreparedProviderBidirectionalRun> {
    validate_strict_queue_operation(queue, operation_id, baseline_path)?;
    validate_pair_name(pair_name)?;
    validate_remote_pair(&left, &right)?;
    let (left_vfs, left_root, left_binding) = left.bidirectional_snapshot_context()?;
    let (right_vfs, right_root, right_binding) = right.bidirectional_snapshot_context()?;
    let staging = strict_staging_binding(
        queue,
        operation_id,
        left_vfs.clone(),
        &left_root,
        right_vfs.clone(),
        &right_root,
        Some((&left_binding, &right_binding)),
    )?;
    let (left_snapshot, right_snapshot) = guarded_local_snapshots(
        left_vfs.as_ref(),
        &left_root,
        right_vfs.as_ref(),
        &right_root,
        &staging,
    )?;
    crate::remote_real_mode::reject_overlapping_roots(
        &left_snapshot.root_identity,
        &left_root,
        &right_snapshot.root_identity,
        &right_root,
    )?;
    let store = BaselineStore::open(baseline_path)?;
    if store.load_run_journal()?.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            tr(
                "Offenes bidirektionales Laufjournal verlangt zuerst Recovery",
                "An open bidirectional run journal requires recovery first",
            ),
        ));
    }
    let baseline = store.load()?;
    let unresolved = plan_bidirectional(
        pair_id,
        &left_binding,
        &right_binding,
        baseline.as_ref(),
        &left_snapshot,
        &right_snapshot,
    )?;
    if expected_unresolved_digest.is_some_and(|digest| digest != unresolved.plan_digest) {
        return Err(crate::error::coded_error(
            std::io::ErrorKind::Interrupted,
            crate::error::ErrorCode::PlanDrift,
            tr(
                "Beide Bäume oder die Baseline haben sich seit dem Konfliktdialog geändert; bitte neu planen",
                "Both trees or the baseline changed since the conflict dialog. Plan the sync again.",
            ),
        ));
    }
    let plan = resolve_conflicts(&unresolved, &left_snapshot, &right_snapshot, resolutions)?;
    // Konflikte benötigen keine Schreibprobe. Besonders
    // FTPS/WebDAV-Capability-Proben können kurzlebige Objekte anlegen; ein bereits
    // gesperrter Plan darf sie daher gar nicht erst starten.
    let stage_blocker = match provider_plan_stage_blocker(&plan) {
        Some(reason) => Some(reason),
        None => {
            let left_effects = provider_effect_capabilities(&left, &plan, EndpointSide::Left);
            let right_effects = provider_effect_capabilities(&right, &plan, EndpointSide::Right);
            provider_stage_blocker(
                &plan,
                &left_snapshot,
                &right_snapshot,
                &left_effects,
                &right_effects,
            )
        }
    };
    staging.check(false, false)?;
    let journal_required = stage_blocker.is_none()
        && (operation_id.is_some()
            || baseline.is_none()
            || baseline.as_ref().is_some_and(baseline_has_quarantine_paths)
            || plan
                .actions
                .iter()
                .any(|action| !matches!(action, BidirectionalAction::SkippedConflict { .. })));
    if journal_required {
        store.save_run_journal(&BidirectionalRunJournal::new(
            &plan,
            left_binding.clone(),
            right_binding.clone(),
            &left_snapshot,
            &right_snapshot,
        )?)?;
    }
    let (prepared_runs, prepared_run_ordinals, deferred_run_ordinals) = if stage_blocker.is_none() {
        let context = LocalProjectionContext::new(
            left_vfs.clone(),
            right_vfs.clone(),
            left.clone(),
            right.clone(),
            left_root.clone(),
            right_root.clone(),
            staging.clone(),
        )?;
        match prepare_projection_runs(&plan, &context, None, true) {
            Ok(value) => value,
            Err(error) => {
                if journal_required {
                    store.remove_run_journal()?;
                }
                return Err(error);
            }
        }
    } else {
        (Vec::new(), Vec::new(), Vec::new())
    };
    let now = std::time::SystemTime::now();
    let expires_at = now + crate::REAL_PERMIT_LIFETIME;
    let preview = LocalBidirectionalPreview {
        conflict_details: bidirectional_conflict_views(&plan, &left_snapshot, &right_snapshot)?,
        scope_warnings: bidirectional_scope_warnings(
            &plan,
            &left_snapshot,
            &left_root,
            &right_snapshot,
            &right_root,
        )?,
        plan,
        confirmation_phrase: bidirectional_phrase(pair_name)?,
        expires_at_unix_ms: expires_at
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_millis(),
        // Ein SFTP-Ziel wird für die rollbackfähige Additionsstufe absichtlich
        // durch den stärkeren Update-/Quarantänevertrag vorbereitet.
        backup_confirmation_required: true,
        stage_blocker,
    };
    staging.check(false, false)?;
    Ok(PreparedLocalBidirectionalRun {
        staging,
        pair_id,
        left_root,
        right_root,
        left_vfs,
        right_vfs,
        left_endpoint: left,
        right_endpoint: right,
        left_binding,
        right_binding,
        left_snapshot,
        right_snapshot,
        baseline,
        store,
        prepared_runs,
        prepared_run_ordinals,
        deferred_run_ordinals,
        preview,
        expires_at,
        journal_required,
        discard_allowed: true,
    })
}

/// Bereitet denselben lokalen Lauf mit expliziten Konfliktentscheidungen vor. Die
/// Entscheidungen werden erst nach zwei vollständigen Snapshots in den Plan gebunden.
pub fn prepare_local_bidirectional_with_decisions(
    pair_id: PairId,
    pair_name: &str,
    left: &Path,
    right: &Path,
    baseline_path: &Path,
    resolutions: &[ConflictResolution],
) -> io::Result<PreparedLocalBidirectionalRun> {
    prepare_local_bidirectional_with_decisions_bound(
        pair_id,
        pair_name,
        left,
        right,
        baseline_path,
        resolutions,
        None,
    )
}

pub fn prepare_local_bidirectional_with_decisions_bound(
    pair_id: PairId,
    pair_name: &str,
    left: &Path,
    right: &Path,
    baseline_path: &Path,
    resolutions: &[ConflictResolution],
    expected_unresolved_digest: Option<[u8; 32]>,
) -> io::Result<PreparedLocalBidirectionalRun> {
    let _ = (
        pair_id,
        pair_name,
        left,
        right,
        baseline_path,
        resolutions,
        expected_unresolved_digest,
    );
    Err(strict_queue_context_required())
}

#[allow(clippy::too_many_arguments)]
pub fn prepare_local_bidirectional_with_decisions_bound_for_queue(
    queue: &crate::OperationQueue,
    pair_id: PairId,
    pair_name: &str,
    left: &Path,
    right: &Path,
    baseline_path: &Path,
    resolutions: &[ConflictResolution],
    expected_unresolved_digest: Option<[u8; 32]>,
) -> io::Result<PreparedLocalBidirectionalRun> {
    prepare_local_bidirectional_with_decisions_bound_for_queue_owned(
        queue,
        None,
        pair_id,
        pair_name,
        left,
        right,
        baseline_path,
        resolutions,
        expected_unresolved_digest,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn prepare_local_bidirectional_with_decisions_bound_for_queue_operation(
    queue: &crate::OperationQueue,
    operation_id: &str,
    pair_id: PairId,
    pair_name: &str,
    left: &Path,
    right: &Path,
    baseline_path: &Path,
    resolutions: &[ConflictResolution],
    expected_unresolved_digest: Option<[u8; 32]>,
) -> io::Result<PreparedLocalBidirectionalRun> {
    prepare_local_bidirectional_with_decisions_bound_for_queue_owned(
        queue,
        Some(operation_id),
        pair_id,
        pair_name,
        left,
        right,
        baseline_path,
        resolutions,
        expected_unresolved_digest,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn preview_local_bidirectional_for_queue(
    queue: &crate::OperationQueue,
    pair_id: PairId,
    pair_name: &str,
    left: &Path,
    right: &Path,
    baseline_path: &Path,
) -> io::Result<LocalBidirectionalPreview> {
    prepare_local_bidirectional_with_decisions_bound_for_queue_owned(
        queue,
        None,
        pair_id,
        pair_name,
        left,
        right,
        baseline_path,
        &[],
        None,
        true,
    )
    .map(|prepared| prepared.preview)
}

#[allow(clippy::too_many_arguments)]
fn prepare_local_bidirectional_with_decisions_bound_for_queue_owned(
    queue: &crate::OperationQueue,
    operation_id: Option<&str>,
    pair_id: PairId,
    pair_name: &str,
    left: &Path,
    right: &Path,
    baseline_path: &Path,
    resolutions: &[ConflictResolution],
    expected_unresolved_digest: Option<[u8; 32]>,
    preview_only: bool,
) -> io::Result<PreparedLocalBidirectionalRun> {
    validate_strict_queue_operation(queue, operation_id, baseline_path)?;
    validate_pair_name(pair_name)?;
    let (left_root, right_root) = crate::sync::validate_local_sync_roots(left, right)?;
    crate::real_mode::validate_real_target(&left_root)?;
    crate::real_mode::validate_real_target(&right_root)?;
    let left_parent = std::fs::canonicalize(left_root.parent().ok_or_else(|| {
        invalid_input(tr(
            "Linker Root besitzt keinen Elternordner",
            "Left root has no parent folder",
        ))
    })?)?;
    let right_parent = std::fs::canonicalize(right_root.parent().ok_or_else(|| {
        invalid_input(tr(
            "Rechter Root besitzt keinen Elternordner",
            "Right root has no parent folder",
        ))
    })?)?;
    let protect_quarantine =
        crate::real_mode::is_home_root(&left_root)? || crate::real_mode::is_home_root(&right_root)?;
    let left_vfs = local_sync_vfs(&left_parent, &left_root, protect_quarantine)?;
    let right_vfs = local_sync_vfs(&right_parent, &right_root, protect_quarantine)?;
    let staging = strict_staging_binding(
        queue,
        operation_id,
        left_vfs.clone(),
        &left_root,
        right_vfs.clone(),
        &right_root,
        None,
    )?;
    let (left_snapshot, right_snapshot) = guarded_local_snapshots(
        left_vfs.as_ref(),
        &left_root,
        right_vfs.as_ref(),
        &right_root,
        &staging,
    )?;
    let left_binding = EndpointBinding::local(&left_snapshot.root_identity)?;
    let right_binding = EndpointBinding::local(&right_snapshot.root_identity)?;
    let store = if preview_only {
        BaselineStore::open_preview(baseline_path)?
    } else {
        BaselineStore::open(baseline_path)?
    };
    if store.load_run_journal()?.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            tr(
                "Offenes bidirektionales Laufjournal verlangt zuerst Recovery",
                "An open bidirectional run journal requires recovery first",
            ),
        ));
    }
    let baseline = store.load()?;
    let unresolved_plan = plan_bidirectional(
        pair_id,
        &left_binding,
        &right_binding,
        baseline.as_ref(),
        &left_snapshot,
        &right_snapshot,
    )?;
    if expected_unresolved_digest.is_some_and(|digest| digest != unresolved_plan.plan_digest) {
        return Err(crate::error::coded_error(
            std::io::ErrorKind::Interrupted,
            crate::error::ErrorCode::PlanDrift,
            tr(
                "Beide Bäume oder die Baseline haben sich seit dem Konfliktdialog geändert; bitte neu planen",
                "Both trees or the baseline changed since the conflict dialog. Plan the sync again.",
            ),
        ));
    }
    let plan = resolve_conflicts(
        &unresolved_plan,
        &left_snapshot,
        &right_snapshot,
        resolutions,
    )?;

    let stage_blocker = local_stage_blocker(&plan);
    let backup_confirmation_required = plan.actions.iter().any(|action| {
        matches!(
            action,
            BidirectionalAction::Copy {
                expected_target: Some(_),
                ..
            } | BidirectionalAction::TypeSwap { .. }
                | BidirectionalAction::Delete { .. }
                | BidirectionalAction::Tombstone { .. }
        )
    });
    staging.check(false, false)?;
    let journal_required = !preview_only
        && stage_blocker.is_none()
        && (operation_id.is_some()
            || baseline.is_none()
            || baseline.as_ref().is_some_and(baseline_has_quarantine_paths)
            || plan
                .actions
                .iter()
                .any(|action| !matches!(action, BidirectionalAction::SkippedConflict { .. })));
    if journal_required {
        let journal = BidirectionalRunJournal::new(
            &plan,
            left_binding.clone(),
            right_binding.clone(),
            &left_snapshot,
            &right_snapshot,
        )?;
        store.save_run_journal(&journal)?;
    }
    let (prepared_runs, prepared_run_ordinals, deferred_run_ordinals) =
        if !preview_only && stage_blocker.is_none() {
            prepare_projection_runs(
                &plan,
                &LocalProjectionContext::local(
                    left_vfs.clone(),
                    right_vfs.clone(),
                    left_root.clone(),
                    right_root.clone(),
                    staging.clone(),
                )?,
                None,
                true,
            )?
        } else {
            (Vec::new(), Vec::new(), Vec::new())
        };

    let now = std::time::SystemTime::now();
    let expires_at = now + crate::REAL_PERMIT_LIFETIME;
    let preview = LocalBidirectionalPreview {
        conflict_details: bidirectional_conflict_views(&plan, &left_snapshot, &right_snapshot)?,
        scope_warnings: bidirectional_scope_warnings(
            &plan,
            &left_snapshot,
            &left_root,
            &right_snapshot,
            &right_root,
        )?,
        plan,
        confirmation_phrase: bidirectional_phrase(pair_name)?,
        expires_at_unix_ms: expires_at
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_millis(),
        backup_confirmation_required,
        stage_blocker,
    };
    let left_endpoint = crate::ProviderEndpoint::local(&left_root)?;
    let right_endpoint = crate::ProviderEndpoint::local(&right_root)?;
    staging.check(false, false)?;
    Ok(PreparedLocalBidirectionalRun {
        staging,
        pair_id,
        left_root,
        right_root,
        left_vfs,
        right_vfs,
        left_endpoint,
        right_endpoint,
        left_binding,
        right_binding,
        left_snapshot,
        right_snapshot,
        baseline,
        store,
        prepared_runs,
        prepared_run_ordinals,
        deferred_run_ordinals,
        preview,
        expires_at,
        journal_required,
        discard_allowed: true,
    })
}

/// Schreibt den offenen Journalsuffix eines Resume-Laufs auf `Prepared` zurück,
/// sichert das Journal und bereitet genau diesen Suffix erneut vor.
///
/// Lokales und Provider-Resume teilen sich diese Mechanik vollständig; sie
/// unterscheiden sich nur im Projektionskontext und im Fehlertext. Damit die
/// bisherige Reihenfolge erhalten bleibt — erst den Wiederaufsetzpunkt
/// festschreiben, dann den Kontext für die Vorbereitung binden —, wird der
/// Kontext bewusst erst nach dem Journalschreiben über `build_context` erzeugt.
///
/// Alles vor dem Präfix gilt als endgültig committed. Alles danach wird wieder
/// als vorbereitet geführt; die Quarantänebindung dieser Projektionen wird
/// gelöst, weil sie neu vorbereitet werden. Nur ein Typwechsel behält sie, weil
/// dort das bereits beiseite gelegte Original der einzige Wiederherstellungsweg
/// ist. Am Ende muss jede offene Projektion entweder vorbereitet oder bewusst
/// zurückgestellt sein: Eine verlorene Projektion wäre stille Datenwirkung und
/// bricht deshalb fail-closed ab.
fn resume_projection_runs(
    store: &BaselineStore,
    journal: &mut BidirectionalRunJournal,
    prefix: usize,
    build_context: impl FnOnce() -> io::Result<LocalProjectionContext>,
    lost_projection_message: &'static str,
) -> io::Result<(Vec<crate::PreparedProviderRealRun>, Vec<usize>, Vec<usize>)> {
    for (index, projection) in journal.projections.iter_mut().enumerate() {
        if index < prefix {
            projection.state = BidirectionalProjectionState::Committed;
        } else {
            projection.state = BidirectionalProjectionState::Prepared;
            if !matches!(
                projection.projection,
                BidirectionalProjectionKind::TypeSwap { .. }
            ) {
                projection.quarantine = None;
            }
        }
    }
    journal.state = BidirectionalRunState::Prepared;
    journal.refresh_digest()?;
    store.save_run_journal(journal)?;

    let allowed: BTreeSet<_> = (prefix..journal.projections.len()).collect();
    let context = build_context()?;
    let (prepared_runs, prepared_run_ordinals, deferred_run_ordinals) =
        prepare_projection_runs(&journal.plan, &context, Some(&allowed), true)?;
    let mut covered = prepared_run_ordinals.clone();
    covered.extend(&deferred_run_ordinals);
    covered.sort_unstable();
    if covered != allowed.iter().copied().collect::<Vec<_>>() {
        return Err(invalid_data(lost_projection_message));
    }
    Ok((prepared_runs, prepared_run_ordinals, deferred_run_ordinals))
}

/// Bereitet ausschließlich die noch nicht committed Projektionen eines offenen
/// lokalen Journals neu vor. Der aktuelle Zustand muss exakt einem vollständigen
/// Projektionspräfix entsprechen; Mischzustände oder fremde Änderungen stoppen.
pub fn prepare_resume_local_bidirectional(
    pair_name: &str,
    left: &Path,
    right: &Path,
    baseline_path: &Path,
) -> io::Result<PreparedLocalBidirectionalRun> {
    let _ = (pair_name, left, right, baseline_path);
    Err(strict_queue_context_required())
}

pub fn prepare_resume_local_bidirectional_for_queue(
    queue: &crate::OperationQueue,
    pair_name: &str,
    left: &Path,
    right: &Path,
    baseline_path: &Path,
) -> io::Result<PreparedLocalBidirectionalRun> {
    prepare_resume_local_bidirectional_for_queue_owned(
        queue,
        None,
        pair_name,
        left,
        right,
        baseline_path,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn prepare_resume_local_bidirectional_for_queue_operation(
    queue: &crate::OperationQueue,
    operation_id: &str,
    pair_name: &str,
    left: &Path,
    right: &Path,
    baseline_path: &Path,
) -> io::Result<PreparedLocalBidirectionalRun> {
    prepare_resume_local_bidirectional_for_queue_owned(
        queue,
        Some(operation_id),
        pair_name,
        left,
        right,
        baseline_path,
    )
}

#[allow(clippy::too_many_arguments)]
fn prepare_resume_local_bidirectional_for_queue_owned(
    queue: &crate::OperationQueue,
    operation_id: Option<&str>,
    pair_name: &str,
    left: &Path,
    right: &Path,
    baseline_path: &Path,
) -> io::Result<PreparedLocalBidirectionalRun> {
    validate_strict_queue_operation(queue, operation_id, baseline_path)?;
    validate_pair_name(pair_name)?;
    // Ein terminales Journal bindet bereits die vollständige Datenwirkung. Dieser
    // lokale Check kommt vor Root-Scans, damit Resume keinen alten Plan mehr öffnet.
    let store = BaselineStore::open(baseline_path)?;
    let mut journal = store.load_run_journal()?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            tr("Kein Laufjournal vorhanden", "No run journal present"),
        )
    })?;
    reject_completed_run_recovery(&journal)?;
    // Alte Journale können einen Plan enthalten, den die aktuelle Version wegen
    // eines einseitig übersprungenen Erstkonflikts nicht mehr ausführen darf. Die
    // Schranke wird unmittelbar aus dem bereits validierten Journal gelesen, bevor
    // eine Typwechselnormalisierung, Restore-Probe oder Projektion mutieren kann.
    let stage_blocker = local_stage_blocker(&journal.plan);
    let (left_root, right_root) = crate::sync::validate_local_sync_roots(left, right)?;
    crate::real_mode::validate_real_target(&left_root)?;
    crate::real_mode::validate_real_target(&right_root)?;
    let left_parent = std::fs::canonicalize(left_root.parent().ok_or_else(|| {
        invalid_input(tr(
            "Linker Root besitzt keinen Elternordner",
            "Left root has no parent folder",
        ))
    })?)?;
    let right_parent = std::fs::canonicalize(right_root.parent().ok_or_else(|| {
        invalid_input(tr(
            "Rechter Root besitzt keinen Elternordner",
            "Right root has no parent folder",
        ))
    })?)?;
    let protect_quarantine =
        crate::real_mode::is_home_root(&left_root)? || crate::real_mode::is_home_root(&right_root)?;
    let left_vfs = local_sync_vfs(&left_parent, &left_root, protect_quarantine)?;
    let right_vfs = local_sync_vfs(&right_parent, &right_root, protect_quarantine)?;
    let staging = strict_staging_binding(
        queue,
        operation_id,
        left_vfs.clone(),
        &left_root,
        right_vfs.clone(),
        &right_root,
        None,
    )?;
    let (mut left_snapshot, mut right_snapshot) = guarded_local_snapshots(
        left_vfs.as_ref(),
        &left_root,
        right_vfs.as_ref(),
        &right_root,
        &staging,
    )?;
    let baseline = store.load()?;
    if baseline.as_ref().map(|value| value.body_digest) != journal.baseline_digest
        || EndpointBinding::local(&left_snapshot.root_identity)? != journal.left_binding
        || EndpointBinding::local(&right_snapshot.root_identity)? != journal.right_binding
    {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            tr(
                "Baseline oder Endpunktbindung änderte sich seit dem Lauf",
                "Baseline or endpoint binding changed since the run",
            ),
        ));
    }
    if stage_blocker.is_none() {
        recover_type_change(
            &store,
            &mut journal,
            &mut left_snapshot,
            &mut right_snapshot,
            LocalEndpointPair {
                staging_guard: &staging,
                left_vfs: left_vfs.as_ref(),
                left_root: &left_root,
                right_vfs: right_vfs.as_ref(),
                right_root: &right_root,
            },
        )?;
    }
    let prefix = recovery_prefix(&journal, &left_snapshot, &right_snapshot)?;
    // Ein gesperrter Plan darf beim Resume nichts anfassen: weder das Journal
    // umschreiben noch über die Vorbereitung eine Schreibprobe auslösen.
    let (prepared_runs, prepared_run_ordinals, deferred_run_ordinals) = if stage_blocker.is_none() {
        resume_projection_runs(
            &store,
            &mut journal,
            prefix,
            || {
                LocalProjectionContext::local(
                    left_vfs.clone(),
                    right_vfs.clone(),
                    left_root.clone(),
                    right_root.clone(),
                    staging.clone(),
                )
            },
            tr(
                "Resume-Vorbereitung verlor eine offene Journalprojektion",
                "An open journal projection was lost while preparing to resume",
            ),
        )?
    } else {
        (Vec::new(), Vec::new(), Vec::new())
    };
    let backup_confirmation_required = journal.plan.actions.iter().any(|action| {
        matches!(
            action,
            BidirectionalAction::ConflictCopy { .. }
                | BidirectionalAction::Copy {
                    expected_target: Some(_),
                    ..
                }
                | BidirectionalAction::TypeSwap { .. }
                | BidirectionalAction::Delete { .. }
                | BidirectionalAction::Tombstone { .. }
        )
    });
    let now = std::time::SystemTime::now();
    let expires_at = now + crate::REAL_PERMIT_LIFETIME;
    let preview = LocalBidirectionalPreview {
        conflict_details: bidirectional_conflict_views(
            &journal.plan,
            &left_snapshot,
            &right_snapshot,
        )?,
        plan: journal.plan.clone(),
        confirmation_phrase: bidirectional_phrase(pair_name)?,
        scope_warnings: bidirectional_scope_warnings(
            &journal.plan,
            &journal.left_snapshot,
            &left_root,
            &journal.right_snapshot,
            &right_root,
        )?,
        expires_at_unix_ms: expires_at
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_millis(),
        backup_confirmation_required,
        stage_blocker,
    };
    let left_endpoint = crate::ProviderEndpoint::local(&left_root)?;
    let right_endpoint = crate::ProviderEndpoint::local(&right_root)?;
    staging.check(false, false)?;
    Ok(PreparedLocalBidirectionalRun {
        staging,
        pair_id: journal.pair_id,
        left_root,
        right_root,
        left_vfs,
        right_vfs,
        left_endpoint,
        right_endpoint,
        left_binding: journal.left_binding,
        right_binding: journal.right_binding,
        left_snapshot,
        right_snapshot,
        baseline,
        store,
        prepared_runs,
        prepared_run_ordinals,
        deferred_run_ordinals,
        preview,
        expires_at,
        journal_required: true,
        discard_allowed: false,
    })
}

/// Bereitet den rückwärts laufenden Rollback bestätigter Teilprojektionen vor.
/// Dateien, Verzeichnisunterbäume und Typwechsel bleiben an ihre Journalzustände gebunden.
pub fn prepare_local_bidirectional_rollback(
    pair_name: &str,
    left: &Path,
    right: &Path,
    baseline_path: &Path,
) -> io::Result<PreparedLocalBidirectionalRollback> {
    let _ = (pair_name, left, right, baseline_path);
    Err(strict_queue_context_required())
}

pub fn prepare_local_bidirectional_rollback_for_queue(
    queue: &crate::OperationQueue,
    pair_name: &str,
    left: &Path,
    right: &Path,
    baseline_path: &Path,
) -> io::Result<PreparedLocalBidirectionalRollback> {
    prepare_local_bidirectional_rollback_for_queue_owned(
        queue,
        None,
        pair_name,
        left,
        right,
        baseline_path,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn prepare_local_bidirectional_rollback_for_queue_operation(
    queue: &crate::OperationQueue,
    operation_id: &str,
    pair_name: &str,
    left: &Path,
    right: &Path,
    baseline_path: &Path,
) -> io::Result<PreparedLocalBidirectionalRollback> {
    prepare_local_bidirectional_rollback_for_queue_owned(
        queue,
        Some(operation_id),
        pair_name,
        left,
        right,
        baseline_path,
    )
}

#[allow(clippy::too_many_arguments)]
fn prepare_local_bidirectional_rollback_for_queue_owned(
    queue: &crate::OperationQueue,
    operation_id: Option<&str>,
    pair_name: &str,
    left: &Path,
    right: &Path,
    baseline_path: &Path,
) -> io::Result<PreparedLocalBidirectionalRollback> {
    validate_strict_queue_operation(queue, operation_id, baseline_path)?;
    validate_pair_name(pair_name)?;
    // RollbackCommitted darf auch bei inzwischen gedrifteten Roots niemals als
    // zweiter Rollback interpretiert werden. Offen ist ausschließlich Cleanup.
    let store = BaselineStore::open(baseline_path)?;
    let mut journal = store.load_run_journal()?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            tr("Kein Laufjournal vorhanden", "No run journal present"),
        )
    })?;
    reject_completed_run_recovery(&journal)?;
    let (left_root, right_root) = crate::sync::validate_local_sync_roots(left, right)?;
    let left_parent = std::fs::canonicalize(left_root.parent().ok_or_else(|| {
        invalid_input(tr(
            "Linker Root besitzt keinen Elternordner",
            "Left root has no parent folder",
        ))
    })?)?;
    let right_parent = std::fs::canonicalize(right_root.parent().ok_or_else(|| {
        invalid_input(tr(
            "Rechter Root besitzt keinen Elternordner",
            "Right root has no parent folder",
        ))
    })?)?;
    let protect_quarantine =
        crate::real_mode::is_home_root(&left_root)? || crate::real_mode::is_home_root(&right_root)?;
    let left_vfs = local_sync_vfs(&left_parent, &left_root, protect_quarantine)?;
    let right_vfs = local_sync_vfs(&right_parent, &right_root, protect_quarantine)?;
    let staging = strict_staging_binding(
        queue,
        operation_id,
        left_vfs.clone(),
        &left_root,
        right_vfs.clone(),
        &right_root,
        None,
    )?;
    let (mut left_snapshot, mut right_snapshot) = guarded_local_snapshots(
        left_vfs.as_ref(),
        &left_root,
        right_vfs.as_ref(),
        &right_root,
        &staging,
    )?;
    if store.load()?.map(|value| value.body_digest) != journal.baseline_digest
        || EndpointBinding::local(&left_snapshot.root_identity)? != journal.left_binding
        || EndpointBinding::local(&right_snapshot.root_identity)? != journal.right_binding
    {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            tr(
                "Rollback-Baseline oder Endpunktbindung ist nicht mehr gültig",
                "Rollback baseline or endpoint binding is no longer valid",
            ),
        ));
    }
    recover_type_change(
        &store,
        &mut journal,
        &mut left_snapshot,
        &mut right_snapshot,
        LocalEndpointPair {
            staging_guard: &staging,
            left_vfs: left_vfs.as_ref(),
            left_root: &left_root,
            right_vfs: right_vfs.as_ref(),
            right_root: &right_root,
        },
    )?;
    let committed = journal
        .projections
        .iter()
        .take_while(|projection| projection.state == BidirectionalProjectionState::Committed)
        .count();
    let running = journal.state != BidirectionalRunState::RollingBack
        && journal
            .projections
            .get(committed)
            .is_some_and(|projection| projection.state == BidirectionalProjectionState::Running);
    let maximum = committed + usize::from(running);
    let prefix = if journal.rollback_step.is_some() {
        normalize_rollback_step(
            &mut journal,
            &left_snapshot,
            &right_snapshot,
            maximum,
            LocalEndpointPair {
                staging_guard: &staging,
                left_vfs: left_vfs.as_ref(),
                left_root: &left_root,
                right_vfs: right_vfs.as_ref(),
                right_root: &right_root,
            },
        )?
    } else {
        observed_projection_prefix(&journal, &left_snapshot, &right_snapshot, 0, maximum)?
    };
    if prefix == 0 && journal.state != BidirectionalRunState::RollingBack {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Rollback besitzt keinen committed Teilzustand; unverändert verwerfen verwenden",
                "Rollback has no committed partial state. Discard the unchanged run instead.",
            ),
        ));
    }
    for index in 0..prefix {
        projection_rollback_units(&journal, index)?;
    }
    for (index, projection) in journal.projections.iter_mut().enumerate() {
        projection.state = if index < prefix {
            BidirectionalProjectionState::Committed
        } else {
            BidirectionalProjectionState::Prepared
        };
        if index >= prefix {
            projection.quarantine = None;
        }
    }
    journal.state = BidirectionalRunState::RollingBack;
    journal.refresh_digest()?;
    store.save_run_journal(&journal)?;
    let now = std::time::SystemTime::now();
    let expires_at = now + crate::REAL_PERMIT_LIFETIME;
    let preview = LocalBidirectionalRollbackPreview {
        pair_id: journal.pair_id,
        committed_projections: prefix as u64,
        confirmation_phrase: rollback_phrase(pair_name)?,
        expires_at_unix_ms: expires_at
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_millis(),
    };
    staging.check(false, false)?;
    Ok(PreparedLocalBidirectionalRollback {
        staging,
        left_root,
        right_root,
        left_vfs,
        right_vfs,
        left_snapshot,
        right_snapshot,
        store,
        journal,
        preview,
        expires_at,
    })
}

/// Kompatibler SFTP-Einstieg für providerneutrales Resume.
pub fn prepare_resume_sftp_bidirectional(
    pair_name: &str,
    left: crate::ProviderEndpoint,
    right: crate::ProviderEndpoint,
    baseline_path: &Path,
) -> io::Result<PreparedProviderBidirectionalRun> {
    validate_sftp_pair(&left, &right)?;
    prepare_resume_provider_bidirectional(pair_name, left, right, baseline_path)
}

/// Verbindet einen offenen Providerlauf mit frischen Sitzungen und bereitet nur den
/// noch fehlenden, capability-geprüften Projektionssuffix neu vor.
pub fn prepare_resume_provider_bidirectional(
    pair_name: &str,
    left: crate::ProviderEndpoint,
    right: crate::ProviderEndpoint,
    baseline_path: &Path,
) -> io::Result<PreparedProviderBidirectionalRun> {
    let _ = (pair_name, left, right, baseline_path);
    Err(strict_queue_context_required())
}

pub fn prepare_resume_provider_bidirectional_for_queue(
    queue: &crate::OperationQueue,
    pair_name: &str,
    left: crate::ProviderEndpoint,
    right: crate::ProviderEndpoint,
    baseline_path: &Path,
) -> io::Result<PreparedProviderBidirectionalRun> {
    prepare_resume_provider_bidirectional_for_queue_owned(
        queue,
        None,
        pair_name,
        left,
        right,
        baseline_path,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn prepare_resume_provider_bidirectional_for_queue_operation(
    queue: &crate::OperationQueue,
    operation_id: &str,
    pair_name: &str,
    left: crate::ProviderEndpoint,
    right: crate::ProviderEndpoint,
    baseline_path: &Path,
) -> io::Result<PreparedProviderBidirectionalRun> {
    prepare_resume_provider_bidirectional_for_queue_owned(
        queue,
        Some(operation_id),
        pair_name,
        left,
        right,
        baseline_path,
    )
}

#[allow(clippy::too_many_arguments)]
fn prepare_resume_provider_bidirectional_for_queue_owned(
    queue: &crate::OperationQueue,
    operation_id: Option<&str>,
    pair_name: &str,
    left: crate::ProviderEndpoint,
    right: crate::ProviderEndpoint,
    baseline_path: &Path,
) -> io::Result<PreparedProviderBidirectionalRun> {
    validate_strict_queue_operation(queue, operation_id, baseline_path)?;
    validate_pair_name(pair_name)?;
    validate_remote_pair(&left, &right)?;
    // Ein bereits abgeschlossener Lauf braucht nur noch lokalen Journalabbau.
    // Deshalb lesen wir diesen Zustand vor jedem neuen Providerkontakt: Resume darf
    // weder eine neue Sitzung öffnen noch die ursprünglichen Datenwirkungen starten.
    let store = BaselineStore::open(baseline_path)?;
    let mut journal = store.load_run_journal()?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            tr("Kein Laufjournal vorhanden", "No run journal present"),
        )
    })?;
    reject_completed_run_recovery(&journal)?;
    let (left_vfs, left_root, left_binding) = left.bidirectional_snapshot_context()?;
    let (right_vfs, right_root, right_binding) = right.bidirectional_snapshot_context()?;
    let staging = strict_staging_binding(
        queue,
        operation_id,
        left_vfs.clone(),
        &left_root,
        right_vfs.clone(),
        &right_root,
        Some((&left_binding, &right_binding)),
    )?;
    let (mut left_snapshot, mut right_snapshot) = guarded_local_snapshots(
        left_vfs.as_ref(),
        &left_root,
        right_vfs.as_ref(),
        &right_root,
        &staging,
    )?;
    if provider_plan_stage_blocker(&journal.plan).is_some() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            tr(
                "Laufjournal gehört nicht zu einer offenen Remote-Providerfreigabe",
                "Run journal does not belong to an open remote provider authorization",
            ),
        ));
    }
    let left_effects = provider_effect_capabilities(&left, &journal.plan, EndpointSide::Left);
    let right_effects = provider_effect_capabilities(&right, &journal.plan, EndpointSide::Right);
    if provider_stage_blocker(
        &journal.plan,
        &journal.left_snapshot,
        &journal.right_snapshot,
        &left_effects,
        &right_effects,
    )
    .is_some()
    {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            tr(
                "Laufjournal gehört nicht zu einer offenen Remote-Providerfreigabe",
                "Run journal does not belong to an open remote provider authorization",
            ),
        ));
    }
    let baseline = store.load()?;
    if baseline.as_ref().map(|value| value.body_digest) != journal.baseline_digest
        || !bindings_match_same_snapshot(&journal.left_binding, &left_binding, &left_snapshot)?
        || !bindings_match_same_snapshot(&journal.right_binding, &right_binding, &right_snapshot)?
    {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            tr(
                "Baseline oder Remote-Endpunktbindung änderte sich seit dem Lauf",
                "Baseline or remote endpoint binding changed since the run",
            ),
        ));
    }
    recover_type_change(
        &store,
        &mut journal,
        &mut left_snapshot,
        &mut right_snapshot,
        LocalEndpointPair {
            staging_guard: &staging,
            left_vfs: left_vfs.as_ref(),
            left_root: &left_root,
            right_vfs: right_vfs.as_ref(),
            right_root: &right_root,
        },
    )?;
    let prefix = recovery_prefix(&journal, &left_snapshot, &right_snapshot)?;
    let (prepared_runs, prepared_run_ordinals, deferred_run_ordinals) = resume_projection_runs(
        &store,
        &mut journal,
        prefix,
        || {
            LocalProjectionContext::new(
                left_vfs.clone(),
                right_vfs.clone(),
                left.clone(),
                right.clone(),
                left_root.clone(),
                right_root.clone(),
                staging.clone(),
            )
        },
        tr(
            "Remote-Resume verlor eine offene Journalprojektion",
            "An open journal projection was lost while preparing to resume the remote run",
        ),
    )?;
    let now = std::time::SystemTime::now();
    let expires_at = now + crate::REAL_PERMIT_LIFETIME;
    let preview = LocalBidirectionalPreview {
        conflict_details: bidirectional_conflict_views(
            &journal.plan,
            &left_snapshot,
            &right_snapshot,
        )?,
        plan: journal.plan.clone(),
        confirmation_phrase: bidirectional_phrase(pair_name)?,
        scope_warnings: bidirectional_scope_warnings(
            &journal.plan,
            &journal.left_snapshot,
            &left_root,
            &journal.right_snapshot,
            &right_root,
        )?,
        expires_at_unix_ms: expires_at
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_millis(),
        backup_confirmation_required: true,
        stage_blocker: None,
    };
    staging.check(false, false)?;
    Ok(PreparedLocalBidirectionalRun {
        staging,
        pair_id: journal.pair_id,
        left_root,
        right_root,
        left_vfs,
        right_vfs,
        left_endpoint: left,
        right_endpoint: right,
        // Ein authentisierter Legacy-Vergleich autorisiert diesen Recoverylauf;
        // der nächste Baseline-Commit schreibt danach ausschließlich Schema 2.
        left_binding,
        right_binding,
        left_snapshot,
        right_snapshot,
        baseline,
        store,
        prepared_runs,
        prepared_run_ordinals,
        deferred_run_ordinals,
        preview,
        expires_at,
        journal_required: true,
        discard_allowed: false,
    })
}

/// Kompatibler SFTP-Einstieg für providerneutralen Rollback.
pub fn prepare_sftp_bidirectional_rollback(
    pair_name: &str,
    left: crate::ProviderEndpoint,
    right: crate::ProviderEndpoint,
    baseline_path: &Path,
) -> io::Result<PreparedProviderBidirectionalRollback> {
    validate_sftp_pair(&left, &right)?;
    prepare_provider_bidirectional_rollback(pair_name, left, right, baseline_path)
}

/// Bereitet den vollständigen Rückweg eines capability-geprüften Remote-Teilcommits
/// vor. Aktuelle Versionen wandern zuerst in eine manifestierte Quarantäne; ein
/// unbekannter Name wird niemals ersetzt oder gelöscht.
pub fn prepare_provider_bidirectional_rollback(
    pair_name: &str,
    left: crate::ProviderEndpoint,
    right: crate::ProviderEndpoint,
    baseline_path: &Path,
) -> io::Result<PreparedProviderBidirectionalRollback> {
    let _ = (pair_name, left, right, baseline_path);
    Err(strict_queue_context_required())
}

pub fn prepare_provider_bidirectional_rollback_for_queue(
    queue: &crate::OperationQueue,
    pair_name: &str,
    left: crate::ProviderEndpoint,
    right: crate::ProviderEndpoint,
    baseline_path: &Path,
) -> io::Result<PreparedProviderBidirectionalRollback> {
    prepare_provider_bidirectional_rollback_for_queue_owned(
        queue,
        None,
        pair_name,
        left,
        right,
        baseline_path,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn prepare_provider_bidirectional_rollback_for_queue_operation(
    queue: &crate::OperationQueue,
    operation_id: &str,
    pair_name: &str,
    left: crate::ProviderEndpoint,
    right: crate::ProviderEndpoint,
    baseline_path: &Path,
) -> io::Result<PreparedProviderBidirectionalRollback> {
    prepare_provider_bidirectional_rollback_for_queue_owned(
        queue,
        Some(operation_id),
        pair_name,
        left,
        right,
        baseline_path,
    )
}

#[allow(clippy::too_many_arguments)]
fn prepare_provider_bidirectional_rollback_for_queue_owned(
    queue: &crate::OperationQueue,
    operation_id: Option<&str>,
    pair_name: &str,
    left: crate::ProviderEndpoint,
    right: crate::ProviderEndpoint,
    baseline_path: &Path,
) -> io::Result<PreparedProviderBidirectionalRollback> {
    validate_strict_queue_operation(queue, operation_id, baseline_path)?;
    validate_pair_name(pair_name)?;
    validate_remote_pair(&left, &right)?;
    // RollbackCommitted ist bereits vollständig zurückgerollt. Auch hier muss die
    // lokale Abschluss-Recovery vor jedem neuen Providerkontakt gewinnen.
    let store = BaselineStore::open(baseline_path)?;
    let mut journal = store.load_run_journal()?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            tr("Kein Laufjournal vorhanden", "No run journal present"),
        )
    })?;
    reject_completed_run_recovery(&journal)?;
    let (left_vfs, left_root, left_binding) = left.bidirectional_snapshot_context()?;
    let (right_vfs, right_root, right_binding) = right.bidirectional_snapshot_context()?;
    let staging = strict_staging_binding(
        queue,
        operation_id,
        left_vfs.clone(),
        &left_root,
        right_vfs.clone(),
        &right_root,
        Some((&left_binding, &right_binding)),
    )?;
    let (mut left_snapshot, mut right_snapshot) = guarded_local_snapshots(
        left_vfs.as_ref(),
        &left_root,
        right_vfs.as_ref(),
        &right_root,
        &staging,
    )?;
    if provider_plan_stage_blocker(&journal.plan).is_some() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            tr(
                "Remote-Rollback-Plan besitzt einen unbeantworteten Planblocker",
                "Remote rollback plan has an unresolved blocker",
            ),
        ));
    }
    let left_effects = provider_effect_capabilities(&left, &journal.plan, EndpointSide::Left);
    let right_effects = provider_effect_capabilities(&right, &journal.plan, EndpointSide::Right);
    if provider_stage_blocker(
        &journal.plan,
        &journal.left_snapshot,
        &journal.right_snapshot,
        &left_effects,
        &right_effects,
    )
    .is_some()
        || store.load()?.map(|value| value.body_digest) != journal.baseline_digest
        || !bindings_match_same_snapshot(&journal.left_binding, &left_binding, &left_snapshot)?
        || !bindings_match_same_snapshot(&journal.right_binding, &right_binding, &right_snapshot)?
    {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            tr(
                "Remote-Rollback-Baseline oder Endpunktbindung ist nicht mehr gültig",
                "Remote rollback baseline or endpoint binding is no longer valid",
            ),
        ));
    }
    recover_type_change(
        &store,
        &mut journal,
        &mut left_snapshot,
        &mut right_snapshot,
        LocalEndpointPair {
            staging_guard: &staging,
            left_vfs: left_vfs.as_ref(),
            left_root: &left_root,
            right_vfs: right_vfs.as_ref(),
            right_root: &right_root,
        },
    )?;
    let committed = journal
        .projections
        .iter()
        .take_while(|projection| projection.state == BidirectionalProjectionState::Committed)
        .count();
    let running = journal.state != BidirectionalRunState::RollingBack
        && journal
            .projections
            .get(committed)
            .is_some_and(|projection| projection.state == BidirectionalProjectionState::Running);
    let maximum = committed + usize::from(running);
    let prefix = if journal.rollback_step.is_some() {
        normalize_rollback_step(
            &mut journal,
            &left_snapshot,
            &right_snapshot,
            maximum,
            LocalEndpointPair {
                staging_guard: &staging,
                left_vfs: left_vfs.as_ref(),
                left_root: &left_root,
                right_vfs: right_vfs.as_ref(),
                right_root: &right_root,
            },
        )?
    } else {
        observed_projection_prefix(&journal, &left_snapshot, &right_snapshot, 0, maximum)?
    };
    if prefix == 0 && journal.state != BidirectionalRunState::RollingBack {
        return Err(invalid_input(tr(
            "Remote-Rollback besitzt keinen committed Teilzustand",
            "Remote rollback has no committed partial state",
        )));
    }
    for index in 0..prefix {
        projection_rollback_units(&journal, index)?;
    }
    for (index, projection) in journal.projections.iter_mut().enumerate() {
        projection.state = if index < prefix {
            BidirectionalProjectionState::Committed
        } else {
            BidirectionalProjectionState::Prepared
        };
        if index >= prefix {
            projection.quarantine = None;
        }
    }
    journal.state = BidirectionalRunState::RollingBack;
    journal.refresh_digest()?;
    store.save_run_journal(&journal)?;
    let now = std::time::SystemTime::now();
    let expires_at = now + crate::REAL_PERMIT_LIFETIME;
    let preview = LocalBidirectionalRollbackPreview {
        pair_id: journal.pair_id,
        committed_projections: prefix as u64,
        confirmation_phrase: rollback_phrase(pair_name)?,
        expires_at_unix_ms: expires_at
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_millis(),
    };
    staging.check(false, false)?;
    Ok(PreparedLocalBidirectionalRollback {
        staging,
        left_root,
        right_root,
        left_vfs,
        right_vfs,
        left_snapshot,
        right_snapshot,
        store,
        journal,
        preview,
        expires_at,
    })
}

impl PreparedLocalBidirectionalRollback {
    pub fn preview(&self) -> &LocalBidirectionalRollbackPreview {
        &self.preview
    }

    pub fn confirm_effects(
        self,
        effects_confirmed: bool,
    ) -> io::Result<LocalBidirectionalRollback> {
        if !effects_confirmed {
            return Err(crate::real_mode::confirmation_mismatch(tr(
                "Die angezeigte Wiederherstellung wurde nicht bestätigt",
                "The displayed recovery was not confirmed",
            )));
        }
        let phrase = self.preview.confirmation_phrase.clone();
        self.confirm(&phrase)
    }

    pub fn confirm(self, phrase: &str) -> io::Result<LocalBidirectionalRollback> {
        if phrase != self.preview.confirmation_phrase {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                tr(
                    "Rollback-Bestätigungsphrase stimmt nicht exakt überein",
                    "The rollback confirmation phrase does not match exactly",
                ),
            ));
        }
        if std::time::SystemTime::now() > self.expires_at {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                tr(
                    "Rollback-Vorbereitung ist älter als zehn Minuten",
                    "Rollback preparation is more than ten minutes old",
                ),
            ));
        }
        if self.store.load_run_journal()? != Some(self.journal.clone()) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                tr(
                    "Rollback-Journal änderte sich seit der Vorschau",
                    "Rollback journal changed since the preview",
                ),
            ));
        }
        let (left, right) = guarded_local_snapshots(
            self.left_vfs.as_ref(),
            &self.left_root,
            self.right_vfs.as_ref(),
            &self.right_root,
            &self.staging,
        )?;
        if left != self.left_snapshot || right != self.right_snapshot {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                tr(
                    "Rollback-Bäume änderten sich seit der Vorschau",
                    "Rollback trees changed since the preview",
                ),
            ));
        }
        Ok(LocalBidirectionalRollback {
            staging: self.staging,
            left_root: self.left_root,
            right_root: self.right_root,
            left_vfs: self.left_vfs,
            right_vfs: self.right_vfs,
            store: self.store,
            journal: self.journal,
        })
    }
}

fn check_bidirectional_confirmation_deadline(expires_at: std::time::SystemTime) -> io::Result<()> {
    if std::time::SystemTime::now() > expires_at {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            tr(
                "Bidirektionale Vorbereitung ist älter als zehn Minuten",
                "Bidirectional preparation is more than ten minutes old",
            ),
        ));
    }
    Ok(())
}

impl PreparedLocalBidirectionalRun {
    pub(crate) fn confirmation_deadline(&self) -> io::Result<std::time::SystemTime> {
        check_bidirectional_confirmation_deadline(self.expires_at)?;
        Ok(self.expires_at)
    }

    pub(crate) fn limit_confirmation_deadline(
        &mut self,
        deadline: std::time::SystemTime,
    ) -> io::Result<()> {
        self.expires_at = self.expires_at.min(deadline);
        for prepared in &mut self.prepared_runs {
            prepared.limit_confirmation_deadline(self.expires_at)?;
        }
        self.preview.expires_at_unix_ms = self
            .expires_at
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_millis();
        Ok(())
    }

    pub(crate) fn baseline_path(&self) -> &Path {
        &self.store.path
    }

    pub(crate) fn staging_queue(&self) -> &Path {
        &self.staging.owner().queue
    }

    pub(crate) fn matches_queue_roots(&self, left: &Path, right: &Path) -> bool {
        let matches = |path: &Path, root: &Path, endpoint: &crate::ProviderEndpoint| {
            if endpoint.kind() == crate::ProviderKind::Local {
                std::fs::canonicalize(path).is_ok_and(|canonical| canonical == root)
            } else {
                path == root
            }
        };
        matches(left, &self.left_root, &self.left_endpoint)
            && matches(right, &self.right_root, &self.right_endpoint)
    }

    /// Berechnet nach jeder Einzelwahl die verbleibenden Optionen aus denselben
    /// gehaltenen Snapshots. Frühere Entscheidungen zählen bei Mengenlimits mit.
    pub fn conflict_choices_after_decisions(
        &self,
        resolutions: &[ConflictResolution],
        expected_digest: [u8; 32],
    ) -> io::Result<Vec<BidirectionalConflictView>> {
        if self.preview.plan.plan_digest != expected_digest {
            return Err(crate::real_mode::plan_drift(tr(
                "Die Konfliktentscheidungen gehören zu einer anderen Vorbereitung",
                "Conflict decisions belong to a different preparation",
            )));
        }
        let resolved = resolve_conflicts(
            &self.preview.plan,
            &self.left_snapshot,
            &self.right_snapshot,
            resolutions,
        )?;
        bidirectional_conflict_views(&resolved, &self.left_snapshot, &self.right_snapshot)
    }

    pub fn preview(&self) -> &LocalBidirectionalPreview {
        &self.preview
    }

    fn reject_before_mutation<T>(&self, error: io::Error) -> io::Result<T> {
        if self.journal_required && self.discard_allowed {
            self.store.remove_run_journal()?;
        }
        Err(error)
    }

    /// Eine noch nicht bestätigte Vorbereitung bewusst verwerfen. Queue und UI
    /// brauchen diesen Weg, wenn ein frischer Scan andere Digests als der gespeicherte
    /// Eintrag liefert; ein mutationsloses Laufjournal darf dann nicht zurückbleiben.
    pub fn discard(&self) -> io::Result<()> {
        if !self.discard_allowed {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                tr(
                    "Eine Resume-Vorbereitung darf das offene Recovery-Journal nicht verwerfen",
                    "A resume preparation cannot discard the open recovery journal",
                ),
            ));
        }
        if self.journal_required {
            // Die Primitive behandelt ein bereits entferntes Journal idempotent,
            // synchronisiert den Elternordner aber auch bei diesem Retry erneut.
            self.store.remove_run_journal()
        } else {
            Ok(())
        }
    }

    fn matches_prepared_journal(&self, journal: &BidirectionalRunJournal) -> bool {
        journal.pair_id == self.pair_id
            && journal.plan_digest == self.preview.plan.plan_digest
            && journal.baseline_digest == self.preview.plan.baseline_digest
            && journal.left_binding == self.left_binding
            && journal.right_binding == self.right_binding
            && journal.left_snapshot_digest == self.left_snapshot.snapshot_digest
            && journal.right_snapshot_digest == self.right_snapshot.snapshot_digest
            && journal.state == BidirectionalRunState::Prepared
            && journal
                .projections
                .iter()
                .all(|projection| projection.state == BidirectionalProjectionState::Prepared)
            && journal.rollback_quarantines.is_empty()
            && journal.rollback_step.is_none()
            && journal.type_swap_step.is_none()
    }

    /// Schließt ausschließlich den Übergang einer bereits nachweislich persistierten
    /// Queueoperation ab. Vor dem Queuecommit darf dieser Weg nie aufgerufen werden.
    /// Meldet das Unlink erst nach sichtbarer Wirkung einen Fehler, ist der Übergang
    /// trotzdem in diesem Prozess abgeschlossen: Ein möglicher Rückfall nach einem
    /// Absturz hinterlässt höchstens das alte, mutationslose Journal und blockiert den
    /// Queue-Lauf beim Neustart fail-closed.
    pub fn finish_enqueue_transition(&self) -> io::Result<()> {
        self.finish_enqueue_transition_using(
            |journal| std::fs::remove_file(journal),
            crate::os_io::sync_dir_if_supported,
        )
    }

    fn finish_enqueue_transition_using(
        &self,
        remove_file: impl FnOnce(&Path) -> io::Result<()>,
        sync_parent: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<()> {
        if !self.discard_allowed {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                tr(
                    "Eine Resume-Vorbereitung kann nicht in eine neue Queueoperation übergehen",
                    "A resume preparation cannot become a new queue operation",
                ),
            ));
        }
        if !self.journal_required {
            return Ok(());
        }
        let before = self.store.load_run_journal()?.ok_or_else(|| {
            invalid_data(tr(
                "Erwartetes Laufjournal fehlt vor dem Queueübergang",
                "Expected run journal is missing before the queue transition",
            ))
        })?;
        if !self.matches_prepared_journal(&before) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                tr(
                    "Laufjournal änderte sich vor dem Queueübergang",
                    "Run journal changed before the queue transition",
                ),
            ));
        }

        match remove_file_and_sync_parent_using(
            &self.store.run_journal_path(),
            remove_file,
            sync_parent,
        ) {
            Ok(()) => Ok(()),
            Err(remove_error) => match self.store.load_run_journal() {
                Ok(None) => Ok(()),
                Ok(Some(after)) if self.matches_prepared_journal(&after) => Err(remove_error),
                Ok(Some(_)) => Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    if is_en() {
                        format!("Run journal changed during the queue transition: {remove_error}")
                    } else {
                        format!(
                            "Laufjournal änderte sich während des Queueübergangs: {remove_error}"
                        )
                    },
                )),
                Err(read_error) => Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    if is_en() {
                        format!(
                            "Queue transition failed and the run journal is unreadable: {remove_error}; {read_error}"
                        )
                    } else {
                        format!(
                            "Queueübergang schlug fehl und das Laufjournal ist nicht lesbar: {remove_error}; {read_error}"
                        )
                    },
                )),
            },
        }
    }

    /// Der normale Sync bestätigt die konkrete Vorschau einmal. Die Phrase und
    /// das externe Backup sind keine technischen Belege; Root-, Baseline-,
    /// Snapshot-, Journal- und Ablaufprüfungen bleiben unverändert verpflichtend.
    pub fn confirm_effects(self, effects_confirmed: bool) -> io::Result<LocalBidirectionalRun> {
        if !effects_confirmed {
            return self.reject_before_mutation(crate::real_mode::confirmation_mismatch(tr(
                "Die angezeigte bidirektionale Wirkung wurde nicht bestätigt",
                "The displayed bidirectional effects were not confirmed",
            )));
        }
        let phrase = self.preview.confirmation_phrase.clone();
        self.confirm(&phrase, true)
    }

    pub fn confirm(
        mut self,
        phrase: &str,
        backup_confirmed: bool,
    ) -> io::Result<LocalBidirectionalRun> {
        if let Some(reason) = &self.preview.stage_blocker {
            return self.reject_before_mutation(io::Error::new(
                io::ErrorKind::Unsupported,
                reason.clone(),
            ));
        }
        if phrase != self.preview.confirmation_phrase {
            return self.reject_before_mutation(io::Error::new(
                io::ErrorKind::PermissionDenied,
                tr(
                    "Bidirektionale Bestätigungsphrase stimmt nicht exakt überein",
                    "The bidirectional confirmation phrase does not match exactly",
                ),
            ));
        }
        if self.preview.backup_confirmation_required && !backup_confirmed {
            return self.reject_before_mutation(io::Error::new(
                io::ErrorKind::PermissionDenied,
                tr(
                    "Bidirektionale Ersetzungen benötigen ein bestätigtes unabhängiges Backup",
                    "Bidirectional replacements require a confirmed independent backup",
                ),
            ));
        }
        if std::time::SystemTime::now() > self.expires_at {
            return self.reject_before_mutation(io::Error::new(
                io::ErrorKind::TimedOut,
                tr(
                    "Bidirektionale Vorbereitung ist älter als zehn Minuten",
                    "Bidirectional preparation is more than ten minutes old",
                ),
            ));
        }
        if self.store.load()? != self.baseline {
            return self.reject_before_mutation(io::Error::new(
                io::ErrorKind::Interrupted,
                tr(
                    "Baseline änderte sich seit der Vorschau",
                    "Baseline changed since the preview",
                ),
            ));
        }
        match (self.journal_required, self.store.load_run_journal()?) {
            (true, Some(journal))
                if journal.pair_id == self.pair_id
                    && journal.plan_digest == self.preview.plan.plan_digest
                    && journal.baseline_digest == self.preview.plan.baseline_digest
                    && journal.state == BidirectionalRunState::Prepared
                    && self.prepared_run_ordinals.len() == self.prepared_runs.len()
                    && self
                        .prepared_run_ordinals
                        .iter()
                        .chain(&self.deferred_run_ordinals)
                        .all(|ordinal| {
                            journal.projections.get(*ordinal).is_some_and(|projection| {
                                projection.state == BidirectionalProjectionState::Prepared
                            })
                        }) => {}
            (false, None) => {}
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    tr(
                        "Laufjournal änderte sich seit der Vorschau",
                        "Run journal changed since the preview",
                    ),
                ));
            }
        }
        let (fresh_left, fresh_right) = guarded_local_snapshots(
            self.left_vfs.as_ref(),
            &self.left_root,
            self.right_vfs.as_ref(),
            &self.right_root,
            &self.staging,
        )?;
        if fresh_left != self.left_snapshot || fresh_right != self.right_snapshot {
            return self.reject_before_mutation(io::Error::new(
                io::ErrorKind::Interrupted,
                tr(
                    "Linker oder rechter Baum änderte sich seit der Vorschau",
                    "Left or right tree changed since the preview",
                ),
            ));
        }
        if let Err(error) = self.confirmation_deadline() {
            return self.reject_before_mutation(error);
        }
        let mut runs = Vec::with_capacity(self.prepared_runs.len());
        for prepared in std::mem::take(&mut self.prepared_runs) {
            let internal_phrase = prepared.preview().confirmation_phrase.clone();
            runs.push(prepared.confirm(&internal_phrase, backup_confirmed)?);
        }
        if let Err(error) = self.confirmation_deadline() {
            return self.reject_before_mutation(error);
        }
        let commit_required = self.baseline.is_none()
            || self.baseline.as_ref().is_some_and(|baseline| {
                baseline.version != BASELINE_VERSION
                    || baseline.left_binding != self.left_binding
                    || baseline.right_binding != self.right_binding
                    || baseline_has_quarantine_paths(baseline)
            })
            || self
                .preview
                .plan
                .actions
                .iter()
                .any(|action| !matches!(action, BidirectionalAction::SkippedConflict { .. }));
        Ok(LocalBidirectionalRun {
            staging: self.staging,
            pair_id: self.pair_id,
            left_root: self.left_root,
            right_root: self.right_root,
            left_vfs: self.left_vfs,
            right_vfs: self.right_vfs,
            left_endpoint: self.left_endpoint,
            right_endpoint: self.right_endpoint,
            left_binding: self.left_binding,
            right_binding: self.right_binding,
            baseline: self.baseline,
            plan: self.preview.plan,
            store: self.store,
            runs,
            run_ordinals: self.prepared_run_ordinals,
            deferred_run_ordinals: self.deferred_run_ordinals,
            commit_required,
            journal_required: self.journal_required,
            backup_confirmed,
            expires_at: self.expires_at,
        })
    }
}

fn cancelled_projection_error(message: &str, result: &crate::SyncStats) -> io::Error {
    crate::error::with_recovery_paths(
        io::Error::new(io::ErrorKind::Interrupted, message),
        &result.temp_recovery_paths,
    )
}

impl LocalBidirectionalRun {
    pub fn execute(
        self,
        cancel: &crate::Cancel,
        on_progress: &mut dyn FnMut(&crate::Progress),
    ) -> io::Result<LocalBidirectionalStats> {
        let mut stats = Vec::with_capacity(self.runs.len() + self.deferred_run_ordinals.len());
        // Folgeprüfungen und Journalfehler dürfen Reste bereits ausgeführter
        // Projektionen nicht verdecken. Der aktuelle Syncfehler bringt eigene
        // Pfade mit; die Fehlerhülle ergänzt die früheren ohne Duplikate.
        let (baseline_generation, baseline_committed) = self
            .execute_with_stats(cancel, on_progress, &mut stats)
            .map_err(|error| {
                let paths = stats
                    .iter()
                    .flat_map(|result| result.temp_recovery_paths.iter().cloned())
                    .collect::<Vec<_>>();
                crate::error::with_recovery_paths(error, &paths)
            })?;
        Ok(LocalBidirectionalStats {
            execution_class: None,
            runs: stats,
            baseline_generation,
            baseline_committed,
        })
    }

    fn execute_with_stats(
        self,
        cancel: &crate::Cancel,
        on_progress: &mut dyn FnMut(&crate::Progress),
        stats: &mut Vec<crate::SyncStats>,
    ) -> io::Result<(u64, bool)> {
        let LocalBidirectionalRun {
            staging,
            pair_id,
            left_root,
            right_root,
            left_vfs,
            right_vfs,
            left_endpoint,
            right_endpoint,
            left_binding,
            right_binding,
            baseline,
            plan,
            store,
            runs,
            run_ordinals,
            deferred_run_ordinals,
            commit_required,
            journal_required,
            backup_confirmed,
            expires_at,
        } = self;
        check_bidirectional_confirmation_deadline(expires_at)?;
        staging.check(false, false)?;
        if store.load()? != baseline {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                tr(
                    "Baseline änderte sich nach der Permit-Ausgabe",
                    "Baseline changed after the permit was issued",
                ),
            ));
        }
        for (index, run) in run_ordinals.into_iter().zip(runs) {
            check_bidirectional_confirmation_deadline(expires_at)?;
            staging.check(false, false)?;
            if journal_required {
                store.update_run_journal(|journal| {
                    let projection = journal.projections.get_mut(index).ok_or_else(|| {
                        invalid_data(tr(
                            "Journalprojektion fehlt",
                            "Journal projection is missing",
                        ))
                    })?;
                    if projection.state != BidirectionalProjectionState::Prepared {
                        return Err(invalid_data(tr(
                            "Journalprojektion besitzt vor dem Start falschen Zustand",
                            "Journal projection is in the wrong state before execution",
                        )));
                    }
                    projection.state = BidirectionalProjectionState::Running;
                    journal.state = BidirectionalRunState::Running;
                    Ok(())
                })?;
            }
            let result_index = stats.len();
            stats.push(run.execute(cancel, on_progress)?);
            let result = &stats[result_index];
            if result.cancelled {
                return Err(cancelled_projection_error(
                    tr(
                        "Bidirektionaler Lauf wurde vor dem Baseline-Commit abgebrochen",
                        "Bidirectional run was canceled before committing the baseline",
                    ),
                    result,
                ));
            }
            if journal_required {
                store.update_run_journal(|journal| {
                    let projection = journal.projections.get_mut(index).ok_or_else(|| {
                        invalid_data(tr(
                            "Journalprojektion fehlt",
                            "Journal projection is missing",
                        ))
                    })?;
                    if projection.state != BidirectionalProjectionState::Running {
                        return Err(invalid_data(tr(
                            "Journalprojektion besitzt nach dem Lauf falschen Zustand",
                            "Journal projection is in the wrong state after execution",
                        )));
                    }
                    projection.state = BidirectionalProjectionState::Committed;
                    projection.quarantine = result.quarantine.clone();
                    Ok(())
                })?;
            }
        }
        if !deferred_run_ordinals.is_empty() {
            let context = LocalProjectionContext::new(
                left_vfs.clone(),
                right_vfs.clone(),
                left_endpoint.clone(),
                right_endpoint.clone(),
                left_root.clone(),
                right_root.clone(),
                staging.clone(),
            )?;
            for index in deferred_run_ordinals {
                check_bidirectional_confirmation_deadline(expires_at)?;
                if cancel.is_cancelled() {
                    return Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        tr(
                            "Bidirektionaler Lauf wurde vor der aufgeschobenen Projektion abgebrochen",
                            "Bidirectional run was canceled before the deferred projection",
                        ),
                    ));
                }
                let journal = store.load_run_journal()?.ok_or_else(|| {
                    invalid_data(tr(
                        "Aufgeschobene Projektion besitzt kein Journal",
                        "Deferred projection has no journal",
                    ))
                })?;
                let (fresh_left, fresh_right) = guarded_local_snapshots(
                    left_vfs.as_ref(),
                    &left_root,
                    right_vfs.as_ref(),
                    &right_root,
                    &staging,
                )?;
                if !snapshots_match_projection_prefix(&journal, &fresh_left, &fresh_right, index)? {
                    let (expected_left, expected_right) =
                        expected_maps_after_prefix(&journal, index)?;
                    return Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        if is_en() {
                            format!(
                                "Deferred projection changed beyond the effects already bound to the plan: {}",
                                first_pair_map_mismatch(
                                    &expected_left,
                                    &expected_right,
                                    &owned_snapshot_map(&fresh_left),
                                    &owned_snapshot_map(&fresh_right),
                                )
                            )
                        } else {
                            format!(
                                "Aufgeschobene Projektion driftete außerhalb der gebundenen Vorwirkungen: {}",
                                first_pair_map_mismatch(
                                    &expected_left,
                                    &expected_right,
                                    &owned_snapshot_map(&fresh_left),
                                    &owned_snapshot_map(&fresh_right),
                                )
                            )
                        },
                    ));
                }
                // Der vorgeschaltete Scan darf die ursprüngliche Freigabe nicht
                // überleben und danach erstmals einen Wirkungsabschnitt starten.
                check_bidirectional_confirmation_deadline(expires_at)?;
                store.update_run_journal(|journal| {
                    let projection = journal.projections.get_mut(index).ok_or_else(|| {
                        invalid_data(tr(
                            "Aufgeschobene Journalprojektion fehlt",
                            "Deferred journal projection is missing",
                        ))
                    })?;
                    if projection.state != BidirectionalProjectionState::Prepared {
                        return Err(invalid_data(tr(
                            "Aufgeschobene Projektion besitzt falschen Zustand",
                            "Deferred projection is in the wrong state",
                        )));
                    }
                    projection.state = BidirectionalProjectionState::Running;
                    journal.state = BidirectionalRunState::Running;
                    Ok(())
                })?;
                let projection = planned_projections(&plan)?
                    .get(index)
                    .map(|entry| entry.projection.clone())
                    .ok_or_else(|| {
                        invalid_data(tr(
                            "Aufgeschobene Projektion fehlt im Plan",
                            "Deferred projection is missing from the plan",
                        ))
                    })?;
                if matches!(projection, BidirectionalProjectionKind::TypeSwap { .. }) {
                    execute_local_type_swap_projection(
                        &store,
                        index,
                        expires_at,
                        LocalEndpointPair {
                            staging_guard: &staging,
                            left_vfs: left_vfs.as_ref(),
                            left_root: &left_root,
                            right_vfs: right_vfs.as_ref(),
                            right_root: &right_root,
                        },
                    )?;
                    continue;
                }
                let allowed = BTreeSet::from([index]);
                let (prepared, ordinals, deferred) =
                    prepare_projection_runs(&plan, &context, Some(&allowed), false)?;
                if ordinals != vec![index] || !deferred.is_empty() || prepared.len() != 1 {
                    return Err(invalid_data(tr(
                        "Aufgeschobene Einwegprojektion wurde nicht eindeutig vorbereitet",
                        "Could not prepare exactly one deferred one-way projection",
                    )));
                }
                let mut prepared = prepared.into_iter().next().ok_or_else(|| {
                    invalid_data(tr(
                        "Aufgeschobene Löschprojektion fehlt",
                        "Deferred deletion projection is missing",
                    ))
                })?;
                // Frische Untervorbereitung ist kein neues Bestätigungsrecht.
                prepared.limit_confirmation_deadline(expires_at)?;
                check_bidirectional_confirmation_deadline(expires_at)?;
                let phrase = prepared.preview().confirmation_phrase.clone();
                let result_index = stats.len();
                stats.push(
                    prepared
                        .confirm(&phrase, backup_confirmed)?
                        .execute(cancel, on_progress)?,
                );
                let result = &stats[result_index];
                if result.cancelled {
                    return Err(cancelled_projection_error(
                        tr(
                            "Bidirektionale Löschprojektion wurde abgebrochen",
                            "Bidirectional deletion projection was canceled",
                        ),
                        result,
                    ));
                }
                store.update_run_journal(|journal| {
                    let projection = journal.projections.get_mut(index).ok_or_else(|| {
                        invalid_data(tr(
                            "Aufgeschobene Journalprojektion fehlt",
                            "Deferred journal projection is missing",
                        ))
                    })?;
                    if projection.state != BidirectionalProjectionState::Running {
                        return Err(invalid_data(tr(
                            "Aufgeschobene Projektion verlor ihren Laufzustand",
                            "Deferred projection lost its running state",
                        )));
                    }
                    projection.state = BidirectionalProjectionState::Committed;
                    projection.quarantine = result.quarantine.clone();
                    Ok(())
                })?;
            }
        }

        let (first_left, first_right) = guarded_local_snapshots(
            left_vfs.as_ref(),
            &left_root,
            right_vfs.as_ref(),
            &right_root,
            &staging,
        )?;
        let (second_left, second_right) = guarded_local_snapshots(
            left_vfs.as_ref(),
            &left_root,
            right_vfs.as_ref(),
            &right_root,
            &staging,
        )?;
        if first_left != second_left
            || first_right != second_right
            || !snapshots_equal_except_skipped(&second_left, &second_right, &plan)
        {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                if is_en() {
                    format!(
                        "The two final checks did not find stable, identical trees: {}",
                        first_semantic_mismatch(&second_left, &second_right)
                    )
                } else {
                    format!(
                        "Finale Doppelprüfung ergab keine zwei stabil identischen Bäume: {}",
                        first_semantic_mismatch(&second_left, &second_right)
                    )
                },
            ));
        }

        let generation = if commit_required {
            if store.load()? != baseline {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    tr(
                        "Baseline änderte sich während der Ausführung",
                        "Baseline changed during execution",
                    ),
                ));
            }
            let next = match &baseline {
                Some(previous) => previous.advance_from_resolved_snapshots(
                    left_binding,
                    right_binding,
                    &second_left,
                    &second_right,
                    &plan,
                )?,
                None => baseline_from_resolved_snapshots(
                    pair_id,
                    left_binding,
                    right_binding,
                    &second_left,
                    &second_right,
                    &plan,
                )?,
            };
            let generation = next.generation;
            if journal_required {
                store.update_run_journal(|journal| {
                    if journal.projections.iter().any(|projection| {
                        projection.state != BidirectionalProjectionState::Committed
                    }) {
                        return Err(invalid_data(tr(
                            "Folgebaseline darf erst nach allen Projektionen gebunden werden",
                            "The next baseline can only be bound after all projections",
                        )));
                    }
                    journal.state = BidirectionalRunState::Running;
                    journal.committed_baseline_digest = Some(next.body_digest);
                    Ok(())
                })?;
            }
            staging.check(false, false)?;
            store.save(&next)?;
            if journal_required {
                store.update_run_journal(|journal| {
                    journal.state = BidirectionalRunState::BaselineCommitted;
                    Ok(())
                })?;
            }
            generation
        } else {
            let unchanged = baseline.as_ref().ok_or_else(|| {
                invalid_data(tr(
                    "No-op-Lauf besitzt keine Baseline",
                    "The run has no changes and no baseline",
                ))
            })?;
            if journal_required {
                staging.check(false, false)?;
                if store.load()?.as_ref() != Some(unchanged) {
                    return Err(crate::real_mode::plan_drift(tr(
                        "Baseline änderte sich vor dem mutationslosen Queueabschluss",
                        "Baseline changed before the queue could complete without changes",
                    )));
                }
                store.sync_baseline(unchanged).map_err(|error| {
                    bidirectional_effect_error(error, &[&store.path, &store.run_journal_path()])
                })?;
                staging.check(false, false)?;
                store.update_run_journal(|journal| {
                    if journal.projections.iter().any(|projection| {
                        projection.state != BidirectionalProjectionState::Committed
                    }) {
                        return Err(invalid_data(tr(
                            "No-op-Abschluss besitzt offene Projektionen",
                            "A run with no changes still has open projections",
                        )));
                    }
                    journal.committed_baseline_digest = Some(unchanged.body_digest);
                    journal.state = BidirectionalRunState::BaselineCommitted;
                    Ok(())
                })?;
            }
            unchanged.generation
        };
        Ok((generation, commit_required))
    }
}

#[derive(Clone, Copy)]
struct LocalEndpointPair<'a> {
    staging_guard: &'a crate::real_mode::RunStagingBinding,
    left_vfs: &'a dyn Vfs,
    left_root: &'a Path,
    right_vfs: &'a dyn Vfs,
    right_root: &'a Path,
}

fn execute_local_type_swap_projection(
    store: &BaselineStore,
    ordinal: usize,
    expires_at: std::time::SystemTime,
    endpoints: LocalEndpointPair<'_>,
) -> io::Result<()> {
    check_bidirectional_confirmation_deadline(expires_at)?;
    let LocalEndpointPair {
        staging_guard,
        left_vfs,
        left_root,
        right_vfs,
        right_root,
    } = endpoints;
    let journal = store.load_run_journal()?.ok_or_else(|| {
        invalid_data(tr(
            "Typwechsel besitzt kein Laufjournal",
            "Type change has no run journal",
        ))
    })?;
    let projection = journal.projections.get(ordinal).ok_or_else(|| {
        invalid_data(tr(
            "Typwechselprojektion fehlt",
            "Type change projection is missing",
        ))
    })?;
    let BidirectionalProjectionKind::TypeSwap {
        path,
        staging_path,
        direction,
    } = &projection.projection
    else {
        return Err(invalid_data(tr(
            "Aufgeschobene Projektion ist kein Typwechsel",
            "Deferred projection is not a type change",
        )));
    };
    if projection.state != BidirectionalProjectionState::Running || journal.type_swap_step.is_some()
    {
        return Err(invalid_data(tr(
            "Typwechselprojektion besitzt vor dem Austausch falschen Journalzustand",
            "Type change projection is in the wrong journal state before the exchange",
        )));
    }
    let (_, target_side) = direction_sides(*direction);
    let (vfs, root) = match target_side {
        EndpointSide::Left => (left_vfs, left_root),
        EndpointSide::Right => (right_vfs, right_root),
    };
    let (current_left, current_right) =
        guarded_local_snapshots(left_vfs, left_root, right_vfs, right_root, staging_guard)?;
    if !snapshots_match_projection_prefix(&journal, &current_left, &current_right, ordinal)? {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            tr(
                "Typwechsel-Ausgangszustand driftete vor dem atomaren Austausch",
                "Initial state for the type change drifted before the atomic exchange",
            ),
        ));
    }
    let (expected_left, expected_right) = expected_maps_after_prefix(&journal, ordinal)?;
    let previous = match target_side {
        EndpointSide::Left => expected_left.get(path),
        EndpointSide::Right => expected_right.get(path),
    }
    .ok_or_else(|| {
        invalid_data(tr(
            "Typwechsel-Vorzustand fehlt",
            "The state before the type change is missing",
        ))
    })?;

    let relative = path.to_path_buf()?;
    let staging_relative = staging_path.to_path_buf()?;
    if relative.parent() != staging_relative.parent() {
        return Err(invalid_data(tr(
            "Typwechsel-Stagingpfad liegt nicht neben dem Original",
            "Staging path for the type change is not beside the original",
        )));
    }
    let original = root.join(&relative);
    let staging = root.join(&staging_relative);
    let target_parent = root.parent().ok_or_else(|| {
        invalid_input(tr(
            "Typwechsel-Root besitzt keinen Elternordner",
            "Root for the type change has no parent folder",
        ))
    })?;
    let quarantine_parent = if crate::real_mode::is_home_root(root)? {
        root
    } else {
        target_parent
    };
    let base = quarantine_parent.join(".doppeldecker-quarantine");
    check_bidirectional_confirmation_deadline(expires_at)?;
    crate::real_mode::ensure_quarantine_root(vfs, quarantine_parent, &base)?;
    if quarantine_parent == root {
        crate::real_mode::protect_internal_quarantine(vfs, &base)?;
    }
    let run_root = match projection.quarantine.as_deref() {
        Some(path) => PathBuf::from(path),
        None => crate::real_mode::reserve_quarantine_run_name(vfs, &base)?,
    };
    #[cfg(windows)]
    let exchange = windows_exchange::Exchange::prepare(vfs, &original, &staging)?;
    store.update_run_journal(|journal| {
        let projection = journal.projections.get_mut(ordinal).ok_or_else(|| {
            invalid_data(tr(
                "Typwechselprojektion fehlt",
                "Type change projection is missing",
            ))
        })?;
        if projection.state != BidirectionalProjectionState::Running
            || journal.type_swap_step.is_some()
        {
            return Err(invalid_data(tr(
                "Typwechseljournal änderte sich vor dem Intent-Commit",
                "Type change journal changed before the intent was committed",
            )));
        }
        projection.quarantine = Some(run_root.to_string_lossy().into_owned());
        journal.type_swap_step = Some(BidirectionalTypeSwapStep {
            #[cfg(windows)]
            exchange: Some(exchange.clone()),
            #[cfg(all(test, not(windows)))]
            exchange: None,
            ordinal: ordinal as u64,
            side: target_side,
            path: path.clone(),
            staging_path: staging_path.clone(),
            quarantine_root: run_root.clone(),
            phase: BidirectionalTypeSwapPhase::Exchange,
        });
        Ok(())
    })?;
    let _quarantine_lease = ensure_type_swap_quarantine_started(vfs, &run_root, root)?;

    staging_guard.check(false, false)?;
    // Bis zum ersten Datentausch bleibt die alte Frist maßgeblich. Danach wird
    // derselbe bereits begonnene Typwechsel mit seinen Wiederanlaufbelegen abgeschlossen.
    check_bidirectional_confirmation_deadline(expires_at)?;
    #[cfg(not(target_os = "windows"))]
    vfs.rename_exchange(&original, &staging)
        .map_err(|error| bidirectional_effect_error(error, &[&original, &staging]))?;
    #[cfg(target_os = "windows")]
    exchange.run(vfs, &original, &staging, 0, 3, || {
        staging_guard.check(false, false)
    })?;
    sync_rollback_parents(vfs, &original, &staging)?;
    store.update_run_journal(|journal| {
        let step = journal.type_swap_step.as_mut().ok_or_else(|| {
            invalid_data(tr(
                "Typwechsel-Intent verschwand",
                "Type change intent disappeared",
            ))
        })?;
        if step.ordinal as usize != ordinal {
            return Err(invalid_data(tr(
                "Typwechsel-Intent gehört zu anderer Projektion",
                "Type change intent belongs to another projection",
            )));
        }
        #[cfg(any(windows, test))]
        {
            step.exchange = None;
        }
        step.phase = BidirectionalTypeSwapPhase::QuarantinePrevious;
        Ok(())
    })?;

    let backup = run_root.join(&relative);
    if vfs.exists(&backup) {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            tr(
                "Typwechsel-Quarantänepfad existiert bereits",
                "Quarantine path for the type change already exists",
            ),
        ));
    }
    if let Some(parent) = backup.parent() {
        vfs.create_dir_all(parent)?;
    }
    crate::quarantine::bind_quarantine_run_identity(vfs, &run_root)?;
    crate::quarantine::record_quarantine_intent_for_source(
        vfs,
        &run_root,
        &relative,
        &staging,
        previous.kind == SnapshotEntryKind::Directory,
        crate::quarantine::QuarantineReason::Replaced,
    )?;
    staging_guard.check(false, false)?;
    vfs.rename_noreplace(&staging, &backup)?;
    sync_rollback_parents(vfs, &staging, &backup)?;

    let (final_left, final_right) =
        guarded_local_snapshots(left_vfs, left_root, right_vfs, right_root, staging_guard)?;
    let latest = store.load_run_journal()?.ok_or_else(|| {
        invalid_data(tr(
            "Typwechseljournal verschwand",
            "Type change journal disappeared",
        ))
    })?;
    if !snapshots_match_projection_prefix(&latest, &final_left, &final_right, ordinal + 1)? {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            tr(
                "Typwechsel-Nachzustand entspricht nicht dem gebundenen Gewinner-Unterbaum",
                "The result of the type change does not match the selected subtree",
            ),
        ));
    }
    crate::quarantine::complete_quarantine_run(vfs, &run_root)?;
    store.update_run_journal(|journal| {
        let step = journal.type_swap_step.as_ref().ok_or_else(|| {
            invalid_data(tr(
                "Typwechsel-Intent fehlt beim Commit",
                "Type change intent is missing at commit",
            ))
        })?;
        if step.ordinal as usize != ordinal
            || step.phase != BidirectionalTypeSwapPhase::QuarantinePrevious
        {
            return Err(invalid_data(tr(
                "Typwechsel-Intent besitzt falsche Commitphase",
                "Type change intent is in the wrong commit phase",
            )));
        }
        journal.type_swap_step = None;
        let projection = journal.projections.get_mut(ordinal).ok_or_else(|| {
            invalid_data(tr(
                "Typwechselprojektion fehlt beim Commit",
                "Type change projection is missing at commit",
            ))
        })?;
        projection.state = BidirectionalProjectionState::Committed;
        projection.quarantine = Some(run_root.to_string_lossy().into_owned());
        Ok(())
    })
}

fn ensure_type_swap_quarantine_started(
    vfs: &dyn Vfs,
    run_root: &Path,
    target_root: &Path,
) -> io::Result<crate::quarantine::QuarantineLease> {
    let base = run_root.parent().ok_or_else(|| {
        invalid_data(tr(
            "Typwechsel-Quarantäne besitzt keinen Basisordner",
            "Quarantine for the type change has no base folder",
        ))
    })?;
    let run_id = run_root
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            invalid_data(tr(
                "Typwechsel-Quarantäne besitzt keine Lauf-ID",
                "Quarantine for the type change has no run ID",
            ))
        })?;
    match crate::quarantine::list_quarantine_entries_for_target(
        vfs,
        base,
        run_id,
        &None,
        Some(target_root),
    ) {
        Ok(_) => crate::quarantine::lease_quarantine_run(vfs, run_root, target_root),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            crate::quarantine::start_quarantine_run(vfs, run_root, target_root)
        }
        Err(error) => Err(error),
    }
}

impl LocalBidirectionalRollback {
    pub fn execute(self, cancel: &crate::Cancel) -> io::Result<LocalBidirectionalRollbackStats> {
        let LocalBidirectionalRollback {
            staging,
            left_root,
            right_root,
            left_vfs,
            right_vfs,
            store,
            mut journal,
        } = self;
        staging.check(false, false)?;
        if store.load_run_journal()? != Some(journal.clone()) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                tr(
                    "Rollback-Journal änderte sich nach der Permit-Ausgabe",
                    "Rollback journal changed after the permit was issued",
                ),
            ));
        }
        let committed = journal
            .projections
            .iter()
            .take_while(|projection| projection.state == BidirectionalProjectionState::Committed)
            .count();
        let mut required_quarantines = journal
            .projections
            .iter()
            .take(committed)
            .filter_map(|projection| {
                projection.quarantine.as_ref().map(|run| {
                    (
                        projection_target_side(&projection.projection),
                        PathBuf::from(run),
                    )
                })
            })
            .chain(
                journal
                    .rollback_quarantines
                    .iter()
                    .map(|quarantine| (quarantine.side, quarantine.run_root.clone())),
            )
            .collect::<Vec<_>>();
        required_quarantines.sort_by(|left, right| {
            endpoint_side_order(left.0)
                .cmp(&endpoint_side_order(right.0))
                .then_with(|| left.1.cmp(&right.1))
        });
        required_quarantines.dedup();
        let mut quarantine_leases = Vec::with_capacity(required_quarantines.len());
        for (side, run_root) in required_quarantines {
            let (vfs, root) = match side {
                EndpointSide::Left => (left_vfs.as_ref(), &left_root),
                EndpointSide::Right => (right_vfs.as_ref(), &right_root),
            };
            let lease = crate::quarantine::lease_quarantine_run(vfs, &run_root, root)?;
            quarantine_leases.push(HeldRollbackQuarantine {
                side,
                run_root,
                lease,
            });
        }
        let mut rolled_back = 0_u64;
        for index in (0..committed).rev() {
            if cancel.is_cancelled() {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    tr(
                        "Bidirektionaler Rollback wurde abgebrochen",
                        "Bidirectional rollback was canceled",
                    ),
                ));
            }
            let units = projection_rollback_units(&journal, index)?;
            rollback_projection_units(
                &store,
                &mut journal,
                index,
                &units,
                LocalEndpointPair {
                    staging_guard: &staging,
                    left_vfs: left_vfs.as_ref(),
                    left_root: &left_root,
                    right_vfs: right_vfs.as_ref(),
                    right_root: &right_root,
                },
                &mut quarantine_leases,
            )?;
            rolled_back += 1;
        }

        let (first_left, first_right) = guarded_local_snapshots(
            left_vfs.as_ref(),
            &left_root,
            right_vfs.as_ref(),
            &right_root,
            &staging,
        )?;
        let (second_left, second_right) = guarded_local_snapshots(
            left_vfs.as_ref(),
            &left_root,
            right_vfs.as_ref(),
            &right_root,
            &staging,
        )?;
        if first_left != second_left
            || first_right != second_right
            || !snapshots_match_projection_prefix(&journal, &second_left, &second_right, 0)?
            || store.load()?.map(|value| value.body_digest) != journal.baseline_digest
        {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                tr(
                    "Rollback-Abschluss entspricht nicht den stabilen Ausgangsbäumen",
                    "Completed rollback does not match the stable original trees",
                ),
            ));
        }
        for quarantine in &journal.rollback_quarantines {
            let vfs = match quarantine.side {
                EndpointSide::Left => left_vfs.as_ref(),
                EndpointSide::Right => right_vfs.as_ref(),
            };
            crate::quarantine::complete_quarantine_run(vfs, &quarantine.run_root)?;
        }
        let quarantine_paths = journal
            .rollback_quarantines
            .iter()
            .map(|item| item.run_root.to_string_lossy().into_owned())
            .collect();
        // Die Bäume sind bereits vollständig zurückgesetzt. Das Journal darf nun
        // trotzdem noch nicht verschwinden: Erst sein eigener atomarer Commit
        // beweist einem neu gestarteten Prozess, dass ausschließlich der
        // mutationslose Queue-/Journalabschluss offen ist.
        staging.check(false, false)?;
        store.update_run_journal(|persisted| {
            if *persisted != journal {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    tr(
                        "Rollback-Journal änderte sich vor dem Abschlusscommit",
                        "Rollback journal changed before the final commit",
                    ),
                ));
            }
            persisted.state = BidirectionalRunState::RollbackCommitted;
            Ok(())
        })?;
        Ok(LocalBidirectionalRollbackStats {
            projections_rolled_back: rolled_back,
            rollback_quarantines: quarantine_paths,
        })
    }
}

struct HeldRollbackQuarantine {
    side: EndpointSide,
    run_root: PathBuf,
    lease: crate::quarantine::QuarantineLease,
}

fn endpoint_side_order(side: EndpointSide) -> u8 {
    match side {
        EndpointSide::Left => 0,
        EndpointSide::Right => 1,
    }
}

fn projection_target_side(projection: &BidirectionalProjectionKind) -> EndpointSide {
    match projection {
        BidirectionalProjectionKind::ConflictCopy { target_side, .. } => *target_side,
        BidirectionalProjectionKind::Copy { direction, .. }
        | BidirectionalProjectionKind::TypeSwap { direction, .. }
        | BidirectionalProjectionKind::Delete { direction, .. } => direction_sides(*direction).1,
    }
}

fn held_rollback_quarantine<'lease>(
    leases: &'lease [HeldRollbackQuarantine],
    side: EndpointSide,
    run_root: &Path,
) -> io::Result<&'lease crate::quarantine::QuarantineLease> {
    leases
        .iter()
        .find(|held| held.side == side && held.run_root == run_root)
        .map(|held| &held.lease)
        .ok_or_else(|| {
            invalid_data(tr(
                "Rollback besitzt keine vorab gehaltene Quarantäne-Lease",
                "Rollback has no previously acquired quarantine lease",
            ))
        })
}

#[derive(Clone)]
struct ProjectionDelta {
    side: EndpointSide,
    path: BinaryRelativePath,
    before: Option<SnapshotEntry>,
    after: Option<SnapshotEntry>,
}

fn projection_deltas(
    journal: &BidirectionalRunJournal,
    ordinal: usize,
) -> io::Result<Vec<ProjectionDelta>> {
    let (mut before_left, _) = normalized_journal_snapshot_view(&journal.left_snapshot);
    let (mut before_right, _) = normalized_journal_snapshot_view(&journal.right_snapshot);
    for projection in journal.projections.iter().take(ordinal) {
        apply_projection_state(&projection.projection, &mut before_left, &mut before_right)?;
    }
    let mut after_left = before_left.clone();
    let mut after_right = before_right.clone();
    let projection = journal.projections.get(ordinal).ok_or_else(|| {
        invalid_data(tr(
            "Rollback-Projektion fehlt",
            "Rollback projection is missing",
        ))
    })?;
    apply_projection_state(&projection.projection, &mut after_left, &mut after_right)?;
    let target_side = match projection.projection {
        BidirectionalProjectionKind::ConflictCopy { target_side, .. } => target_side,
        BidirectionalProjectionKind::Copy { direction, .. }
        | BidirectionalProjectionKind::Delete { direction, .. }
        | BidirectionalProjectionKind::TypeSwap { direction, .. } => match direction {
            SyncDirection::LeftToRight => EndpointSide::Right,
            SyncDirection::RightToLeft => EndpointSide::Left,
        },
    };
    let (before, after) = match target_side {
        EndpointSide::Left => (&before_left, &after_left),
        EndpointSide::Right => (&before_right, &after_right),
    };
    let paths: BTreeSet<_> = before.keys().chain(after.keys()).cloned().collect();
    Ok(paths
        .into_iter()
        .filter_map(|path| {
            let old = before.get(&path).cloned();
            let new = after.get(&path).cloned();
            let unchanged = match (&old, &new) {
                (Some(old), Some(new)) => old.semantically_equal(new),
                (None, None) => true,
                _ => false,
            };
            (!unchanged).then_some(ProjectionDelta {
                side: target_side,
                path,
                before: old,
                after: new,
            })
        })
        .collect())
}

fn projection_rollback_units(
    journal: &BidirectionalRunJournal,
    ordinal: usize,
) -> io::Result<Vec<ProjectionDelta>> {
    if let Some(BidirectionalProjectionKind::TypeSwap { path, .. }) = journal
        .projections
        .get(ordinal)
        .map(|projection| &projection.projection)
    {
        let delta = projection_deltas(journal, ordinal)?
            .into_iter()
            .find(|delta| &delta.path == path)
            .ok_or_else(|| {
                invalid_data(tr(
                    "Typwechsel-Rollback besitzt keine Originalwirkung",
                    "Rollback of the type change has no original effect to undo",
                ))
            })?;
        return Ok(vec![delta]);
    }
    let mut deltas = projection_deltas(journal, ordinal)?;
    deltas.sort_by(|left, right| {
        left.path
            .0
            .len()
            .cmp(&right.path.0.len())
            .then_with(|| left.path.cmp(&right.path))
    });
    let mut absorbing = Vec::new();
    let mut units = Vec::new();
    for delta in deltas {
        if absorbing
            .iter()
            .any(|root| binary_path_contains(root, &delta.path))
        {
            continue;
        }
        if delta.before.is_none()
            || delta.after.is_none()
            || delta
                .before
                .as_ref()
                .zip(delta.after.as_ref())
                .is_some_and(|(before, after)| before.kind != after.kind)
        {
            absorbing.push(delta.path.clone());
        }
        units.push(delta);
    }
    units.sort_by(|left, right| {
        right
            .path
            .0
            .len()
            .cmp(&left.path.0.len())
            .then_with(|| left.path.cmp(&right.path))
    });
    if units.is_empty() {
        return Err(invalid_data(tr(
            "Rollback-Projektion besitzt keine Wirkungseinheit",
            "Rollback projection has no unit of work",
        )));
    }
    Ok(units)
}

fn rollback_projection_units(
    store: &BaselineStore,
    journal: &mut BidirectionalRunJournal,
    ordinal: usize,
    units: &[ProjectionDelta],
    endpoints: LocalEndpointPair<'_>,
    quarantine_leases: &mut Vec<HeldRollbackQuarantine>,
) -> io::Result<()> {
    let LocalEndpointPair {
        staging_guard,
        left_vfs,
        left_root,
        right_vfs,
        right_root,
    } = endpoints;
    staging_guard.check(false, false)?;
    let side = units
        .first()
        .ok_or_else(|| {
            invalid_data(tr(
                "Rollback-Projektion besitzt keine Einheiten",
                "Rollback projection has no units",
            ))
        })?
        .side;
    if units.iter().any(|unit| unit.side != side) {
        return Err(invalid_data(tr(
            "Rollback-Projektion mischt Zielseiten",
            "Rollback projection mixes target sides",
        )));
    }
    let (vfs, root) = match side {
        EndpointSide::Left => (left_vfs, left_root),
        EndpointSide::Right => (right_vfs, right_root),
    };
    let parent = root.parent().ok_or_else(|| {
        invalid_input(tr(
            "Rollback-Ziel besitzt keinen Elternordner",
            "Rollback target has no parent folder",
        ))
    })?;
    loop {
        if journal.rollback_step.is_none() {
            journal.rollback_step = Some(rollback_step_for_unit(ordinal, 0, &units[0])?);
            journal.refresh_digest()?;
            store.save_run_journal(journal)?;
        }
        let step = journal.rollback_step.clone().ok_or_else(|| {
            invalid_data(tr("Rollback-Schritt fehlt", "Rollback step is missing"))
        })?;
        let unit_index = step.unit_index as usize;
        let delta = units.get(unit_index).ok_or_else(|| {
            invalid_data(tr(
                "Rollback-Einheitenindex ist ungültig",
                "Rollback unit index is invalid",
            ))
        })?;
        if step.ordinal as usize != ordinal || step.side != side || step.path != delta.path {
            return Err(invalid_data(tr(
                "Offener Rollback-Schritt gehört nicht zur nächsten Unterbaumeinheit",
                "Open rollback step does not belong to the next subtree unit",
            )));
        }
        let (current_left, current_right) =
            guarded_local_snapshots(left_vfs, left_root, right_vfs, right_root, staging_guard)?;
        let matches_before = snapshots_match_rollback_units(
            journal,
            &current_left,
            &current_right,
            ordinal,
            unit_index,
        )?;
        let matches_restore_gap = step.phase == BidirectionalRollbackPhase::RestorePrevious
            && delta.before.is_some()
            && snapshots_match_rollback_without_unit(
                journal,
                &current_left,
                &current_right,
                ordinal,
                unit_index,
                side,
                &delta.path,
            )?;
        let matches_type_intermediate = type_mismatch_delta(delta)
            && match step.phase {
                BidirectionalRollbackPhase::RestoreTypePreviousToStaging => {
                    snapshots_match_type_rollback_intermediate(
                        journal,
                        &current_left,
                        &current_right,
                        ordinal,
                        false,
                    )?
                }
                BidirectionalRollbackPhase::ExchangeTypeNames => {
                    snapshots_match_type_rollback_intermediate(
                        journal,
                        &current_left,
                        &current_right,
                        ordinal,
                        false,
                    )? || snapshots_match_type_rollback_intermediate(
                        journal,
                        &current_left,
                        &current_right,
                        ordinal,
                        true,
                    )?
                }
                BidirectionalRollbackPhase::QuarantineCurrent => {
                    snapshots_match_type_rollback_intermediate(
                        journal,
                        &current_left,
                        &current_right,
                        ordinal,
                        true,
                    )?
                }
                BidirectionalRollbackPhase::RestorePrevious => false,
            };
        if !matches_before && !matches_restore_gap && !matches_type_intermediate {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                tr(
                    "Rollback-Unterbaum driftete vor der nächsten Einheit",
                    "Rollback subtree changed before the next unit",
                ),
            ));
        }

        staging_guard.check(false, false)?;
        if type_mismatch_delta(delta) {
            rollback_type_swap_unit(
                store,
                journal,
                (ordinal, unit_index),
                delta,
                vfs,
                root,
                quarantine_leases,
                staging_guard,
            )?;
        } else if metadata_only_delta(delta) {
            restore_portable_mode(vfs, &root.join(delta.path.to_path_buf()?), delta)?;
        } else {
            if step.phase == BidirectionalRollbackPhase::QuarantineCurrent {
                let after = delta.after.as_ref().ok_or_else(|| {
                    invalid_data(tr(
                        "Rollback-Nachzustand fehlt",
                        "The state after the rollback is missing",
                    ))
                })?;
                let run_root = ensure_rollback_quarantine(
                    store,
                    journal,
                    side,
                    vfs,
                    parent,
                    root,
                    quarantine_leases,
                )?;
                let (expected_left, expected_right) =
                    expected_maps_after_rollback_units(journal, ordinal, unit_index)?;
                let expected_subtree = match side {
                    EndpointSide::Left => &expected_left,
                    EndpointSide::Right => &expected_right,
                };
                ensure_current_quarantined(
                    vfs,
                    root,
                    &run_root,
                    &delta.path,
                    after,
                    delta.before.as_ref(),
                    expected_subtree,
                )?;
                journal
                    .rollback_step
                    .as_mut()
                    .ok_or_else(|| {
                        invalid_data(tr(
                            "Rollback-Schritt verschwand",
                            "Rollback step disappeared",
                        ))
                    })?
                    .phase = BidirectionalRollbackPhase::RestorePrevious;
                journal.refresh_digest()?;
                store.save_run_journal(journal)?;
            }

            staging_guard.check(false, false)?;
            if let Some(before) = &delta.before {
                ensure_previous_restored(
                    vfs,
                    root,
                    side,
                    &delta.path,
                    before,
                    &journal.projections[ordinal],
                    quarantine_leases,
                )?;
            } else if vfs.exists(&root.join(delta.path.to_path_buf()?)) {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    tr(
                        "Additives Rollback-Ziel entstand vor dem Abschluss erneut",
                        "An added path reappeared during rollback before completion",
                    ),
                ));
            }
        }

        let (after_left, after_right) =
            guarded_local_snapshots(left_vfs, left_root, right_vfs, right_root, staging_guard)?;
        if !snapshots_match_rollback_units(
            journal,
            &after_left,
            &after_right,
            ordinal,
            unit_index + 1,
        )? {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                tr(
                    "Rollback-Einheit erreichte nicht den gebundenen Vorzustand",
                    "The rollback unit did not restore the expected previous state",
                ),
            ));
        }
        if unit_index + 1 == units.len() {
            journal.rollback_step = None;
            journal.projections[ordinal].state = BidirectionalProjectionState::Prepared;
            journal.refresh_digest()?;
            return store.save_run_journal(journal);
        }
        journal.rollback_step = Some(rollback_step_for_unit(
            ordinal,
            unit_index + 1,
            &units[unit_index + 1],
        )?);
        journal.refresh_digest()?;
        store.save_run_journal(journal)?;
    }
}

#[allow(clippy::too_many_arguments)]
fn rollback_type_swap_unit(
    store: &BaselineStore,
    journal: &mut BidirectionalRunJournal,
    position: (usize, usize),
    delta: &ProjectionDelta,
    vfs: &dyn Vfs,
    root: &Path,
    quarantine_leases: &[HeldRollbackQuarantine],
    staging_guard: &crate::real_mode::RunStagingBinding,
) -> io::Result<()> {
    // Typwechsel bilden genau eine Rollbackeinheit. Projektion und Einheit gehören
    // deshalb als gemeinsame Position zusammen und werden unten getrennt geprüft.
    let (ordinal, unit_index) = position;
    let projection = journal.projections.get(ordinal).ok_or_else(|| {
        invalid_data(tr(
            "Typwechsel-Rollbackprojektion fehlt",
            "Rollback projection for the type change is missing",
        ))
    })?;
    let BidirectionalProjectionKind::TypeSwap {
        path, staging_path, ..
    } = &projection.projection
    else {
        return Err(invalid_data(tr(
            "Typunterschied stammt nicht aus einer Typwechselprojektion",
            "Type difference does not come from a type change projection",
        )));
    };
    if path != &delta.path || unit_index != 0 {
        return Err(invalid_data(tr(
            "Typwechsel-Rollbackeinheit ist nicht eindeutig",
            "Rollback unit for the type change is ambiguous",
        )));
    }
    let before = delta.before.as_ref().ok_or_else(|| {
        invalid_data(tr(
            "Typwechsel-Rollback besitzt keinen Vorzustand",
            "Rollback of the type change has no recorded previous state",
        ))
    })?;
    delta.after.as_ref().ok_or_else(|| {
        invalid_data(tr(
            "Typwechsel-Rollback besitzt keinen Nachzustand",
            "Rollback of the type change has no recorded resulting state",
        ))
    })?;
    let relative = path.to_path_buf()?;
    let staging_relative = staging_path.to_path_buf()?;
    let original = root.join(&relative);
    let staging = root.join(&staging_relative);

    let phase = journal
        .rollback_step
        .as_ref()
        .ok_or_else(|| {
            invalid_data(tr(
                "Typwechsel-Rollbackschritt fehlt",
                "Rollback step for the type change is missing",
            ))
        })?
        .phase;
    if phase == BidirectionalRollbackPhase::RestoreTypePreviousToStaging {
        let (before_maps, _) = type_swap_before_after_maps(journal, ordinal, delta.side)?;
        staging_guard.check(false, false)?;
        restore_type_previous_to_staging(
            vfs,
            root,
            delta.side,
            projection,
            before,
            &before_maps,
            quarantine_leases,
        )?;
        journal
            .rollback_step
            .as_mut()
            .ok_or_else(|| {
                invalid_data(tr(
                    "Typwechsel-Rollbackschritt verschwand",
                    "Rollback step for the type change disappeared",
                ))
            })?
            .phase = BidirectionalRollbackPhase::ExchangeTypeNames;
        journal.refresh_digest()?;
        store.save_run_journal(journal)?;
    }

    if journal
        .rollback_step
        .as_ref()
        .is_some_and(|step| step.phase == BidirectionalRollbackPhase::ExchangeTypeNames)
    {
        staging_guard.check(false, false)?;
        #[cfg(not(target_os = "windows"))]
        vfs.rename_exchange(&original, &staging)
            .map_err(|error| bidirectional_effect_error(error, &[&original, &staging]))?;
        #[cfg(target_os = "windows")]
        {
            let exchange = windows_exchange::Exchange::prepare(vfs, &original, &staging)?;
            journal
                .rollback_step
                .as_mut()
                .expect("checked rollback")
                .exchange = Some(exchange.clone());
            journal.refresh_digest()?;
            store.save_run_journal(journal)?;
            exchange.run(vfs, &original, &staging, 0, 3, || {
                staging_guard.check(false, false)
            })?;
            journal
                .rollback_step
                .as_mut()
                .expect("checked rollback")
                .exchange = None;
        }
        sync_rollback_parents(vfs, &original, &staging)?;
        journal
            .rollback_step
            .as_mut()
            .ok_or_else(|| {
                invalid_data(tr(
                    "Typwechsel-Rollbackschritt verschwand",
                    "Rollback step for the type change disappeared",
                ))
            })?
            .phase = BidirectionalRollbackPhase::RestorePrevious;
        journal.refresh_digest()?;
        store.save_run_journal(journal)?;
    }
    if journal
        .rollback_step
        .as_ref()
        .is_none_or(|step| step.phase != BidirectionalRollbackPhase::RestorePrevious)
    {
        return Err(invalid_data(tr(
            "Typwechsel-Rollback erreichte keine abgeschlossene Rücktauschphase",
            "Rollback of the type change did not complete the reverse exchange",
        )));
    }
    Ok(())
}

fn rollback_step_for_unit(
    ordinal: usize,
    unit_index: usize,
    delta: &ProjectionDelta,
) -> io::Result<BidirectionalRollbackStep> {
    if delta.before.is_none() && delta.after.is_none() {
        return Err(invalid_data(tr(
            "Rollback-Einheit besitzt keine Wirkung",
            "Rollback unit has no effect",
        )));
    }
    Ok(BidirectionalRollbackStep {
        #[cfg(any(windows, test))]
        exchange: None,
        ordinal: ordinal as u64,
        unit_index: unit_index as u64,
        side: delta.side,
        path: delta.path.clone(),
        phase: if type_mismatch_delta(delta) {
            BidirectionalRollbackPhase::RestoreTypePreviousToStaging
        } else if delta.after.is_some() && !metadata_only_delta(delta) {
            BidirectionalRollbackPhase::QuarantineCurrent
        } else {
            BidirectionalRollbackPhase::RestorePrevious
        },
    })
}

fn type_mismatch_delta(delta: &ProjectionDelta) -> bool {
    delta
        .before
        .as_ref()
        .zip(delta.after.as_ref())
        .is_some_and(|(before, after)| before.kind != after.kind)
}

fn metadata_only_delta(delta: &ProjectionDelta) -> bool {
    delta
        .before
        .as_ref()
        .zip(delta.after.as_ref())
        .is_some_and(|(before, after)| {
            before.kind == after.kind
                && before.size == after.size
                && before.content_digest == after.content_digest
                && before.metadata_digest != after.metadata_digest
        })
}

fn restore_portable_mode(vfs: &dyn Vfs, path: &Path, delta: &ProjectionDelta) -> io::Result<()> {
    let before = delta.before.as_ref().ok_or_else(|| {
        invalid_data(tr(
            "Metadaten-Rollback besitzt keinen Vorzustand",
            "Metadata rollback has no previous state",
        ))
    })?;
    let mode = (0_u32..=0o777)
        .find(|mode| portable_metadata_digest(Some(*mode)) == before.metadata_digest)
        .ok_or_else(|| {
            invalid_data(tr(
                "Portabler Modus lässt sich nicht aus dem Digest ableiten",
                "Portable mode cannot be derived from the digest",
            ))
        })?;
    vfs.set_mode(path, mode)
        .map_err(|error| bidirectional_effect_error(error, &[path]))?;
    let result = if before.kind == SnapshotEntryKind::Directory {
        crate::local_fs::accept_windows_dir_sync_gap(vfs.sync_dir(path))
    } else {
        vfs.sync_file(path)
    };
    result.map_err(|error| bidirectional_effect_error(error, &[path]))?;
    let restored = snapshot_local_entry(vfs, path)
        .map_err(|error| bidirectional_effect_error(error, &[path]))?;
    if !restored.semantically_equal(before) {
        return Err(bidirectional_effect_error(
            io::Error::new(
                io::ErrorKind::Interrupted,
                tr(
                    "Portabler Modus entspricht nach Rollback nicht dem Vorzustand",
                    "Portable mode does not match the previous state after rollback",
                ),
            ),
            &[path],
        ));
    }
    Ok(())
}

fn ensure_current_quarantined(
    vfs: &dyn Vfs,
    target_root: &Path,
    run_root: &Path,
    relative: &BinaryRelativePath,
    after: &SnapshotEntry,
    before: Option<&SnapshotEntry>,
    expected_subtree: &BTreeMap<BinaryRelativePath, SnapshotEntry>,
) -> io::Result<()> {
    let relative_path = relative.to_path_buf()?;
    let target = target_root.join(&relative_path);
    let backup = run_root.join(&relative_path);
    match snapshot_local_entry(vfs, &target) {
        Ok(actual) if rollback_entry_matches(&actual, after) => quarantine_rollback_entry(
            vfs,
            target_root,
            run_root,
            relative,
            after,
            expected_subtree,
        ),
        Ok(actual)
            if before.is_some_and(|expected| rollback_entry_matches(&actual, expected))
                && snapshot_local_entry(vfs, &backup)
                    .is_ok_and(|moved| rollback_entry_matches(&moved, after)) =>
        {
            sync_rollback_parents(vfs, &target, &backup)?;
            verify_quarantined_subtree(vfs, &backup, relative, expected_subtree)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let moved = snapshot_local_entry(vfs, &backup)?;
            if rollback_entry_matches(&moved, after) {
                sync_rollback_parents(vfs, &target, &backup)?;
                verify_quarantined_subtree(vfs, &backup, relative, expected_subtree)
            } else {
                Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    tr(
                        "Rollback-Quarantäne enthält nicht den gebundenen Nachzustand",
                        "Rollback quarantine does not contain the expected resulting state",
                    ),
                ))
            }
        }
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::Interrupted,
            tr(
                "Rollback-Ziel entspricht weder Vor- noch Nachzustand",
                "Rollback target matches neither the previous nor the resulting state",
            ),
        )),
        Err(error) => Err(error),
    }
}

fn ensure_previous_restored(
    vfs: &dyn Vfs,
    target_root: &Path,
    side: EndpointSide,
    relative: &BinaryRelativePath,
    before: &SnapshotEntry,
    projection: &BidirectionalProjectionJournal,
    quarantine_leases: &[HeldRollbackQuarantine],
) -> io::Result<()> {
    let relative_path = relative.to_path_buf()?;
    let target = target_root.join(&relative_path);
    match snapshot_local_entry(vfs, &target) {
        Ok(actual) if rollback_entry_matches(&actual, before) => return Ok(()),
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                tr(
                    "Rollback-Wiederherstellungsziel enthält eine fremde Datei",
                    "Rollback restore destination contains an unrelated file",
                ),
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let run_root = projection
        .quarantine
        .as_ref()
        .map(PathBuf::from)
        .ok_or_else(|| {
            invalid_data(tr(
                "Vorheriger Zustand besitzt keine Quarantänebindung",
                "The previous state has no quarantine binding",
            ))
        })?;
    let base = run_root.parent().ok_or_else(|| {
        invalid_data(tr(
            "Vorwärtsquarantäne besitzt keinen Basisordner",
            "Quarantine for the forward run has no base folder",
        ))
    })?;
    let run_id = run_root
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            invalid_data(tr(
                "Vorwärtsquarantäne besitzt keine Lauf-ID",
                "Quarantine for the forward run has no run ID",
            ))
        })?;
    let relative_text = relative_path.to_str().ok_or_else(|| {
        invalid_data(tr(
            "Rollback-Pfad ist nicht verlustfrei UTF-8",
            "Rollback path cannot be represented losslessly in UTF-8",
        ))
    })?;
    let lease = held_rollback_quarantine(quarantine_leases, side, &run_root)?;
    crate::quarantine::restore_quarantine_entry_for_target_with_lease(
        lease,
        vfs,
        base,
        run_id,
        relative_text,
        target_root,
    )?;
    let restored = snapshot_local_entry(vfs, &target)
        .map_err(|error| bidirectional_effect_error(error, &[&target, &run_root]))?;
    if !rollback_entry_matches(&restored, before) {
        return Err(bidirectional_effect_error(
            io::Error::new(
                io::ErrorKind::Interrupted,
                tr(
                    "Wiederhergestellte Datei entspricht nicht dem gebundenen Vorzustand",
                    "Restored file does not match the expected previous state",
                ),
            ),
            &[&target, &run_root],
        ));
    }
    Ok(())
}

fn restore_type_previous_to_staging(
    vfs: &dyn Vfs,
    target_root: &Path,
    side: EndpointSide,
    projection: &BidirectionalProjectionJournal,
    before: &SnapshotEntry,
    expected_before: &BTreeMap<BinaryRelativePath, SnapshotEntry>,
    quarantine_leases: &[HeldRollbackQuarantine],
) -> io::Result<()> {
    let BidirectionalProjectionKind::TypeSwap {
        path, staging_path, ..
    } = &projection.projection
    else {
        return Err(invalid_data(tr(
            "Typwechsel-Staging-Restore gehört zu keiner Typwechselprojektion",
            "Staging restore for the type change does not belong to a type change projection",
        )));
    };
    let original_relative = path.to_path_buf()?;
    let staging_relative = staging_path.to_path_buf()?;
    let staging = target_root.join(&staging_relative);
    if vfs.exists(&staging) {
        let actual = snapshot_local_entry(vfs, &staging)?;
        if rollback_entry_matches(&actual, before) {
            return verify_quarantined_subtree(vfs, &staging, path, expected_before);
        }
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            tr(
                "Typwechsel-Stagingname enthält vor dem Rollback einen fremden Eintrag",
                "Staging name for the type change contains an unrelated entry before rollback",
            ),
        ));
    }
    let run_root = projection
        .quarantine
        .as_ref()
        .map(PathBuf::from)
        .ok_or_else(|| {
            invalid_data(tr(
                "Typwechsel-Vorzustand besitzt keine Quarantänebindung",
                "Previous state for the type change has no quarantine binding",
            ))
        })?;
    let base = run_root.parent().ok_or_else(|| {
        invalid_data(tr(
            "Typwechsel-Quarantäne besitzt keinen Basisordner",
            "Quarantine for the type change has no base folder",
        ))
    })?;
    let run_id = run_root
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            invalid_data(tr(
                "Typwechsel-Quarantäne besitzt keine Lauf-ID",
                "Quarantine for the type change has no run ID",
            ))
        })?;
    let original_text = original_relative.to_str().ok_or_else(|| {
        invalid_data(tr(
            "Typwechselpfad ist nicht verlustfrei UTF-8",
            "Path for the type change cannot be represented losslessly in UTF-8",
        ))
    })?;
    let lease = held_rollback_quarantine(quarantine_leases, side, &run_root)?;
    crate::quarantine::restore_quarantine_entry_to_for_target_with_lease(
        lease,
        vfs,
        base,
        run_id,
        original_text,
        &staging_relative,
        target_root,
    )?;
    let restored = snapshot_local_entry(vfs, &staging)
        .map_err(|error| bidirectional_effect_error(error, &[&staging, &run_root]))?;
    if !rollback_entry_matches(&restored, before) {
        return Err(bidirectional_effect_error(
            io::Error::new(
                io::ErrorKind::Interrupted,
                tr(
                    "Typwechsel-Stagingversion entspricht nicht dem gebundenen Vorzustand",
                    "Staged version for the type change does not match the expected previous state",
                ),
            ),
            &[&staging, &run_root],
        ));
    }
    verify_quarantined_subtree(vfs, &staging, path, expected_before)
}

fn type_swap_before_after_maps(
    journal: &BidirectionalRunJournal,
    ordinal: usize,
    side: EndpointSide,
) -> io::Result<(
    BTreeMap<BinaryRelativePath, SnapshotEntry>,
    BTreeMap<BinaryRelativePath, SnapshotEntry>,
)> {
    let (before_left, before_right) = expected_maps_after_prefix(journal, ordinal)?;
    let (after_left, after_right) = expected_maps_after_prefix(journal, ordinal + 1)?;
    Ok(match side {
        EndpointSide::Left => (before_left, after_left),
        EndpointSide::Right => (before_right, after_right),
    })
}

fn ensure_rollback_quarantine(
    store: &BaselineStore,
    journal: &mut BidirectionalRunJournal,
    side: EndpointSide,
    vfs: &dyn Vfs,
    target_parent: &Path,
    target_root: &Path,
    quarantine_leases: &mut Vec<HeldRollbackQuarantine>,
) -> io::Result<PathBuf> {
    if let Some(existing) = journal
        .rollback_quarantines
        .iter()
        .find(|item| item.side == side)
    {
        let base = existing.run_root.parent().ok_or_else(|| {
            invalid_data(tr(
                "Rollback-Quarantäne besitzt keinen Basisordner",
                "Rollback quarantine has no base folder",
            ))
        })?;
        let id = existing
            .run_root
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| {
                invalid_data(tr(
                    "Rollback-Quarantäne besitzt keine Lauf-ID",
                    "Rollback quarantine has no run ID",
                ))
            })?;
        crate::quarantine::list_quarantine_entries_for_target(
            vfs,
            base,
            id,
            &None,
            Some(target_root),
        )?;
        return Ok(existing.run_root.clone());
    }
    let quarantine_parent = if crate::real_mode::is_home_root(target_root)? {
        target_root
    } else {
        target_parent
    };
    let base = quarantine_parent.join(".doppeldecker-quarantine");
    crate::real_mode::ensure_quarantine_root(vfs, quarantine_parent, &base)?;
    if quarantine_parent == target_root {
        crate::real_mode::protect_internal_quarantine(vfs, &base)?;
    }
    let run_root = crate::real_mode::reserve_quarantine_run_name(vfs, &base)?;
    journal
        .rollback_quarantines
        .push(BidirectionalRollbackQuarantine {
            side,
            run_root: run_root.clone(),
        });
    journal
        .rollback_quarantines
        .sort_by_key(|item| match item.side {
            EndpointSide::Left => 0,
            EndpointSide::Right => 1,
        });
    journal.refresh_digest()?;
    store.save_run_journal(journal)?;
    let lease = crate::quarantine::start_quarantine_run(vfs, &run_root, target_root)?;
    quarantine_leases.push(HeldRollbackQuarantine {
        side,
        run_root: run_root.clone(),
        lease,
    });
    Ok(run_root)
}

fn quarantine_rollback_entry(
    vfs: &dyn Vfs,
    target_root: &Path,
    run_root: &Path,
    relative: &BinaryRelativePath,
    expected: &SnapshotEntry,
    expected_subtree: &BTreeMap<BinaryRelativePath, SnapshotEntry>,
) -> io::Result<()> {
    let relative_path = relative.to_path_buf()?;
    let target = target_root.join(&relative_path);
    let actual = snapshot_local_entry(vfs, &target)?;
    if !rollback_entry_matches(&actual, expected) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            tr(
                "Rollback-Zieldatei änderte sich vor dem Quarantäne-Claim",
                "Rollback target file changed before claiming it for quarantine",
            ),
        ));
    }
    let backup = run_root.join(&relative_path);
    if vfs.exists(&backup) {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            tr(
                "Rollback-Quarantänepfad existiert bereits",
                "Rollback quarantine path already exists",
            ),
        ));
    }
    if let Some(parent) = backup.parent() {
        vfs.create_dir_all(parent)?;
    }
    crate::quarantine::bind_quarantine_run_identity(vfs, run_root)?;
    crate::quarantine::record_quarantine_intent(
        vfs,
        run_root,
        &relative_path,
        expected.kind == SnapshotEntryKind::Directory,
        crate::quarantine::QuarantineReason::MirrorRemoval,
    )?;
    vfs.rename_noreplace(&target, &backup)
        .map_err(|error| bidirectional_effect_error(error, &[&target, &backup]))?;
    (|| {
        sync_rollback_parents(vfs, &target, &backup)?;
        let moved = snapshot_local_entry(vfs, &backup)?;
        if !rollback_entry_matches(&moved, expected) {
            vfs.rename_noreplace(&backup, &target)?;
            sync_rollback_parents(vfs, &backup, &target)?;
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                tr(
                    "Rollback-Claim traf nicht mehr den gebundenen Eintrag",
                    "Rollback claim no longer referred to the expected entry",
                ),
            ));
        }
        verify_quarantined_subtree(vfs, &backup, relative, expected_subtree)
    })()
    .map_err(|error| bidirectional_effect_error(error, &[&target, &backup]))
}

fn verify_quarantined_subtree(
    vfs: &dyn Vfs,
    backup: &Path,
    logical_root: &BinaryRelativePath,
    expected: &BTreeMap<BinaryRelativePath, SnapshotEntry>,
) -> io::Result<()> {
    let mut actual = BTreeMap::new();
    collect_local_subtree(vfs, backup, logical_root, &mut actual)?;
    let expected: BTreeMap<_, _> = expected
        .iter()
        .filter(|(path, _)| *path == logical_root || binary_path_contains(logical_root, path))
        .map(|(path, entry)| (path.clone(), entry.clone()))
        .collect();
    if expected.len() != actual.len()
        || expected.iter().any(|(path, expected)| {
            !actual
                .get(path)
                .is_some_and(|actual| rollback_entry_matches(actual, expected))
        })
    {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            tr(
                "Rollback-Quarantäne enthält nicht den vollständig gebundenen Unterbaum",
                "Rollback quarantine does not contain the full expected subtree",
            ),
        ));
    }
    Ok(())
}

fn collect_local_subtree(
    vfs: &dyn Vfs,
    path: &Path,
    logical: &BinaryRelativePath,
    output: &mut BTreeMap<BinaryRelativePath, SnapshotEntry>,
) -> io::Result<()> {
    let entry = snapshot_local_entry(vfs, path)?;
    let is_dir = entry.kind == SnapshotEntryKind::Directory;
    if output.insert(logical.clone(), entry).is_some() {
        return Err(invalid_data(tr(
            "Rollback-Unterbaum enthält einen doppelten Pfad",
            "Rollback subtree contains a duplicate path",
        )));
    }
    if !is_dir {
        return Ok(());
    }
    let listing = vfs.list_complete(path)?;
    if !listing.complete {
        return Err(invalid_data(tr(
            "Rollback-Unterbaumlisting ist unvollständig",
            "Rollback subtree listing is incomplete",
        )));
    }
    let mut seen = BTreeSet::new();
    for listed in listing.entries {
        validate_listed_entry(&listed)?;
        if !seen.insert(listed.raw_name.clone()) {
            return Err(invalid_data(tr(
                "Rollback-Unterbaum enthält keinen eindeutig dekodierbaren Namen",
                "Rollback subtree contains a name that cannot be decoded unambiguously",
            )));
        }
        let mut components = logical.0.clone();
        components.push(listed.raw_name);
        let child_logical = BinaryRelativePath(components);
        child_logical.validate()?;
        collect_local_subtree(vfs, &path.join(&listed.entry.name), &child_logical, output)?;
    }
    Ok(())
}

// Nur der im Journal ausdrücklich ausgelassene Modus bleibt beim lokalen
// Readback ungebunden. Inhalt, Typ, Größe und gebundene Modi werden weiter geprüft.
fn rollback_entry_matches(actual: &SnapshotEntry, expected: &SnapshotEntry) -> bool {
    let mut actual = actual.clone();
    if expected.metadata_digest == portable_metadata_digest(None) {
        actual.metadata_digest = expected.metadata_digest;
    }
    actual.semantically_equal(expected)
}

fn snapshot_local_entry(vfs: &dyn Vfs, path: &Path) -> io::Result<SnapshotEntry> {
    let entry = vfs.stat(path)?;
    if entry.is_symlink || (!entry.is_file && !entry.is_dir) {
        return Err(invalid_data(tr(
            "Rollback-Pfad ist weder reguläre Datei noch Verzeichnis",
            "Rollback path is neither a regular file nor a folder",
        )));
    }
    let mut snapshot = SnapshotEntry {
        kind: if entry.is_dir {
            SnapshotEntryKind::Directory
        } else {
            SnapshotEntryKind::File
        },
        size: if entry.is_dir { 0 } else { entry.size },
        mtime: entry.mtime,
        content_digest: if entry.is_file {
            Some(hash_file_stable(vfs, path, &entry)?)
        } else {
            None
        },
        metadata_digest: portable_metadata_digest(entry.mode),
        provider_id: None,
        entry_digest: [0; 32],
    };
    snapshot.entry_digest = snapshot.canonical_digest();
    Ok(snapshot)
}

fn bidirectional_effect_error(error: io::Error, paths: &[&Path]) -> io::Error {
    crate::error::with_recovery_context(
        crate::coded_error(
            io::ErrorKind::Other,
            crate::ErrorCode::OutcomeUnclear,
            if is_en() {
                format!("Partial bidirectional effects are not durably confirmed: {error}")
            } else {
                format!("Bidirektionale Teilwirkung ist nicht dauerhaft bestätigt: {error}")
            },
        ),
        &[&error],
        paths,
    )
}

fn sync_rollback_parents(vfs: &dyn Vfs, from: &Path, to: &Path) -> io::Result<()> {
    let from_parent = from.parent().ok_or_else(|| {
        invalid_input(tr(
            "Rollback-Quelle besitzt keinen Elternordner",
            "Rollback source has no parent folder",
        ))
    })?;
    let to_parent = to.parent().ok_or_else(|| {
        invalid_input(tr(
            "Rollback-Ziel besitzt keinen Elternordner",
            "Rollback target has no parent folder",
        ))
    })?;
    (|| {
        crate::local_fs::accept_windows_dir_sync_gap(vfs.sync_dir(from_parent))?;
        if to_parent != from_parent {
            crate::local_fs::accept_windows_dir_sync_gap(vfs.sync_dir(to_parent))?;
        }
        Ok(())
    })()
    .map_err(|error| bidirectional_effect_error(error, &[from, to]))
}

fn sync_recovered_rollback_unit(
    vfs: &dyn Vfs,
    root: &Path,
    journal: &BidirectionalRunJournal,
    ordinal: usize,
    delta: &ProjectionDelta,
) -> io::Result<()> {
    let relative = delta.path.to_path_buf()?;
    let target = root.join(&relative);
    // Ein sichtbarer Nachzustand darf nach einem fsync-Fehler erst dann eine
    // Journalphase abschließen, wenn alle möglichen Rename-Eltern erneut halten.
    if metadata_only_delta(delta) {
        let result = match delta.before.as_ref().map(|entry| entry.kind) {
            Some(SnapshotEntryKind::Directory) => {
                crate::local_fs::accept_windows_dir_sync_gap(vfs.sync_dir(&target))
            }
            _ => vfs.sync_file(&target),
        };
        result.map_err(|error| bidirectional_effect_error(error, &[&target]))?;
    }
    sync_rollback_parents(vfs, &target, &target)?;
    if let Some(run) = journal.rollback_quarantines.iter().find(|run| {
        run.side == delta.side
            && delta.after.is_some()
            && !metadata_only_delta(delta)
            && !type_mismatch_delta(delta)
    }) {
        sync_rollback_parents(vfs, &target, &run.run_root.join(&relative))?;
    }
    if let Some(run) = journal.projections[ordinal]
        .quarantine
        .as_ref()
        .filter(|_| delta.before.is_some() && !metadata_only_delta(delta))
    {
        sync_rollback_parents(vfs, &target, &Path::new(run).join(&relative))?;
    }
    Ok(())
}

struct LocalProjectionContext {
    staging: crate::real_mode::RunStagingBinding,
    left_vfs: Arc<dyn Vfs>,
    right_vfs: Arc<dyn Vfs>,
    left_endpoint: crate::ProviderEndpoint,
    right_endpoint: crate::ProviderEndpoint,
    left_root: PathBuf,
    right_root: PathBuf,
}

fn additive_projection_mode(target: &crate::ProviderEndpoint) -> io::Result<crate::SyncMode> {
    if target.kind() == crate::ProviderKind::Local {
        return Ok(crate::SyncMode::AddOnly);
    }
    // Eine bidirektionale Addition muss nach einem Teilcommit wieder zurückrollbar
    // sein. Nicht die Providerart, sondern die konkrete Parken-/Restore-Probe
    // entscheidet deshalb, ob der Update-Vertrag verlangt und angeboten wird.
    let capabilities = target.probe_delete_capabilities()?;
    if capabilities.quarantine {
        Ok(crate::SyncMode::Update)
    } else {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            if is_en() {
                format!(
                    "Adding files during bidirectional sync requires Doppeldecker quarantine for recovery: {}",
                    capabilities.blockers.join("; ")
                )
            } else {
                format!(
                    "Bidirektionale Addition benötigt Doppeldecker-Quarantäne für Recovery: {}",
                    capabilities.blockers.join("; ")
                )
            },
        ))
    }
}

fn prepare_projection_runs(
    plan: &BidirectionalPlan,
    context: &LocalProjectionContext,
    allowed_ordinals: Option<&BTreeSet<usize>>,
    allow_deferred_deletions: bool,
) -> io::Result<(Vec<crate::PreparedProviderRealRun>, Vec<usize>, Vec<usize>)> {
    context.staging.check(false, false)?;
    let projections = planned_projections(plan)?;
    let first_type_swap = projections.iter().position(|entry| {
        matches!(
            &entry.projection,
            BidirectionalProjectionKind::TypeSwap { .. }
        )
    });
    let has_prior_copy = projections.iter().any(|entry| {
        !matches!(
            &entry.projection,
            BidirectionalProjectionKind::Delete { .. }
        )
    });
    let mut runs = Vec::new();
    let mut ordinals = Vec::new();
    let mut deferred = Vec::new();
    for entry in projections {
        let ordinal = entry.ordinal as usize;
        if allowed_ordinals.is_some_and(|allowed| !allowed.contains(&ordinal)) {
            continue;
        }
        if matches!(
            &entry.projection,
            BidirectionalProjectionKind::TypeSwap { .. }
        ) {
            // Der atomare Swap hat einen eigenen Journalzustandsautomaten und darf
            // nicht als gewöhnlicher Einweg-Providerlauf vorbereitet werden.
            deferred.push(ordinal);
            continue;
        }
        if allow_deferred_deletions && first_type_swap.is_some_and(|first| ordinal > first) {
            // Nach dem ersten Typcommit muss die globale Journalreihenfolge erhalten
            // bleiben; spätere normale Ersetzungen werden deshalb ebenfalls erst
            // nach dem atomaren Swap frisch vorbereitet.
            deferred.push(ordinal);
            continue;
        }
        if allow_deferred_deletions
            && has_prior_copy
            && matches!(
                &entry.projection,
                BidirectionalProjectionKind::Delete { .. }
            )
        {
            deferred.push(ordinal);
            continue;
        }
        // Die Projektion selbst trägt die Zielidentität. Vor ihren Proben
        // stattdessen den echten gegenüberliegenden Baum schützen.
        let side = projection_target_side(&entry.projection);
        let opposite = match side {
            EndpointSide::Left => EndpointSide::Right,
            EndpointSide::Right => EndpointSide::Left,
        };
        let (source, source_root) = context.endpoint(opposite);
        let (target, target_root, endpoint) = context.target_endpoint(side);
        crate::remote_real_mode::check_quarantine_source(
            &source.root_identity(&source_root)?,
            &source_root,
            &target.root_identity(&target_root)?,
            &target_root,
            endpoint.kind() == crate::ProviderKind::Local
                && crate::real_mode::is_home_root(&target_root)?,
        )?;
        let prepared = match entry.projection {
            BidirectionalProjectionKind::ConflictCopy {
                source_path,
                target_path,
                source_side,
                target_side,
                subtree,
            } => {
                let source_relative = source_path.to_path_buf()?;
                let target_relative = target_path.to_path_buf()?;
                let mut selected = BTreeSet::from([target_relative.clone()]);
                let mut aliases = BTreeMap::from([(target_relative, source_relative)]);
                for entry in subtree {
                    let source = entry.source_path.to_path_buf()?;
                    let target = entry.target_path.to_path_buf()?;
                    selected.insert(target.clone());
                    aliases.insert(target, source);
                }
                let (source_vfs, source_root) = context.endpoint(source_side);
                let (target_vfs, target_root, target_endpoint) =
                    context.target_endpoint(target_side);
                let projection = Arc::new(LocalProjectedVfs::new_with_aliases(
                    source_vfs,
                    source_root,
                    target_vfs.clone(),
                    target_root.clone(),
                    selected,
                    BTreeSet::new(),
                    aliases,
                )?);
                let mode = additive_projection_mode(&target_endpoint)?;
                crate::remote_real_mode::prepare_projected_provider_transfer_guarded(
                    projection,
                    target_root.clone(),
                    target_endpoint,
                    crate::SyncOptions {
                        mode,
                        compare: crate::Compare::ContentHash,
                        metadata: MetadataProfile::Portable,
                        mtime_tolerance: 2,
                        exclude: Vec::new(),
                    },
                    Some(context.staging.clone()),
                )?
            }
            BidirectionalProjectionKind::Copy {
                direction,
                replacement,
                paths,
            } => {
                let selected: BTreeSet<_> = paths
                    .iter()
                    .map(BinaryRelativePath::to_path_buf)
                    .collect::<io::Result<_>>()?;
                let source_side = match direction {
                    SyncDirection::LeftToRight => EndpointSide::Left,
                    SyncDirection::RightToLeft => EndpointSide::Right,
                };
                let target_side = match direction {
                    SyncDirection::LeftToRight => EndpointSide::Right,
                    SyncDirection::RightToLeft => EndpointSide::Left,
                };
                let (source_vfs, source_root) = context.endpoint(source_side);
                let (target_vfs, target_root, target_endpoint) =
                    context.target_endpoint(target_side);
                let projection = Arc::new(LocalProjectedVfs::new(
                    source_vfs,
                    source_root,
                    target_vfs.clone(),
                    target_root.clone(),
                    selected,
                    BTreeSet::new(),
                )?);
                let mode = if replacement {
                    crate::SyncMode::Mirror
                } else {
                    additive_projection_mode(&target_endpoint)?
                };
                crate::remote_real_mode::prepare_projected_provider_transfer_guarded(
                    projection,
                    target_root.clone(),
                    target_endpoint,
                    crate::SyncOptions {
                        mode,
                        compare: crate::Compare::ContentHash,
                        metadata: MetadataProfile::Portable,
                        mtime_tolerance: 2,
                        exclude: Vec::new(),
                    },
                    Some(context.staging.clone()),
                )?
            }
            BidirectionalProjectionKind::Delete { direction, paths } => {
                let deleted: BTreeSet<_> = paths
                    .iter()
                    .map(BinaryRelativePath::to_path_buf)
                    .collect::<io::Result<_>>()?;
                let source_side = match direction {
                    SyncDirection::LeftToRight => EndpointSide::Left,
                    SyncDirection::RightToLeft => EndpointSide::Right,
                };
                let target_side = match direction {
                    SyncDirection::LeftToRight => EndpointSide::Right,
                    SyncDirection::RightToLeft => EndpointSide::Left,
                };
                let (source_vfs, source_root) = context.endpoint(source_side);
                let (target_vfs, target_root, target_endpoint) =
                    context.target_endpoint(target_side);
                let projection = Arc::new(LocalProjectedVfs::new(
                    source_vfs,
                    source_root,
                    target_vfs.clone(),
                    target_root.clone(),
                    BTreeSet::new(),
                    deleted,
                )?);
                crate::remote_real_mode::prepare_projected_provider_transfer_guarded(
                    projection,
                    target_root.clone(),
                    target_endpoint,
                    crate::SyncOptions {
                        mode: crate::SyncMode::Mirror,
                        compare: crate::Compare::ContentHash,
                        metadata: MetadataProfile::Portable,
                        mtime_tolerance: 2,
                        exclude: Vec::new(),
                    },
                    Some(context.staging.clone()),
                )?
            }
            BidirectionalProjectionKind::TypeSwap { .. } => {
                return Err(invalid_data(tr(
                    "Typwechselprojektion gelangte in den Einweg-Vorbereiter",
                    "A type change projection reached the one-way preparation routine",
                )));
            }
        };
        runs.push(prepared);
        ordinals.push(ordinal);
    }
    Ok((runs, ordinals, deferred))
}

impl LocalProjectionContext {
    fn new(
        left_vfs: Arc<dyn Vfs>,
        right_vfs: Arc<dyn Vfs>,
        left_endpoint: crate::ProviderEndpoint,
        right_endpoint: crate::ProviderEndpoint,
        left_root: PathBuf,
        right_root: PathBuf,
        staging: crate::real_mode::RunStagingBinding,
    ) -> io::Result<Self> {
        if left_endpoint.root() != left_root || right_endpoint.root() != right_root {
            return Err(invalid_input(tr(
                "Projektionsendpunkt passt nicht zur gebundenen Wurzel",
                "Projection endpoint does not match the bound root",
            )));
        }
        Ok(Self {
            staging,
            left_vfs,
            right_vfs,
            left_endpoint,
            right_endpoint,
            left_root,
            right_root,
        })
    }

    fn local(
        left_vfs: Arc<dyn Vfs>,
        right_vfs: Arc<dyn Vfs>,
        left_root: PathBuf,
        right_root: PathBuf,
        staging: crate::real_mode::RunStagingBinding,
    ) -> io::Result<Self> {
        Self::new(
            left_vfs,
            right_vfs,
            crate::ProviderEndpoint::local(&left_root)?,
            crate::ProviderEndpoint::local(&right_root)?,
            left_root,
            right_root,
            staging,
        )
    }

    fn endpoint(&self, side: EndpointSide) -> (Arc<dyn Vfs>, PathBuf) {
        match side {
            EndpointSide::Left => (self.left_vfs.clone(), self.left_root.clone()),
            EndpointSide::Right => (self.right_vfs.clone(), self.right_root.clone()),
        }
    }

    fn target_endpoint(
        &self,
        side: EndpointSide,
    ) -> (Arc<dyn Vfs>, PathBuf, crate::ProviderEndpoint) {
        match side {
            EndpointSide::Left => (
                self.left_vfs.clone(),
                self.left_root.clone(),
                self.left_endpoint.clone(),
            ),
            EndpointSide::Right => (
                self.right_vfs.clone(),
                self.right_root.clone(),
                self.right_endpoint.clone(),
            ),
        }
    }
}

#[cfg(test)]
pub(crate) fn strict_test_queue(baseline: &Path) -> crate::OperationQueue {
    use std::sync::{Mutex, OnceLock, Weak};
    static LOCKS: OnceLock<Mutex<BTreeMap<PathBuf, Weak<crate::OperationQueueProcessLock>>>> =
        OnceLock::new();
    let path = baseline
        .parent()
        .unwrap()
        .join("strict-registry/queue.json");
    let mut locks = LOCKS
        .get_or_init(|| Mutex::new(BTreeMap::new()))
        .lock()
        .unwrap();
    if let Some(lock) = locks.get(&path).and_then(Weak::upgrade) {
        return crate::OperationQueue::open_with_process_lock(path, lock).unwrap();
    }
    let queue = crate::OperationQueue::open(&path).unwrap();
    locks.insert(path, Arc::downgrade(&queue.ftps_owner(None).unwrap().1));
    queue
}

fn strict_queue_context_required() -> io::Error {
    crate::coded_error(
        io::ErrorKind::Unsupported,
        crate::ErrorCode::Unsupported,
        tr(
            "Strikter bidirektionaler Sync benötigt den privaten Registrykontext der Fensterqueue; den passenden *_for_queue-Einstieg verwenden",
            "Strict bidirectional sync requires the window queue's private registry context. Use the appropriate *_for_queue entry point.",
        ),
    )
}

fn validate_strict_queue_operation(
    queue: &crate::OperationQueue,
    operation_id: Option<&str>,
    baseline_path: &Path,
) -> io::Result<()> {
    let Some(operation_id) = operation_id else {
        return Ok(());
    };
    let snapshot = queue.snapshot();
    let entry = snapshot
        .entries
        .iter()
        .find(|entry| entry.operation_id == operation_id)
        .ok_or_else(|| {
            invalid_input(tr(
                "Bidirektionaler Stagingowner besitzt keinen Queueeintrag",
                "Bidirectional staging owner has no queue entry",
            ))
        })?;
    if !matches!(&entry.operation, crate::QueueOperation::Bidirectional { baseline_path: expected, .. }
        if Path::new(expected) == baseline_path)
    {
        return Err(crate::real_mode::plan_drift(tr(
            "Bidirektionaler Stagingowner gehört nicht zur gebundenen Baseline",
            "Bidirectional staging owner does not belong to the bound baseline",
        )));
    }
    queue.ftps_owner(Some(operation_id))?;
    Ok(())
}

fn strict_staging_binding(
    queue: &crate::OperationQueue,
    operation_id: Option<&str>,
    left_vfs: Arc<dyn Vfs>,
    left_root: &Path,
    right_vfs: Arc<dyn Vfs>,
    right_root: &Path,
    bindings: Option<(&EndpointBinding, &EndpointBinding)>,
) -> io::Result<crate::real_mode::RunStagingBinding> {
    let (owner, _, _) = queue.ftps_owner(operation_id)?;
    let endpoints = [
        (left_vfs, left_root, bindings.map(|b| b.0)),
        (right_vfs, right_root, bindings.map(|b| b.1)),
    ]
    .map(|(vfs, root, binding)| {
        let identity = vfs.root_identity(root)?;
        let binding = if let Some(binding) = binding {
            binding.clone()
        } else {
            match &identity {
                RootIdentity::Local(_) => EndpointBinding::local(&identity)?,
                _ => {
                    // Den Accountdigest liefert ausschließlich der authentisierte Endpunkt.
                    return Err(invalid_input(tr(
                        "Remote-Stagingbindung benötigt den authentisierten Account",
                        "Remote staging binding requires the authenticated account",
                    )));
                }
            }
        };
        Ok(crate::staging_guard::StagingEndpoint {
            vfs,
            root: root.to_path_buf(),
            binding,
        })
    });
    let [left, right] = endpoints;
    crate::real_mode::RunStagingBinding::new_bidirectional(
        crate::staging_guard::KnownStagingRegistry::for_queue(queue)?,
        [left?, right?],
        owner,
    )
}

fn guarded_local_snapshots(
    left_vfs: &dyn Vfs,
    left_root: &Path,
    right_vfs: &dyn Vfs,
    right_root: &Path,
    staging: &crate::real_mode::RunStagingBinding,
) -> io::Result<(TreeSnapshot, TreeSnapshot)> {
    staging.check(false, false)?;
    let snapshots = final_local_snapshots(left_vfs, left_root, right_vfs, right_root)?;
    staging.check(false, false)?;
    Ok(snapshots)
}

fn final_local_snapshots(
    left_vfs: &dyn Vfs,
    left_root: &Path,
    right_vfs: &dyn Vfs,
    right_root: &Path,
) -> io::Result<(TreeSnapshot, TreeSnapshot)> {
    let mut left = build_tree_snapshot(
        left_vfs,
        left_root,
        MetadataProfile::Portable,
        SnapshotLimits::default(),
    )?;
    let mut right = build_tree_snapshot(
        right_vfs,
        right_root,
        MetadataProfile::Portable,
        SnapshotLimits::default(),
    )?;
    normalize_pair_portable_metadata(&mut left, &mut right);
    Ok((left, right))
}

/// POSIX-Modi gehören nur dann zur bidirektionalen Baseline, wenn beide Endpunkte
/// sie zuverlässig lesen und schreiben können. FTPS, WebDAV und das SMB-Profil ohne
/// POSIX-Erweiterungen besitzen dafür keinen standardisierten Vertrag; bei solchen
/// Paaren wird deshalb auf beiden Seiten derselbe explizite „nicht gebunden“-Digest
/// verwendet.
fn normalize_pair_portable_metadata(left: &mut TreeSnapshot, right: &mut TreeSnapshot) {
    let omits_mode = |identity: &RootIdentity| {
        matches!(
            identity,
            RootIdentity::Ftps(_) | RootIdentity::WebDav(_) | RootIdentity::Smb(_)
        )
    };
    if !omits_mode(&left.root_identity) && !omits_mode(&right.root_identity) {
        return;
    }
    for snapshot in [left, right] {
        for record in &mut snapshot.entries {
            record.entry.metadata_digest = portable_metadata_digest(None);
            record.entry.entry_digest = record.entry.canonical_digest();
        }
        snapshot.snapshot_digest = snapshot_digest(
            snapshot.metadata_profile,
            &snapshot.entries,
            &snapshot.protected_parents,
        );
    }
}

fn planned_projections(
    plan: &BidirectionalPlan,
) -> io::Result<Vec<BidirectionalProjectionJournal>> {
    let mut kinds = Vec::new();
    for action in &plan.actions {
        if let BidirectionalAction::ConflictCopy {
            source_path,
            target_path,
            source_side,
            target_side,
            subtree,
            ..
        } = action
        {
            kinds.push(BidirectionalProjectionKind::ConflictCopy {
                source_path: source_path.clone(),
                target_path: target_path.clone(),
                source_side: *source_side,
                target_side: *target_side,
                subtree: subtree.clone(),
            });
        }
    }
    // Der vollständige Gewinner-Unterbaum muss wie jede andere additive Kopie vor
    // irgendeiner Ersetzung dauerhaft unter seinem gebundenen Stagingnamen liegen.
    for action in &plan.actions {
        if let BidirectionalAction::TypeSwap {
            path,
            staging_path,
            direction,
            subtree,
            ..
        } = action
        {
            let (source_side, target_side) = direction_sides(*direction);
            kinds.push(BidirectionalProjectionKind::ConflictCopy {
                source_path: path.clone(),
                target_path: staging_path.clone(),
                source_side,
                target_side,
                subtree: subtree.clone(),
            });
        }
    }
    for direction in [SyncDirection::LeftToRight, SyncDirection::RightToLeft] {
        let replacement = false;
        let paths = selected_binary_paths(plan, direction, replacement);
        if !paths.is_empty() {
            kinds.push(BidirectionalProjectionKind::Copy {
                direction,
                replacement,
                paths,
            });
        }
    }
    // Der atomare Typcommit folgt allen additiven Kopien, aber liegt vor normalen
    // Ersetzungen. So sieht eine Verzeichnis-Metadatenprojektion darunter bereits
    // den entschiedenen Typ und kann nicht am alten Kindtyp hängenbleiben.
    for action in &plan.actions {
        if let BidirectionalAction::TypeSwap {
            path,
            staging_path,
            direction,
            ..
        } = action
        {
            kinds.push(BidirectionalProjectionKind::TypeSwap {
                path: path.clone(),
                staging_path: staging_path.clone(),
                direction: *direction,
            });
        }
    }
    for direction in [SyncDirection::LeftToRight, SyncDirection::RightToLeft] {
        let replacement = true;
        let paths = selected_binary_paths(plan, direction, replacement);
        if !paths.is_empty() {
            kinds.push(BidirectionalProjectionKind::Copy {
                direction,
                replacement,
                paths,
            });
        }
    }
    for direction in [SyncDirection::LeftToRight, SyncDirection::RightToLeft] {
        let paths = deleted_binary_paths(plan, direction);
        if !paths.is_empty() {
            kinds.push(BidirectionalProjectionKind::Delete { direction, paths });
        }
    }
    kinds
        .into_iter()
        .enumerate()
        .map(|(index, projection)| {
            validate_projection_kind(&projection)?;
            Ok(BidirectionalProjectionJournal {
                ordinal: index as u64,
                projection,
                state: BidirectionalProjectionState::Prepared,
                quarantine: None,
            })
        })
        .collect()
}

fn validate_projection_kind(projection: &BidirectionalProjectionKind) -> io::Result<()> {
    let paths: Vec<&BinaryRelativePath> = match projection {
        BidirectionalProjectionKind::ConflictCopy {
            source_path,
            target_path,
            subtree,
            ..
        } => {
            let mut paths = vec![source_path, target_path];
            for entry in subtree {
                paths.push(&entry.source_path);
                paths.push(&entry.target_path);
            }
            paths
        }
        BidirectionalProjectionKind::Copy { paths, .. }
        | BidirectionalProjectionKind::Delete { paths, .. } => {
            if paths.is_empty() {
                return Err(invalid_data(tr(
                    "Journalprojektion besitzt keine Pfade",
                    "Journal projection has no paths",
                )));
            }
            paths.iter().collect()
        }
        BidirectionalProjectionKind::TypeSwap {
            path, staging_path, ..
        } => vec![path, staging_path],
    };
    for path in paths {
        path.validate()?;
    }
    Ok(())
}

fn direction_sides(direction: SyncDirection) -> (EndpointSide, EndpointSide) {
    match direction {
        SyncDirection::LeftToRight => (EndpointSide::Left, EndpointSide::Right),
        SyncDirection::RightToLeft => (EndpointSide::Right, EndpointSide::Left),
    }
}

fn selected_binary_paths(
    plan: &BidirectionalPlan,
    direction: SyncDirection,
    replacement: bool,
) -> Vec<BinaryRelativePath> {
    plan.actions
        .iter()
        .filter_map(|action| match action {
            BidirectionalAction::Copy {
                path,
                direction: actual,
                expected_target,
                ..
            } if *actual == direction && expected_target.is_some() == replacement => {
                Some(path.clone())
            }
            _ => None,
        })
        .collect()
}

fn deleted_binary_paths(
    plan: &BidirectionalPlan,
    direction: SyncDirection,
) -> Vec<BinaryRelativePath> {
    plan.actions
        .iter()
        .filter_map(|action| match action {
            BidirectionalAction::Delete {
                path,
                direction: actual,
                ..
            } if *actual == direction => Some(path.clone()),
            _ => None,
        })
        .collect()
}

fn local_stage_blocker(plan: &BidirectionalPlan) -> Option<String> {
    if plan.conflicts > 0 {
        return Some(if is_en() {
            format!("{} conflict(s) need an explicit decision", plan.conflicts)
        } else {
            format!(
                "{} Konflikt(e) benötigen eine ausdrückliche Entscheidung",
                plan.conflicts
            )
        });
    }
    if let Some(reason) = initial_one_sided_skip_blocker(plan) {
        return Some(reason);
    }
    None
}

fn local_sync_vfs(
    parent: &Path,
    root: &Path,
    protect_quarantine: bool,
) -> io::Result<Arc<crate::LocalVfs>> {
    let vfs = crate::LocalVfs::rooted(parent)?;
    Ok(Arc::new(if protect_quarantine {
        vfs.with_sync_protected_entry(root)
    } else {
        vfs
    }))
}

fn bidirectional_root_warnings(
    left: &TreeSnapshot,
    left_root: &Path,
    right: &TreeSnapshot,
    right_root: &Path,
) -> io::Result<Vec<String>> {
    let mut warnings = Vec::new();
    for (snapshot, root) in [(left, left_root), (right, right_root)] {
        if matches!(snapshot.root_identity, RootIdentity::Local(_)) {
            warnings.extend(crate::real_mode::target_scope_warnings(root)?);
        }
    }
    Ok(warnings)
}

fn bidirectional_scope_warnings(
    plan: &BidirectionalPlan,
    left: &TreeSnapshot,
    left_root: &Path,
    right: &TreeSnapshot,
    right_root: &Path,
) -> io::Result<Vec<String>> {
    let mut warnings = bidirectional_root_warnings(left, left_root, right, right_root)?;
    for (direction, target_side, source, target, label) in [
        (
            SyncDirection::LeftToRight,
            EndpointSide::Right,
            left,
            right,
            tr("Links → Rechts", "Left → Right"),
        ),
        (
            SyncDirection::RightToLeft,
            EndpointSide::Left,
            right,
            left,
            tr("Rechts → Links", "Right → Left"),
        ),
    ] {
        let (mut copies, mut replacements, mut conflict_copies) = (0, 0, 0);
        let mut deleted = BTreeSet::new();
        for action in &plan.actions {
            match action {
                BidirectionalAction::Copy {
                    direction: action_direction,
                    expected_target,
                    ..
                } if *action_direction == direction => {
                    if expected_target.is_some() {
                        replacements += 1;
                    } else {
                        copies += 1;
                    }
                }
                BidirectionalAction::TypeSwap {
                    direction: action_direction,
                    ..
                } if *action_direction == direction => replacements += 1,
                BidirectionalAction::ConflictCopy {
                    target_side: side, ..
                } if *side == target_side => conflict_copies += 1,
                BidirectionalAction::Delete {
                    direction: action_direction,
                    path,
                    ..
                } if *action_direction == direction => {
                    deleted.insert(path.clone());
                }
                _ => {}
            }
        }
        let (mut removed, mut bytes) = (0_u64, 0_u64);
        if !deleted.is_empty() {
            // Unterbäume zählen jeden Eintrag einmal, auch wenn der Plan einen
            // absorbierten Ordner statt aller Kinder als einzelne Aktion führt.
            for record in &target.entries {
                if (1..=record.path.0.len()).any(|depth| {
                    deleted.contains(&BinaryRelativePath(record.path.0[..depth].to_vec()))
                }) {
                    removed += 1;
                    if record.entry.kind == SnapshotEntryKind::File {
                        bytes = bytes.saturating_add(record.entry.size);
                    }
                }
            }
        }
        warnings.push(if is_en() { format!("{label}: {copies} additions, {replacements} replacements or type changes, {conflict_copies} conflict copies. Move {removed} entries ({bytes} bytes) to quarantine ({} deletion paths).", deleted.len()) } else { format!("{label}: {copies} additive Pfade, {replacements} Ersetzungen/Typwechsel, {conflict_copies} Konfliktkopien; {removed} Einträge mit {bytes} Byte in Quarantäne entfernen ({} Löschpfade).", deleted.len()) });
        if removed > 0 {
            if source.entries.is_empty() {
                warnings.push(if is_en() { format!("{label}: The source is empty. The confirmed deletions will still be applied.") } else { format!("{label}: Die Quelle ist leer; die bestätigten Löschungen werden trotzdem übernommen.") });
            }
            let total = target.entries.len() as u64;
            if removed > 50 || removed.saturating_mul(100) >= total.saturating_mul(5) {
                warnings.push(if is_en() { format!("{label}: Large removal: {removed} of {total} target entries ({:.1} %), {bytes} bytes. Restore from quarantine.", removed as f64 * 100.0 / total.max(1) as f64) } else { format!("{label}: Umfangreiche Entfernung: {removed} von {total} Zieleinträgen ({:.1} %), {bytes} Byte. Wiederherstellung erfolgt über die Quarantäne.", removed as f64 * 100.0 / total.max(1) as f64) });
            }
        }
    }
    Ok(warnings)
}

#[derive(Default)]
struct ProviderEffectCapabilities {
    additions: bool,
    replacements: bool,
    directory_replacements: bool,
    deletions: bool,
    type_swaps: bool,
    blocker: String,
}

fn provider_effect_capabilities(
    endpoint: &crate::ProviderEndpoint,
    plan: &BidirectionalPlan,
    side: EndpointSide,
) -> ProviderEffectCapabilities {
    // Eine leere Baseline oder reine Quelle braucht keine Schreibfähigkeit.
    // Gerade FTPS-Proben können eigene Namen anlegen und bei einem unklaren
    // Ausgang erhalten. Nach dem Snapshot würden sie dann selbst berechtigt die
    // Driftabsage auslösen. Auch Resume und Rollback verändern nur die ursprüngliche
    // Zielseite; alle dort benötigten Garantien bleiben unverändert erforderlich.
    let mutates = plan.actions.iter().any(|action| match action {
        BidirectionalAction::ConflictCopy { target_side, .. } => *target_side == side,
        BidirectionalAction::Copy { direction, .. }
        | BidirectionalAction::Delete { direction, .. }
        | BidirectionalAction::TypeSwap { direction, .. } => match direction {
            SyncDirection::LeftToRight => side == EndpointSide::Right,
            SyncDirection::RightToLeft => side == EndpointSide::Left,
        },
        BidirectionalAction::Conflict { .. }
        | BidirectionalAction::Converged { .. }
        | BidirectionalAction::Tombstone { .. }
        | BidirectionalAction::SkippedConflict { .. } => false,
    });
    if !mutates {
        return ProviderEffectCapabilities::default();
    }
    if endpoint.kind() == crate::ProviderKind::Local {
        return ProviderEffectCapabilities {
            additions: true,
            replacements: true,
            directory_replacements: true,
            deletions: true,
            type_swaps: true,
            blocker: String::new(),
        };
    }
    let delete = endpoint.probe_delete_capabilities();
    let mut reasons = Vec::new();
    let quarantine = match delete {
        Ok(value) => {
            reasons.extend(value.blockers);
            value.quarantine
        }
        Err(error) => {
            reasons.push(if is_en() {
                format!("Quarantine: {error}")
            } else {
                format!("Quarantäne: {error}")
            });
            false
        }
    };
    // Die passive Absage ist vor jeder schreibenden Dateiprobe bekannt. Ohne
    // Rückrollvertrag benötigt auch eine Addition keine mutierende Vorbereitung.
    if !quarantine {
        return ProviderEffectCapabilities {
            blocker: reasons.join("; "),
            ..ProviderEffectCapabilities::default()
        };
    }
    let (copy_new, rename_noreplace) = match endpoint.probe_file_target_capabilities() {
        Ok(value) => {
            reasons.extend(value.blockers);
            (value.copy_new, value.rename_noreplace)
        }
        Err(error) => {
            reasons.push(if is_en() {
                format!("File operation: {error}")
            } else {
                format!("Dateiwirkung: {error}")
            });
            (false, false)
        }
    };
    // Jede bidirektionale Mutation muss nach einem Teilcommit rückrollbar sein.
    // Additionen benötigen daher ebenso Quarantäne wie Ersetzungen und Löschungen.
    let transfer = endpoint.current_transfer_capabilities();
    let additions = copy_new && quarantine;
    let replacements = additions && rename_noreplace && transfer.update;
    ProviderEffectCapabilities {
        additions,
        replacements,
        directory_replacements: replacements && transfer.durable_directory_flush,
        deletions: quarantine && transfer.mirror,
        type_swaps: replacements && transfer.durable_directory_flush,
        blocker: if reasons.is_empty() {
            tr(
                "Verbindung besitzt keinen vollständigen Recoveryvertrag",
                "Connection does not provide complete recovery support",
            )
            .into()
        } else {
            reasons.join("; ")
        },
    }
}

fn provider_stage_blocker(
    plan: &BidirectionalPlan,
    left_snapshot: &TreeSnapshot,
    right_snapshot: &TreeSnapshot,
    left: &ProviderEffectCapabilities,
    right: &ProviderEffectCapabilities,
) -> Option<String> {
    if let Some(reason) = provider_plan_stage_blocker(plan) {
        return Some(reason);
    }
    let target = |direction: SyncDirection| match direction {
        SyncDirection::LeftToRight => right,
        SyncDirection::RightToLeft => left,
    };
    let side = |side: EndpointSide| match side {
        EndpointSide::Left => left,
        EndpointSide::Right => right,
    };
    let left_entries = left_snapshot.map();
    let right_entries = right_snapshot.map();
    let blocked = plan.actions.iter().find_map(|action| match action {
        BidirectionalAction::ConflictCopy { target_side, .. } => {
            (!side(*target_side).additions).then_some(side(*target_side))
        }
        BidirectionalAction::Copy {
            path,
            direction,
            expected_target: Some(_),
            ..
        } => {
            let source = match direction {
                SyncDirection::LeftToRight => left_entries.get(path).copied(),
                SyncDirection::RightToLeft => right_entries.get(path).copied(),
            };
            let existing = match direction {
                SyncDirection::LeftToRight => right_entries.get(path).copied(),
                SyncDirection::RightToLeft => left_entries.get(path).copied(),
            };
            let needs_directory_durability = matches!(
                (source, existing),
                (
                    Some(SnapshotEntry {
                        kind: SnapshotEntryKind::Directory,
                        ..
                    }),
                    _
                ) | (
                    _,
                    Some(SnapshotEntry {
                        kind: SnapshotEntryKind::Directory,
                        ..
                    })
                )
            );
            let permitted = if needs_directory_durability {
                target(*direction).directory_replacements
            } else {
                target(*direction).replacements
            };
            (!permitted).then_some(target(*direction))
        }
        BidirectionalAction::Copy {
            direction,
            expected_target: None,
            ..
        } => (!target(*direction).additions).then_some(target(*direction)),
        BidirectionalAction::Delete { direction, .. } => {
            (!target(*direction).deletions).then_some(target(*direction))
        }
        BidirectionalAction::TypeSwap { direction, .. } => {
            (!target(*direction).type_swaps).then_some(target(*direction))
        }
        BidirectionalAction::Conflict { .. } => Some(left),
        BidirectionalAction::Converged { .. }
        | BidirectionalAction::Tombstone { .. }
        | BidirectionalAction::SkippedConflict { .. } => None,
    });
    blocked.map(|capabilities| {
        if is_en() {
            format!(
                "This connection does not allow at least one operation on the target: {}",
                capabilities.blocker
            )
        } else {
            format!(
                "Mindestens eine Zielwirkung ist für diese konkrete Verbindung gesperrt: {}",
                capabilities.blocker
            )
        }
    })
}

fn provider_plan_stage_blocker(plan: &BidirectionalPlan) -> Option<String> {
    if plan.conflicts > 0 {
        return Some(if is_en() {
            format!("{} conflict(s) need a complete decision", plan.conflicts)
        } else {
            format!(
                "{} Konflikt(e) benötigen eine vollständige Entscheidung",
                plan.conflicts
            )
        });
    }
    if let Some(reason) = initial_one_sided_skip_blocker(plan) {
        return Some(reason);
    }
    None
}

fn initial_one_sided_skipped_path(plan: &BidirectionalPlan) -> Option<&BinaryRelativePath> {
    if plan.baseline_generation.is_some() || plan.baseline_digest.is_some() {
        return None;
    }
    plan.actions.iter().find_map(|action| match action {
        BidirectionalAction::SkippedConflict {
            path, left, right, ..
        } if left.is_some() != right.is_some() => Some(path),
        _ => None,
    })
}

fn initial_one_sided_skip_blocker(plan: &BidirectionalPlan) -> Option<String> {
    initial_one_sided_skipped_path(plan).map(|path| {
        if is_en() { format!(
            "The first baseline cannot store the skipped, one-sided path {} as an unresolved conflict. Choose to keep the left or right side.",
            path.display_lossy()
        ) } else { format!(
            "Die Erstbaseline kann den einseitig übersprungenen Pfad {} nicht dauerhaft als offenen Konflikt speichern; links oder rechts behalten ist erforderlich",
            path.display_lossy()
        ) }
    })
}

fn validate_remote_pair(
    left: &crate::ProviderEndpoint,
    right: &crate::ProviderEndpoint,
) -> io::Result<()> {
    if left.kind() == crate::ProviderKind::Local && right.kind() == crate::ProviderKind::Local {
        Err(invalid_input(tr(
            "Die Remote-Providerfreigabe benötigt mindestens einen Remote-Endpunkt",
            "Remote provider authorization requires at least one remote endpoint",
        )))
    } else {
        Ok(())
    }
}

fn validate_sftp_pair(
    left: &crate::ProviderEndpoint,
    right: &crate::ProviderEndpoint,
) -> io::Result<()> {
    let kinds = (left.kind(), right.kind());
    if matches!(
        kinds.0,
        crate::ProviderKind::Local | crate::ProviderKind::Sftp
    ) && matches!(
        kinds.1,
        crate::ProviderKind::Local | crate::ProviderKind::Sftp
    ) && matches!(
        kinds,
        (crate::ProviderKind::Sftp, _) | (_, crate::ProviderKind::Sftp)
    ) {
        Ok(())
    } else {
        Err(invalid_input(tr(
            "Diese Freigabestufe benötigt mindestens einen SFTP-Endpunkt und sonst nur lokale Endpunkte",
            "This authorization level requires at least one SFTP endpoint. Any other endpoint must be local.",
        )))
    }
}

fn validate_pair_name(name: &str) -> io::Result<()> {
    if name.trim() != name
        || name.is_empty()
        || name.len() > 80
        || name.chars().any(char::is_control)
    {
        return Err(invalid_input(tr(
            "Bidirektionaler Paarname ist ungültig",
            "Bidirectional pair name is invalid",
        )));
    }
    Ok(())
}

fn bidirectional_phrase(pair_name: &str) -> io::Result<String> {
    let mut nonce = [0_u8; 8];
    getrandom::fill(&mut nonce).map_err(|error| io::Error::other(error.to_string()))?;
    let nonce: String = nonce.iter().map(|byte| format!("{byte:02x}")).collect();
    let verb = tr("BEIDE", "BOTH");
    Ok(format!("{verb} {pair_name} {nonce}"))
}

fn rollback_phrase(pair_name: &str) -> io::Result<String> {
    let mut nonce = [0_u8; 8];
    getrandom::fill(&mut nonce).map_err(|error| io::Error::other(error.to_string()))?;
    let nonce: String = nonce.iter().map(|byte| format!("{byte:02x}")).collect();
    let verb = tr("ZURÜCK", "ROLLBACK");
    Ok(format!("{verb} {pair_name} {nonce}"))
}

fn plan_path(
    path: &BinaryRelativePath,
    base: Option<&SnapshotEntry>,
    left: Option<&SnapshotEntry>,
    right: Option<&SnapshotEntry>,
) -> Vec<BidirectionalAction> {
    let Some(base) = base else {
        return match (left, right) {
            (Some(left), None) => vec![copy(path, SyncDirection::LeftToRight, left, None)],
            (None, Some(right)) => vec![copy(path, SyncDirection::RightToLeft, right, None)],
            (Some(left), Some(right)) if left.semantically_equal(right) => {
                vec![BidirectionalAction::Converged {
                    path: path.clone(),
                    entry_digest: left.entry_digest,
                }]
            }
            (Some(_), Some(_)) => {
                vec![conflict(path, ConflictKind::BothChanged, None, left, right)]
            }
            (None, None) => Vec::new(),
        };
    };
    let left_same = left.is_some_and(|entry| entry.semantically_equal(base));
    let right_same = right.is_some_and(|entry| entry.semantically_equal(base));
    match (left, right) {
        (Some(_), Some(_)) if left_same && right_same => Vec::new(),
        (Some(left), Some(right)) if !left_same && right_same => {
            if left.kind != base.kind {
                vec![conflict(
                    path,
                    ConflictKind::TypeChanged,
                    Some(base.entry_digest),
                    Some(left),
                    Some(right),
                )]
            } else {
                vec![copy(path, SyncDirection::LeftToRight, left, Some(right))]
            }
        }
        (Some(left), Some(right)) if left_same && !right_same => {
            if right.kind != base.kind {
                vec![conflict(
                    path,
                    ConflictKind::TypeChanged,
                    Some(base.entry_digest),
                    Some(left),
                    Some(right),
                )]
            } else {
                vec![copy(path, SyncDirection::RightToLeft, right, Some(left))]
            }
        }
        (Some(left), Some(right)) if left.semantically_equal(right) => {
            vec![BidirectionalAction::Converged {
                path: path.clone(),
                entry_digest: left.entry_digest,
            }]
        }
        (Some(left), Some(right)) => vec![conflict(
            path,
            ConflictKind::BothChanged,
            Some(base.entry_digest),
            Some(left),
            Some(right),
        )],
        (None, None) => vec![BidirectionalAction::Tombstone {
            path: path.clone(),
            previous_entry_digest: base.entry_digest,
        }],
        (None, Some(right)) if right_same => vec![BidirectionalAction::Delete {
            path: path.clone(),
            direction: SyncDirection::LeftToRight,
            expected_target: right.entry_digest,
        }],
        (Some(left), None) if left_same => vec![BidirectionalAction::Delete {
            path: path.clone(),
            direction: SyncDirection::RightToLeft,
            expected_target: left.entry_digest,
        }],
        (None, Some(right)) => vec![conflict(
            path,
            ConflictKind::ChangedAgainstDeletion,
            Some(base.entry_digest),
            None,
            Some(right),
        )],
        (Some(left), None) => vec![conflict(
            path,
            ConflictKind::ChangedAgainstDeletion,
            Some(base.entry_digest),
            Some(left),
            None,
        )],
    }
}

fn copy(
    path: &BinaryRelativePath,
    direction: SyncDirection,
    source: &SnapshotEntry,
    target: Option<&SnapshotEntry>,
) -> BidirectionalAction {
    BidirectionalAction::Copy {
        path: path.clone(),
        direction,
        expected_source: source.entry_digest,
        expected_target: target.map(|entry| entry.entry_digest),
    }
}

fn conflict(
    path: &BinaryRelativePath,
    kind: ConflictKind,
    baseline: Option<[u8; 32]>,
    left: Option<&SnapshotEntry>,
    right: Option<&SnapshotEntry>,
) -> BidirectionalAction {
    BidirectionalAction::Conflict {
        path: path.clone(),
        kind,
        baseline,
        left: left.map(|entry| entry.entry_digest),
        right: right.map(|entry| entry.entry_digest),
    }
}

fn plan_digest(plan: &BidirectionalPlan) -> io::Result<[u8; 32]> {
    #[derive(Serialize)]
    struct Body<'a> {
        pair_id: PairId,
        baseline_generation: Option<u64>,
        baseline_digest: Option<[u8; 32]>,
        left_root_identity: &'a RootIdentity,
        right_root_identity: &'a RootIdentity,
        left_snapshot_digest: [u8; 32],
        right_snapshot_digest: [u8; 32],
        actions: &'a [BidirectionalAction],
    }
    let payload = serde_json::to_vec(&Body {
        pair_id: plan.pair_id,
        baseline_generation: plan.baseline_generation,
        baseline_digest: plan.baseline_digest,
        left_root_identity: &plan.left_root_identity,
        right_root_identity: &plan.right_root_identity,
        left_snapshot_digest: plan.left_snapshot_digest,
        right_snapshot_digest: plan.right_snapshot_digest,
        actions: &plan.actions,
    })
    .map_err(io::Error::other)?;
    Ok(*blake3::hash(&payload).as_bytes())
}

/// Exklusiv gesperrter Baseline-Speicher. Der Lock bleibt für die gesamte Lebensdauer
/// offen, sodass zwei Prozesse niemals dasselbe Paar parallel fortschreiben.
pub struct BaselineStore {
    path: PathBuf,
    process_lock: Option<File>,
    lock_owner: u32,
}

impl Drop for BaselineStore {
    fn drop(&mut self) {
        // `close` allein beendet flock erst am letzten geerbten FD. Ein parallel
        // gestartetes Kind kann ihn bis exec halten und den nächsten eigenen
        // Recovery-Schritt mit EAGAIN blockieren. Der ursprüngliche Besitzer gibt
        // deshalb ausdrücklich frei; ein nach fork geerbtes Objekt darf dagegen
        // den noch laufenden Besitz seines Elternprozesses nicht freigeben.
        if self.lock_owner == std::process::id() {
            if let Some(lock) = &self.process_lock {
                let _ = crate::os_lock::unlock(lock);
            }
        }
    }
}

// Windows kann einen kurzen 8.3-Elternpfad beim Öffnen in den langen Namen
// auflösen. Lesen und Flush müssen denselben, am Handle gebundenen Pfad
// verwenden. Nur den einzelnen Dateinamen aus dem ursprünglichen Pfad übernehmen.
fn store_child_path(root: &crate::local_fs::RootHandle, path: &Path) -> io::Result<PathBuf> {
    let name = path.file_name().ok_or_else(|| {
        invalid_input(tr(
            "Paarzustand braucht einen Dateinamen",
            "Pair state needs a file name",
        ))
    })?;
    Ok(root.path().join(name))
}

// Die Pfadprüfung allein bindet die später geöffnete Datei nicht: Dazwischen
// könnte ein Symlink, FIFO oder größeres Objekt eingewechselt werden. Der lokale
// Öffnungsweg lehnt Sonderdateien ohne Blockieren ab und hält alle Eltern offen.
fn read_store_payload(path: &Path, maximum: u64) -> io::Result<Option<(File, Vec<u8>)>> {
    let before = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !before.is_file() || before.len() > maximum {
        return Err(invalid_data(tr(
            "Persistierter Paarzustand ist ungültig oder zu groß",
            "Stored pair state is invalid or too large",
        )));
    }
    let parent = path.parent().ok_or_else(|| {
        invalid_input(tr(
            "Paarzustand braucht einen Elternordner",
            "Pair state needs a parent folder",
        ))
    })?;
    let root = crate::local_fs::RootHandle::open(parent)?;
    let bound_path = store_child_path(&root, path)?;
    let file = crate::local_fs::open_read_beneath(&root, &bound_path)?;
    let opened = file.metadata()?;
    let opened_id = crate::os_io::file_handle_identity(&file)?;
    if !opened.is_file() || opened.len() > maximum {
        return Err(invalid_data(tr(
            "Paarzustand wurde beim Öffnen ausgetauscht oder vergrößert",
            "Pair state was replaced or grew while it was being opened",
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (before.dev(), before.ino()) != (opened.dev(), opened.ino()) {
            return Err(invalid_data(tr(
                "Paarzustand wurde beim Öffnen ausgetauscht oder vergrößert",
                "Pair state was replaced or grew while it was being opened",
            )));
        }
    }
    let mut payload = Vec::with_capacity(opened.len() as usize);
    (&file).take(maximum + 1).read_to_end(&mut payload)?;
    let after = file.metadata()?;
    let visible = crate::local_fs::open_read_beneath(&root, &bound_path)?;
    let visible_id = crate::os_io::file_handle_identity(&visible)?;
    if payload.len() as u64 > maximum
        || after.len() != payload.len() as u64
        || !opened_id.same_object(visible_id)
        || !root.is_current()?
    {
        return Err(invalid_data(tr(
            "Paarzustand änderte sich während des Lesens",
            "Pair state changed while it was being read",
        )));
    }
    Ok(Some((file, payload)))
}

impl BaselineStore {
    pub fn open(path: impl Into<PathBuf>) -> io::Result<Self> {
        let path = path.into();
        let lock_path = baseline_lock_path(&path)?;
        let parent = lock_path.parent().ok_or_else(|| {
            invalid_input(tr(
                "Baseline-Lock braucht einen Elternordner",
                "Baseline lock needs a parent folder",
            ))
        })?;
        std::fs::create_dir_all(parent)?;
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true);
        crate::os_io::configure_private_write_nofollow(&mut options);
        let lock = options.open(lock_path)?;
        if !crate::os_lock::try_lock_exclusive(&lock)? {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                tr(
                    "Baseline-Store wird bereits von einem anderen Prozess gesperrt",
                    "Another process already holds the baseline store lock",
                ),
            ));
        }
        Ok(Self {
            path,
            process_lock: Some(lock),
            lock_owner: std::process::id(),
        })
    }

    fn open_preview(path: &Path) -> io::Result<Self> {
        let mut options = OpenOptions::new();
        options.read(true);
        crate::os_io::configure_private_write_nofollow(&mut options);
        let process_lock = match options.open(baseline_lock_path(path)?) {
            Ok(lock) if crate::os_lock::try_lock_shared(&lock)? => Some(lock),
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    tr(
                        "Das Paar wird bereits bearbeitet",
                        "The pair is already being processed",
                    ),
                ))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        Ok(Self {
            path: path.into(),
            process_lock,
            lock_owner: std::process::id(),
        })
    }

    pub fn load(&self) -> io::Result<Option<BidirectionalBaseline>> {
        let Some((_, payload)) = read_store_payload(&self.path, MAX_BASELINE_BYTES)? else {
            return Ok(None);
        };
        let baseline: BidirectionalBaseline =
            serde_json::from_slice(&payload).map_err(|error| {
                invalid_data(if is_en() {
                    format!("Baseline is corrupt: {error}")
                } else {
                    format!("Baseline ist beschädigt: {error}")
                })
            })?;
        baseline.validate()?;
        Ok(Some(baseline))
    }

    pub fn save(&self, baseline: &BidirectionalBaseline) -> io::Result<()> {
        self.save_baseline_using(baseline, Self::write_baseline, Self::sync_baseline)
    }

    fn save_baseline_using(
        &self,
        baseline: &BidirectionalBaseline,
        write: impl FnOnce(&Self, &BidirectionalBaseline) -> io::Result<()>,
        sync: impl FnOnce(&Self, &BidirectionalBaseline) -> io::Result<()>,
    ) -> io::Result<()> {
        baseline.validate()?;
        let before = self.load()?;
        let write_error = match write(self, baseline) {
            Ok(()) => return Ok(()),
            Err(error) => error,
        };
        match self.load() {
            Ok(Some(actual)) if actual == *baseline => sync(self, baseline).map_err(|error| {
                crate::error::with_recovery_context(
                    bidirectional_effect_error(error, &[&self.path]),
                    &[&write_error],
                    &[],
                )
            }),
            Ok(actual) if actual == before => Err(write_error),
            Ok(_) => Err(bidirectional_effect_error(write_error, &[&self.path])),
            Err(error) => Err(crate::error::with_recovery_context(
                bidirectional_effect_error(error, &[&self.path]),
                &[&write_error],
                &[],
            )),
        }
    }

    fn sync_baseline(&self, expected: &BidirectionalBaseline) -> io::Result<()> {
        let parent = self.path.parent().ok_or_else(|| {
            invalid_input(tr(
                "Baseline braucht einen Elternordner",
                "Baseline needs a parent folder",
            ))
        })?;
        let root = crate::local_fs::RootHandle::open(parent)?;
        let (file, payload) =
            read_store_payload(&self.path, MAX_BASELINE_BYTES)?.ok_or_else(|| {
                invalid_data(tr(
                    "Baseline verschwand vor dem erneuten fsync",
                    "Baseline disappeared before the retry of fsync",
                ))
            })?;
        let actual: BidirectionalBaseline = serde_json::from_slice(&payload).map_err(|error| {
            invalid_data(if is_en() {
                format!("Baseline is corrupt: {error}")
            } else {
                format!("Baseline ist beschädigt: {error}")
            })
        })?;
        actual.validate()?;
        if actual != *expected {
            return Err(invalid_data(tr(
                "Baseline änderte sich vor dem erneuten fsync",
                "Baseline changed before the retry of fsync",
            )));
        }
        #[cfg(unix)]
        {
            file.sync_all()?;
            crate::local_fs::sync_dir_beneath(&root, root.path())?;
        }
        #[cfg(windows)]
        {
            drop(file);
            crate::local_fs::sync_file_beneath(&root, &store_child_path(&root, &self.path)?)?;
        }
        if !root.is_current()? || self.load()? != Some(expected.clone()) {
            return Err(invalid_data(tr(
                "Baseline änderte sich während des erneuten fsync",
                "Baseline changed during the retry of fsync",
            )));
        }
        Ok(())
    }

    fn write_baseline(&self, baseline: &BidirectionalBaseline) -> io::Result<()> {
        baseline.validate()?;
        let payload = serde_json::to_vec_pretty(baseline).map_err(io::Error::other)?;
        if payload.len() as u64 > MAX_BASELINE_BYTES {
            return Err(invalid_data(tr(
                "Baseline überschreitet die Größenbegrenzung",
                "Baseline exceeds the size limit",
            )));
        }
        let parent = self.path.parent().ok_or_else(|| {
            invalid_input(tr(
                "Baseline braucht einen Elternordner",
                "Baseline needs a parent folder",
            ))
        })?;
        let mut nonce = [0_u8; 8];
        getrandom::fill(&mut nonce).map_err(|error| io::Error::other(error.to_string()))?;
        let suffix: String = nonce.iter().map(|byte| format!("{byte:02x}")).collect();
        let temp = parent.join(format!(".bidirectional-baseline-{suffix}.tmp"));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp)?;
        let result = (|| {
            file.write_all(&payload)?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&temp, &self.path)?;
            crate::os_io::sync_dir_if_supported(parent)
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        result
    }

    fn run_journal_path(&self) -> PathBuf {
        self.path.with_extension("run.json")
    }

    pub fn load_run_journal(&self) -> io::Result<Option<BidirectionalRunJournal>> {
        if forward::has_active_forward_journal(self)? {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                tr(
                    "Offenes Best-Effort-Forwardjournal verlangt eine neue Wirkungsplanung gegen die gemeinsame Baseline",
                    "An open best-effort forward journal requires a new plan against the shared baseline",
                ),
            ));
        }
        self.load_strict_run_journal()
    }

    fn load_strict_run_journal(&self) -> io::Result<Option<BidirectionalRunJournal>> {
        let path = self.run_journal_path();
        let Some((_, payload)) = read_store_payload(&path, MAX_RUN_JOURNAL_BYTES)? else {
            return Ok(None);
        };
        let value: serde_json::Value = serde_json::from_slice(&payload).map_err(|error| {
            invalid_data(if is_en() {
                format!("Run journal is corrupt: {error}")
            } else {
                format!("Laufjournal ist beschädigt: {error}")
            })
        })?;
        if contains_legacy_webdav_root_identity(&value) {
            // Vor Journalversion 7 fehlte die starke Collection-ETag. Sie darf
            // weder aus dem Pfad noch aus einer anderen Sitzung erfunden werden.
            return Err(invalid_data(
                if legacy_webdav_journal_may_have_effect(&value) {
                    tr(
                        "Älteres WebDAV-Laufjournal besitzt keine gebundene Root-ETag und kann bereits Teilwirkungen enthalten; weder fortsetzen noch neu planen, sondern Journal und beide Endpunkte manuell prüfen",
                        "This older WebDAV run journal has no bound root ETag and may contain partial effects. Inspect the journal and both endpoints manually. Do not resume or plan the sync again.",
                    )
                } else {
                    tr(
                        "Älteres WebDAV-Laufjournal besitzt keine gebundene Root-ETag, wurde aber vor der ersten Projektion beendet; Journal nach Sichtprüfung verwerfen und erst danach neu planen",
                        "This older WebDAV run journal has no bound root ETag, but the run ended before the first projection. Inspect and discard the journal before planning again.",
                    )
                },
            ));
        }
        let journal: BidirectionalRunJournal = serde_json::from_value(value).map_err(|error| {
            invalid_data(if is_en() {
                format!("Run journal is corrupt: {error}")
            } else {
                format!("Laufjournal ist beschädigt: {error}")
            })
        })?;
        journal.validate()?;
        Ok(Some(journal))
    }

    fn save_run_journal(&self, journal: &BidirectionalRunJournal) -> io::Result<()> {
        journal.validate()?;
        let payload = serde_json::to_vec_pretty(journal).map_err(io::Error::other)?;
        if payload.len() as u64 > MAX_RUN_JOURNAL_BYTES {
            return Err(invalid_data(tr(
                "Laufjournal überschreitet die Größenbegrenzung",
                "Run journal exceeds the size limit",
            )));
        }
        let path = self.run_journal_path();
        let parent = path.parent().ok_or_else(|| {
            invalid_input(tr(
                "Laufjournal braucht einen Elternordner",
                "Run journal needs a parent folder",
            ))
        })?;
        let mut nonce = [0_u8; 8];
        getrandom::fill(&mut nonce).map_err(|error| io::Error::other(error.to_string()))?;
        let suffix: String = nonce.iter().map(|byte| format!("{byte:02x}")).collect();
        let temp = parent.join(format!(".bidirectional-run-{suffix}.tmp"));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp)?;
        let result = (|| {
            file.write_all(&payload)?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&temp, &path)?;
            crate::os_io::sync_dir_if_supported(parent)
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        result
    }

    fn update_run_journal(
        &self,
        change: impl FnOnce(&mut BidirectionalRunJournal) -> io::Result<()>,
    ) -> io::Result<()> {
        self.update_run_journal_using(
            change,
            |store, journal| store.save_run_journal(journal),
            Self::sync_run_journal,
        )
    }

    fn update_run_journal_using(
        &self,
        change: impl FnOnce(&mut BidirectionalRunJournal) -> io::Result<()>,
        write: impl FnOnce(&Self, &BidirectionalRunJournal) -> io::Result<()>,
        sync: impl FnOnce(&Self, &BidirectionalRunJournal) -> io::Result<()>,
    ) -> io::Result<()> {
        let before = self.load_run_journal()?.ok_or_else(|| {
            invalid_data(tr(
                "Erwartetes Laufjournal fehlt",
                "Expected run journal is missing",
            ))
        })?;
        let mut next = before.clone();
        change(&mut next)?;
        next.refresh_digest()?;
        let write_error = match write(self, &next) {
            Ok(()) => return Ok(()),
            Err(error) => error,
        };

        // Sichtbarkeit beweist keine Dauerhaftigkeit: Ein nach dem Rename
        // gemeldeter Fehler darf erst nach erneutem Datei-/Parent-fsync und
        // frischem Readback als Commit gelten. Sonst startet keine Folgeprojektion.
        match self.load_run_journal() {
            Ok(Some(actual)) if actual == next => sync(self, &next).map_err(|sync_error| {
                crate::coded_error(
                    io::ErrorKind::Other,
                    crate::ErrorCode::OutcomeUnclear,
                    if is_en() { format!(
                        "Run journal is visible, but durability is uncertain: {write_error}; {sync_error}"
                    ) } else { format!(
                        "Laufjournal ist sichtbar, aber die Dauerhaftigkeit blieb unklar: {write_error}; {sync_error}"
                    ) },
                )
            }),
            Ok(Some(actual)) if actual == before => Err(write_error),
            Ok(actual) => Err(crate::coded_error(
                io::ErrorKind::Other,
                crate::ErrorCode::OutcomeUnclear,
                if is_en() { format!(
                    "Run journal write failed and readback was unexpected: {write_error}; present={}",
                    actual.is_some()
                ) } else { format!(
                    "Laufjournal-Schreibfehler mit unerwartetem Readback: {write_error}; vorhanden={}",
                    actual.is_some()
                ) },
            )),
            Err(read_error) => Err(crate::coded_error(
                io::ErrorKind::Other,
                crate::ErrorCode::OutcomeUnclear,
                if is_en() { format!(
                    "Run journal write and readback both failed: {write_error}; {read_error}"
                ) } else { format!(
                    "Laufjournal-Schreibfehler und Readback fehlgeschlagen: {write_error}; {read_error}"
                ) },
            )),
        }
    }

    fn sync_run_journal(&self, expected: &BidirectionalRunJournal) -> io::Result<()> {
        let path = self.run_journal_path();
        let parent = path.parent().ok_or_else(|| {
            invalid_input(tr(
                "Laufjournal braucht einen Elternordner",
                "Run journal needs a parent folder",
            ))
        })?;
        let parent = crate::local_fs::RootHandle::open(parent)?;
        let (file, payload) =
            read_store_payload(&path, MAX_RUN_JOURNAL_BYTES)?.ok_or_else(|| {
                invalid_data(tr(
                    "Laufjournal verschwand vor dem erneuten fsync",
                    "Run journal disappeared before the retry of fsync",
                ))
            })?;
        let actual: BidirectionalRunJournal =
            serde_json::from_slice(&payload).map_err(|error| {
                invalid_data(if is_en() {
                    format!("Run journal is corrupt: {error}")
                } else {
                    format!("Laufjournal ist beschädigt: {error}")
                })
            })?;
        actual.validate()?;
        if actual != *expected {
            return Err(invalid_data(tr(
                "Laufjournal änderte sich vor dem erneuten fsync",
                "Run journal changed before the retry of fsync",
            )));
        }
        #[cfg(unix)]
        {
            file.sync_all()?;
            crate::local_fs::sync_dir_beneath(&parent, parent.path())?;
        }
        #[cfg(windows)]
        {
            drop(file);
            crate::local_fs::sync_file_beneath(&parent, &store_child_path(&parent, &path)?)?;
        }
        if !parent.is_current()? || self.load_run_journal()? != Some(expected.clone()) {
            return Err(invalid_data(tr(
                "Laufjournal änderte sich während des erneuten fsync",
                "Run journal changed during the retry of fsync",
            )));
        }
        Ok(())
    }

    fn remove_run_journal(&self) -> io::Result<()> {
        let path = self.run_journal_path();
        remove_file_and_sync_parent_using(
            &path,
            |journal| std::fs::remove_file(journal),
            crate::os_io::sync_dir_if_supported,
        )
    }

    fn remove_run_journal_reconciled(&self, expected: &BidirectionalRunJournal) -> io::Result<()> {
        self.remove_run_journal_reconciled_using(
            expected,
            |journal| std::fs::remove_file(journal),
            crate::os_io::sync_dir_if_supported,
        )
    }

    fn remove_run_journal_reconciled_using(
        &self,
        expected: &BidirectionalRunJournal,
        remove_file: impl FnOnce(&Path) -> io::Result<()>,
        mut sync_parent: impl FnMut(&Path) -> io::Result<()>,
    ) -> io::Result<()> {
        let path = self.run_journal_path();
        let parent = path.parent().ok_or_else(|| {
            invalid_input(tr(
                "Laufjournal braucht einen Elternordner",
                "Run journal needs a parent folder",
            ))
        })?;
        let effect_error = match remove_file(&path) {
            Ok(()) => sync_parent(parent).err(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => sync_parent(parent).err(),
            Err(error) => Some(error),
        };
        let Some(effect_error) = effect_error else {
            return Ok(());
        };

        match self.load_run_journal() {
            Ok(None) => sync_parent(parent).map_err(|sync_error| {
                crate::coded_error(
                    io::ErrorKind::Other,
                    crate::ErrorCode::OutcomeUnclear,
                    if is_en() { format!(
                        "Run journal was removed, but the parent folder's durability is uncertain after retrying fsync: {effect_error}; {sync_error}"
                    ) } else { format!(
                        "Laufjournal ist entfernt, aber der Elternordner blieb nach erneutem fsync unklar: {effect_error}; {sync_error}"
                    ) },
                )
            }),
            Ok(Some(actual)) if actual == *expected => Err(effect_error),
            Ok(Some(_)) => Err(crate::coded_error(
                io::ErrorKind::Other,
                crate::ErrorCode::OutcomeUnclear,
                if is_en() { format!(
                    "Run journal changed during final cleanup: {effect_error}"
                ) } else { format!(
                    "Laufjournal änderte sich während des Abschluss-Cleanups: {effect_error}"
                ) },
            )),
            Err(read_error) => Err(crate::coded_error(
                io::ErrorKind::Other,
                crate::ErrorCode::OutcomeUnclear,
                if is_en() { format!(
                    "Final cleanup and journal readback both failed: {effect_error}; {read_error}"
                ) } else { format!(
                    "Abschluss-Cleanup und Journal-Readback schlugen fehl: {effect_error}; {read_error}"
                ) },
            )),
        }
    }
}

/// Der Lock liegt als zusätzliche Erweiterung direkt neben seiner Baseline. Damit
/// löst das Dateisystem `pair.json` und `Pair.json` genauso als gleich oder getrennt
/// auf wie die eigentliche Baseline. `with_extension` verarbeitet auch nicht als
/// UTF-8 darstellbare Namen ohne verlustbehaftete Umwandlung.
fn baseline_lock_path(path: &Path) -> io::Result<PathBuf> {
    path.parent().ok_or_else(|| {
        invalid_input(tr(
            "Baseline braucht einen Elternordner",
            "Baseline needs a parent folder",
        ))
    })?;
    path.file_name().ok_or_else(|| {
        invalid_input(tr(
            "Baseline braucht einen Dateinamen",
            "Baseline needs a file name",
        ))
    })?;
    if path.extension() != Some(std::ffi::OsStr::new("json"))
        || path.file_stem().is_none_or(std::ffi::OsStr::is_empty)
    {
        return Err(invalid_input(tr(
            "Baseline-Dateiname muss auf .json enden",
            "Baseline file name must end in .json",
        )));
    }
    Ok(path.with_extension("json.lock"))
}

/// Ein erfolgreiches `unlink` ist erst nach dem `fsync` des Elternordners dauerhaft.
/// Meldet dieser späte Schritt einen Fehler, findet der Wiederholversuch die Datei
/// bereits nicht mehr. Auch dieser erwartete `NotFound`-Fall muss den Elternordner
/// deshalb erneut synchronisieren.
fn remove_file_and_sync_parent_using(
    path: &Path,
    remove_file: impl FnOnce(&Path) -> io::Result<()>,
    sync_parent: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        invalid_input(tr(
            "Laufjournal braucht einen Elternordner",
            "Run journal needs a parent folder",
        ))
    })?;
    match remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    sync_parent(parent)
}

fn recovery_prefix(
    journal: &BidirectionalRunJournal,
    current_left: &TreeSnapshot,
    current_right: &TreeSnapshot,
) -> io::Result<usize> {
    let committed = journal
        .projections
        .iter()
        .take_while(|projection| projection.state == BidirectionalProjectionState::Committed)
        .count();
    let running = journal
        .projections
        .get(committed)
        .is_some_and(|projection| projection.state == BidirectionalProjectionState::Running);
    let maximum = committed + usize::from(running);
    // Fortsetzen darf auch noch ausstehende Projektionen nicht gegen geschützte
    // Quarantäneordner ausführen; beim Rollback zählt dagegen nur der Präfix.
    ensure_journal_prefix_avoids_quarantine(journal, journal.projections.len())?;
    observed_projection_prefix(journal, current_left, current_right, committed, maximum)
}

/// Auch bei einem gemischten Paar kann die lokale Seite einen Typwechsel
/// enthalten. Erst nach den Freigabe-, Root- und Baselineprüfungen aufrufen.
fn recover_type_change(
    store: &BaselineStore,
    journal: &mut BidirectionalRunJournal,
    left: &mut TreeSnapshot,
    right: &mut TreeSnapshot,
    endpoints: LocalEndpointPair<'_>,
) -> io::Result<()> {
    let scan = || {
        guarded_local_snapshots(
            endpoints.left_vfs,
            endpoints.left_root,
            endpoints.right_vfs,
            endpoints.right_root,
            endpoints.staging_guard,
        )
    };
    #[cfg(any(windows, test))]
    if windows_exchange::rewind(journal, endpoints, left, right)? {
        (*left, *right) = scan()?;
    }
    if journal.type_swap_step.is_some()
        && normalize_type_swap_step(store, journal, left, right, endpoints)?
    {
        (*left, *right) = scan()?;
    }
    Ok(())
}

fn normalize_type_swap_step(
    store: &BaselineStore,
    journal: &mut BidirectionalRunJournal,
    current_left: &TreeSnapshot,
    current_right: &TreeSnapshot,
    endpoints: LocalEndpointPair<'_>,
) -> io::Result<bool> {
    let LocalEndpointPair {
        staging_guard,
        left_vfs,
        left_root,
        right_vfs,
        right_root,
    } = endpoints;
    staging_guard.check(false, false)?;
    let Some(step) = journal.type_swap_step.clone() else {
        return Ok(false);
    };
    let ordinal = step.ordinal as usize;
    let projection = journal.projections.get(ordinal).ok_or_else(|| {
        invalid_data(tr(
            "Offener Typwechsel verweist auf keine Projektion",
            "Open type change does not refer to a projection",
        ))
    })?;
    let BidirectionalProjectionKind::TypeSwap {
        path,
        staging_path,
        direction,
    } = &projection.projection
    else {
        return Err(invalid_data(tr(
            "Offener Typwechsel verweist auf falsche Projektion",
            "Open type change refers to the wrong projection",
        )));
    };
    let (_, target_side) = direction_sides(*direction);
    if projection.state != BidirectionalProjectionState::Running
        || step.side != target_side
        || step.path != *path
        || step.staging_path != *staging_path
    {
        return Err(invalid_data(tr(
            "Offener Typwechsel ist nicht konsistent gebunden",
            "The bindings for the open type change are inconsistent",
        )));
    }
    let (vfs, root) = match target_side {
        EndpointSide::Left => (left_vfs, left_root),
        EndpointSide::Right => (right_vfs, right_root),
    };
    let relative = path.to_path_buf()?;
    let staging_relative = staging_path.to_path_buf()?;

    if snapshots_match_projection_prefix(journal, current_left, current_right, ordinal + 1)? {
        let _quarantine_lease =
            crate::quarantine::lease_quarantine_run(vfs, &step.quarantine_root, root)?;
        let base = step.quarantine_root.parent().ok_or_else(|| {
            invalid_data(tr(
                "Typwechsel-Quarantäne besitzt keinen Basisordner",
                "Quarantine for the type change has no base folder",
            ))
        })?;
        let run_id = step
            .quarantine_root
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| {
                invalid_data(tr(
                    "Typwechsel-Quarantäne besitzt keine Lauf-ID",
                    "Quarantine for the type change has no run ID",
                ))
            })?;
        let relative_text = relative.to_str().ok_or_else(|| {
            invalid_data(tr(
                "Typwechselpfad ist nicht verlustfrei UTF-8",
                "Path for the type change cannot be represented losslessly in UTF-8",
            ))
        })?;
        let entries = crate::quarantine::list_quarantine_entries_for_target(
            vfs,
            base,
            run_id,
            &None,
            Some(root),
        )?;
        if !entries
            .iter()
            .any(|entry| entry.relative_path == relative_text && entry.available)
        {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                tr(
                    "Typwechsel-Nachzustand besitzt keinen gebundenen Quarantäne-Eintrag",
                    "The resulting state of the type change has no bound quarantine entry",
                ),
            ));
        }
        sync_rollback_parents(
            vfs,
            &root.join(&staging_relative),
            &step.quarantine_root.join(&relative),
        )?;
        crate::quarantine::complete_quarantine_run(vfs, &step.quarantine_root)?;
        journal.type_swap_step = None;
        let projection = journal.projections.get_mut(ordinal).ok_or_else(|| {
            invalid_data(tr(
                "Typwechselprojektion verschwand",
                "Type change projection disappeared",
            ))
        })?;
        projection.state = BidirectionalProjectionState::Committed;
        projection.quarantine = Some(step.quarantine_root.to_string_lossy().into_owned());
        journal.refresh_digest()?;
        store.save_run_journal(journal)?;
        return Ok(false);
    }

    if snapshots_match_projection_prefix(journal, current_left, current_right, ordinal)? {
        let quarantine_lease =
            ensure_type_swap_quarantine_started(vfs, &step.quarantine_root, root)?;
        let base = step.quarantine_root.parent().ok_or_else(|| {
            invalid_data(tr(
                "Typwechsel-Quarantäne besitzt keinen Basisordner",
                "Quarantine for the type change has no base folder",
            ))
        })?;
        let run_id = step
            .quarantine_root
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| {
                invalid_data(tr(
                    "Typwechsel-Quarantäne besitzt keine Lauf-ID",
                    "Quarantine for the type change has no run ID",
                ))
            })?;
        // Vor der ersten Datenwirkung besitzt dieser Recoverypfad nur ein leeres
        // Pending-Manifest. Der Purge behält Manifest und Intent absichtlich als
        // sichtbaren Tombstone; ohne eine atomare bedingte Entfernung darf selbst
        // dieses recordlose Sidecar nicht pfadbasiert verschwinden.
        crate::quarantine::purge_quarantine_run_for_target_with_lease(
            &quarantine_lease,
            vfs,
            base,
            run_id,
            root,
        )?;
        journal.type_swap_step = None;
        journal.projections[ordinal].quarantine = None;
        journal.refresh_digest()?;
        store.save_run_journal(journal)?;
        return Ok(false);
    }

    ensure_journal_prefix_avoids_quarantine(journal, ordinal + 1)?;
    let (mut expected_left, mut expected_right) = expected_maps_after_prefix(journal, ordinal)?;
    let target = match target_side {
        EndpointSide::Left => &mut expected_left,
        EndpointSide::Right => &mut expected_right,
    };
    apply_type_swap_exchange_state(target, path, staging_path)?;
    let current_left_map = owned_snapshot_map(current_left);
    let current_right_map = owned_snapshot_map(current_right);
    if !protected_parents_unchanged(journal, current_left, current_right)
        || !semantic_maps_equal(&expected_left, &current_left_map)
        || !semantic_maps_equal(&expected_right, &current_right_map)
    {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            tr(
                "Offener Typwechsel entspricht keinem sicheren Vor-, Zwischen- oder Nachzustand",
                "Open type change matches no safe previous, intermediate, or resulting state",
            ),
        ));
    }
    let _quarantine_lease =
        crate::quarantine::lease_quarantine_run(vfs, &step.quarantine_root, root)?;

    // Im Zwischenzustand liegt der Gewinner bereits am Original und der Verlierer
    // am Stagingnamen. Der Rücktausch stellt den bestätigungsfähigen Vorzustand
    // wieder her. Windows protokolliert dafür die einzelnen Umbenennungen.
    let original = root.join(relative);
    let staging = root.join(staging_relative);
    staging_guard.check(false, false)?;
    #[cfg(not(target_os = "windows"))]
    vfs.rename_exchange(&original, &staging)
        .map_err(|error| bidirectional_effect_error(error, &[&original, &staging]))?;
    #[cfg(target_os = "windows")]
    {
        // Auch ältere Journale und ein Abbruch vor dem Quarantäne-Rename
        // brauchen vor dem Rücktausch einen dauerhaft gebundenen Tempnamen.
        let exchange = match step.exchange {
            Some(exchange) => exchange,
            None => {
                let exchange = windows_exchange::Exchange::prepare(vfs, &staging, &original)?;
                let saved = journal.type_swap_step.as_mut().expect("checked type swap");
                saved.phase = BidirectionalTypeSwapPhase::Exchange;
                saved.exchange = Some(exchange.clone());
                journal.refresh_digest()?;
                store.save_run_journal(journal)?;
                exchange
            }
        };
        exchange.run(vfs, &original, &staging, 3, 0, || {
            staging_guard.check(false, false)
        })?;
    }
    sync_rollback_parents(vfs, &original, &staging)?;
    let (restored_left, restored_right) =
        guarded_local_snapshots(left_vfs, left_root, right_vfs, right_root, staging_guard)?;
    if !snapshots_match_projection_prefix(journal, &restored_left, &restored_right, ordinal)? {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            tr(
                "Typwechsel-Zwischenzustand ließ sich nicht exakt zurücktauschen",
                "Could not exactly reverse the intermediate state of the type change",
            ),
        ));
    }
    journal.type_swap_step = None;
    journal.projections[ordinal].quarantine =
        Some(step.quarantine_root.to_string_lossy().into_owned());
    journal.refresh_digest()?;
    store.save_run_journal(journal)?;
    Ok(true)
}

fn apply_type_swap_exchange_state(
    target: &mut BTreeMap<BinaryRelativePath, SnapshotEntry>,
    path: &BinaryRelativePath,
    staging_path: &BinaryRelativePath,
) -> io::Result<()> {
    let original: Vec<_> = target
        .iter()
        .filter(|(candidate, _)| *candidate == path || binary_path_contains(path, candidate))
        .map(|(candidate, entry)| (candidate.clone(), entry.clone()))
        .collect();
    let staged: Vec<_> = target
        .iter()
        .filter(|(candidate, _)| {
            *candidate == staging_path || binary_path_contains(staging_path, candidate)
        })
        .map(|(candidate, entry)| (candidate.clone(), entry.clone()))
        .collect();
    if original.is_empty() || staged.is_empty() {
        return Err(invalid_data(tr(
            "Typwechsel-Zwischenzustand besitzt keinen vollständigen Namenstausch",
            "Intermediate state of the type change does not contain a complete name exchange",
        )));
    }
    target.retain(|candidate, _| {
        candidate != path
            && !binary_path_contains(path, candidate)
            && candidate != staging_path
            && !binary_path_contains(staging_path, candidate)
    });
    for (old, entry) in original {
        let new = if old == *path {
            staging_path.clone()
        } else {
            rebase_binary_path(&old, path, staging_path)?
        };
        target.insert(new, entry);
    }
    for (old, entry) in staged {
        let new = if old == *staging_path {
            path.clone()
        } else {
            rebase_binary_path(&old, staging_path, path)?
        };
        if target.insert(new, entry).is_some() {
            return Err(invalid_data(tr(
                "Typwechsel-Zwischenzustand kollidiert intern",
                "Intermediate state of the type change contains an internal collision",
            )));
        }
    }
    Ok(())
}

fn normalize_rollback_step(
    journal: &mut BidirectionalRunJournal,
    current_left: &TreeSnapshot,
    current_right: &TreeSnapshot,
    maximum: usize,
    endpoints: LocalEndpointPair<'_>,
) -> io::Result<usize> {
    let LocalEndpointPair {
        staging_guard,
        left_vfs,
        left_root,
        right_vfs,
        right_root,
    } = endpoints;
    staging_guard.check(false, false)?;
    let step = journal
        .rollback_step
        .clone()
        .ok_or_else(|| invalid_data(tr("Rollback-Schritt fehlt", "Rollback step is missing")))?;
    let ordinal = step.ordinal as usize;
    if ordinal >= maximum {
        return Err(invalid_data(tr(
            "Rollback-Schritt liegt außerhalb des committed Präfixes",
            "Rollback step is outside the committed prefix",
        )));
    }
    let units = projection_rollback_units(journal, ordinal)?;
    let unit_index = step.unit_index as usize;
    let delta = units.get(unit_index).ok_or_else(|| {
        invalid_data(tr(
            "Rollback-Schritt verweist auf keine Unterbaumeinheit",
            "Rollback step does not refer to a subtree unit",
        ))
    })?;
    if delta.path != step.path || delta.side != step.side {
        return Err(invalid_data(tr(
            "Rollback-Schritt passt nicht zur Projektion",
            "Rollback step does not match the projection",
        )));
    }
    let (vfs, root) = match delta.side {
        EndpointSide::Left => (left_vfs, left_root),
        EndpointSide::Right => (right_vfs, right_root),
    };
    if snapshots_match_rollback_units(journal, current_left, current_right, ordinal, unit_index)? {
        return Ok(ordinal + 1);
    }
    if snapshots_match_rollback_units(
        journal,
        current_left,
        current_right,
        ordinal,
        unit_index + 1,
    )? {
        sync_recovered_rollback_unit(vfs, root, journal, ordinal, delta)?;
        if unit_index + 1 == units.len() {
            journal.rollback_step = None;
            journal.projections[ordinal].state = BidirectionalProjectionState::Prepared;
            return Ok(ordinal);
        }
        journal.rollback_step = Some(rollback_step_for_unit(
            ordinal,
            unit_index + 1,
            &units[unit_index + 1],
        )?);
        return Ok(ordinal + 1);
    }
    if type_mismatch_delta(delta) {
        if snapshots_match_type_rollback_intermediate(
            journal,
            current_left,
            current_right,
            ordinal,
            false,
        )? {
            sync_recovered_rollback_unit(vfs, root, journal, ordinal, delta)?;
            journal
                .rollback_step
                .as_mut()
                .ok_or_else(|| {
                    invalid_data(tr(
                        "Typwechsel-Rollbackschritt verschwand",
                        "Rollback step for the type change disappeared",
                    ))
                })?
                .phase = BidirectionalRollbackPhase::ExchangeTypeNames;
            return Ok(ordinal + 1);
        }
        if snapshots_match_type_rollback_intermediate(
            journal,
            current_left,
            current_right,
            ordinal,
            true,
        )? {
            sync_recovered_rollback_unit(vfs, root, journal, ordinal, delta)?;
            let step = journal.rollback_step.as_mut().ok_or_else(|| {
                invalid_data(tr(
                    "Typwechsel-Rollbackschritt verschwand",
                    "Rollback step for the type change disappeared",
                ))
            })?;
            step.phase = BidirectionalRollbackPhase::QuarantineCurrent;
            #[cfg(any(windows, test))]
            {
                step.exchange = None;
            }
            return Ok(ordinal + 1);
        }
    }
    if !type_mismatch_delta(delta)
        && delta.before.is_some()
        && snapshots_match_rollback_without_unit(
            journal,
            current_left,
            current_right,
            ordinal,
            unit_index,
            delta.side,
            &delta.path,
        )?
    {
        let vfs = match delta.side {
            EndpointSide::Left => left_vfs,
            EndpointSide::Right => right_vfs,
        };
        let run_root = journal
            .rollback_quarantines
            .iter()
            .find(|quarantine| quarantine.side == delta.side)
            .map(|quarantine| &quarantine.run_root)
            .ok_or_else(|| {
                invalid_data(tr(
                    "Rollback-Zwischenzustand besitzt keine Quarantäne",
                    "Intermediate rollback state has no quarantine",
                ))
            })?;
        let backup = run_root.join(delta.path.to_path_buf()?);
        let (expected_left, expected_right) =
            expected_maps_after_rollback_units(journal, ordinal, unit_index)?;
        let expected = match delta.side {
            EndpointSide::Left => &expected_left,
            EndpointSide::Right => &expected_right,
        };
        verify_quarantined_subtree(vfs, &backup, &delta.path, expected)?;
        sync_recovered_rollback_unit(vfs, root, journal, ordinal, delta)?;
        journal
            .rollback_step
            .as_mut()
            .ok_or_else(|| {
                invalid_data(tr(
                    "Rollback-Schritt verschwand",
                    "Rollback step disappeared",
                ))
            })?
            .phase = BidirectionalRollbackPhase::RestorePrevious;
        return Ok(ordinal + 1);
    }
    Err(io::Error::new(
        io::ErrorKind::Interrupted,
        tr(
            "Offener Rollback-Schritt entspricht keinem sicheren Zwischenzustand",
            "Open rollback step does not match a safe intermediate state",
        ),
    ))
}

fn path_has_quarantine_component(path: &BinaryRelativePath) -> bool {
    path.0.iter().any(|component| {
        component.eq_ignore_ascii_case(crate::sync::exclude::QUARANTINE_DIR_NAME.as_bytes())
    })
}

pub(crate) fn baseline_has_quarantine_paths(baseline: &BidirectionalBaseline) -> bool {
    baseline
        .entries
        .iter()
        .any(|record| path_has_quarantine_component(&record.path))
        || baseline
            .tombstones
            .iter()
            .any(|item| path_has_quarantine_component(&item.path))
}

fn snapshot_has_legacy_quarantine_entries(snapshot: &TreeSnapshot) -> bool {
    snapshot.protected_parents.is_empty()
        && snapshot
            .entries
            .iter()
            .any(|record| path_has_quarantine_component(&record.path))
}

/// Normalisiert gespeicherte Journal-Snapshots aus älteren Versionen, in denen
/// `.doppeldecker-quarantine` noch regulär gescannt wurde (`protected_parents` leer),
/// auf dieselbe Lesesicht wie neue Scans — ohne den gespeicherten Digest zu ändern.
fn normalized_journal_snapshot_view(
    snapshot: &TreeSnapshot,
) -> (
    BTreeMap<BinaryRelativePath, SnapshotEntry>,
    BTreeSet<BinaryRelativePath>,
) {
    if !snapshot_has_legacy_quarantine_entries(snapshot) {
        return (
            owned_snapshot_map(snapshot),
            snapshot.protected_parents.clone(),
        );
    }
    let mut entries = BTreeMap::new();
    let mut protected_parents = BTreeSet::new();
    for record in &snapshot.entries {
        if let Some(pos) = record.path.0.iter().position(|component| {
            component.eq_ignore_ascii_case(crate::sync::exclude::QUARANTINE_DIR_NAME.as_bytes())
        }) {
            if pos > 0 {
                protected_parents.insert(BinaryRelativePath(record.path.0[..pos].to_vec()));
            }
            continue;
        }
        entries.insert(record.path.clone(), record.entry.clone());
    }
    (entries, protected_parents)
}

fn ensure_journal_prefix_avoids_quarantine(
    journal: &BidirectionalRunJournal,
    count: usize,
) -> io::Result<()> {
    let (_, left_protected) = normalized_journal_snapshot_view(&journal.left_snapshot);
    let (_, right_protected) = normalized_journal_snapshot_view(&journal.right_snapshot);
    for record in journal.projections.iter().take(count) {
        let touches_reserved = match &record.projection {
            BidirectionalProjectionKind::Copy { paths, .. }
            | BidirectionalProjectionKind::Delete { paths, .. } => {
                paths.iter().any(path_has_quarantine_component)
            }
            BidirectionalProjectionKind::TypeSwap {
                path, staging_path, ..
            } => path_has_quarantine_component(path) || path_has_quarantine_component(staging_path),
            BidirectionalProjectionKind::ConflictCopy {
                source_path,
                target_path,
                subtree,
                ..
            } => {
                path_has_quarantine_component(source_path)
                    || path_has_quarantine_component(target_path)
                    || subtree
                        .iter()
                        .any(|item| path_has_quarantine_component(&item.target_path))
            }
        };
        if touches_reserved {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                tr(
                    "Altjournal betrifft reservierte Sicherungspfade; unveränderte Läufe bitte verwerfen",
                    "An older journal affects reserved backup paths. Discard unchanged runs.",
                ),
            ));
        }
        match &record.projection {
            BidirectionalProjectionKind::Delete { paths, direction } => {
                let target_side = direction_sides(*direction).1;
                let protected = match target_side {
                    EndpointSide::Left => &left_protected,
                    EndpointSide::Right => &right_protected,
                };
                if paths.iter().any(|path| {
                    protected
                        .iter()
                        .any(|parent| parent == path || binary_path_contains(path, parent))
                }) {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        tr(
                            "Altjournal würde einen Ordner mit Sicherungen entfernen oder ersetzen; unveränderte Läufe bitte verwerfen",
                            "An older journal would remove or replace a folder containing backups. Discard unchanged runs.",
                        ),
                    ));
                }
            }
            BidirectionalProjectionKind::TypeSwap {
                path, direction, ..
            } => {
                let target_side = direction_sides(*direction).1;
                let protected = match target_side {
                    EndpointSide::Left => &left_protected,
                    EndpointSide::Right => &right_protected,
                };
                if protected
                    .iter()
                    .any(|parent| parent == path || binary_path_contains(path, parent))
                {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        tr(
                            "Altjournal würde einen Ordner mit Sicherungen entfernen oder ersetzen; unveränderte Läufe bitte verwerfen",
                            "An older journal would remove or replace a folder containing backups. Discard unchanged runs.",
                        ),
                    ));
                }
            }
            BidirectionalProjectionKind::Copy { .. }
            | BidirectionalProjectionKind::ConflictCopy { .. } => {}
        }
    }
    Ok(())
}

// Weder eine Projektion noch ihre Rücknahme darf Sicherungen verlagern.
// Die semantischen Dateikarten allein sehen diese reservierten Teilbäume nicht.
fn protected_parents_unchanged(
    journal: &BidirectionalRunJournal,
    left: &TreeSnapshot,
    right: &TreeSnapshot,
) -> bool {
    let (_, expected_left) = normalized_journal_snapshot_view(&journal.left_snapshot);
    let (_, expected_right) = normalized_journal_snapshot_view(&journal.right_snapshot);
    left.protected_parents == expected_left && right.protected_parents == expected_right
}

fn snapshots_match_rollback_without_unit(
    journal: &BidirectionalRunJournal,
    current_left: &TreeSnapshot,
    current_right: &TreeSnapshot,
    ordinal: usize,
    completed_units: usize,
    side: EndpointSide,
    path: &BinaryRelativePath,
) -> io::Result<bool> {
    let (mut expected_left, mut expected_right) =
        expected_maps_after_rollback_units(journal, ordinal, completed_units)?;
    let expected = match side {
        EndpointSide::Left => &mut expected_left,
        EndpointSide::Right => &mut expected_right,
    };
    expected.retain(|candidate, _| candidate != path && !binary_path_contains(path, candidate));
    Ok(
        protected_parents_unchanged(journal, current_left, current_right)
            && semantic_maps_equal(&expected_left, &owned_snapshot_map(current_left))
            && semantic_maps_equal(&expected_right, &owned_snapshot_map(current_right)),
    )
}

fn snapshots_match_projection_prefix(
    journal: &BidirectionalRunJournal,
    current_left: &TreeSnapshot,
    current_right: &TreeSnapshot,
    prefix: usize,
) -> io::Result<bool> {
    let (expected_left, expected_right) = expected_maps_after_prefix(journal, prefix)?;
    Ok(
        protected_parents_unchanged(journal, current_left, current_right)
            && semantic_maps_equal(&expected_left, &owned_snapshot_map(current_left))
            && semantic_maps_equal(&expected_right, &owned_snapshot_map(current_right)),
    )
}

fn snapshots_match_rollback_units(
    journal: &BidirectionalRunJournal,
    current_left: &TreeSnapshot,
    current_right: &TreeSnapshot,
    ordinal: usize,
    completed_units: usize,
) -> io::Result<bool> {
    let (expected_left, expected_right) =
        expected_maps_after_rollback_units(journal, ordinal, completed_units)?;
    Ok(
        protected_parents_unchanged(journal, current_left, current_right)
            && semantic_maps_equal(&expected_left, &owned_snapshot_map(current_left))
            && semantic_maps_equal(&expected_right, &owned_snapshot_map(current_right)),
    )
}

fn snapshots_match_type_rollback_intermediate(
    journal: &BidirectionalRunJournal,
    current_left: &TreeSnapshot,
    current_right: &TreeSnapshot,
    ordinal: usize,
    exchanged: bool,
) -> io::Result<bool> {
    let projection = journal.projections.get(ordinal).ok_or_else(|| {
        invalid_data(tr(
            "Typwechsel-Rollbackprojektion fehlt",
            "Rollback projection for the type change is missing",
        ))
    })?;
    let BidirectionalProjectionKind::TypeSwap {
        path,
        staging_path,
        direction,
    } = &projection.projection
    else {
        return Ok(false);
    };
    let (_, side) = direction_sides(*direction);
    let (before, after) = type_swap_before_after_maps(journal, ordinal, side)?;
    let (mut expected_left, mut expected_right) = expected_maps_after_prefix(journal, ordinal + 1)?;
    let target = match side {
        EndpointSide::Left => &mut expected_left,
        EndpointSide::Right => &mut expected_right,
    };
    if exchanged {
        replace_map_subtree(target, &before, path);
        insert_rebased_map_subtree(target, &after, path, staging_path)?;
    } else {
        insert_rebased_map_subtree(target, &before, path, staging_path)?;
    }
    Ok(
        protected_parents_unchanged(journal, current_left, current_right)
            && semantic_maps_equal(&expected_left, &owned_snapshot_map(current_left))
            && semantic_maps_equal(&expected_right, &owned_snapshot_map(current_right)),
    )
}

fn insert_rebased_map_subtree(
    target: &mut BTreeMap<BinaryRelativePath, SnapshotEntry>,
    source: &BTreeMap<BinaryRelativePath, SnapshotEntry>,
    old_root: &BinaryRelativePath,
    new_root: &BinaryRelativePath,
) -> io::Result<()> {
    for (path, entry) in source
        .iter()
        .filter(|(path, _)| *path == old_root || binary_path_contains(old_root, path))
    {
        let rebased = if path == old_root {
            new_root.clone()
        } else {
            rebase_binary_path(path, old_root, new_root)?
        };
        if target.insert(rebased, entry.clone()).is_some() {
            return Err(invalid_data(tr(
                "Typwechsel-Rollback-Staging kollidiert mit einem vorhandenen Pfad",
                "Staging for rollback of the type change collides with an existing path",
            )));
        }
    }
    Ok(())
}

fn expected_maps_after_rollback_units(
    journal: &BidirectionalRunJournal,
    ordinal: usize,
    completed_units: usize,
) -> io::Result<(
    BTreeMap<BinaryRelativePath, SnapshotEntry>,
    BTreeMap<BinaryRelativePath, SnapshotEntry>,
)> {
    let units = projection_rollback_units(journal, ordinal)?;
    if completed_units > units.len() {
        return Err(invalid_data(tr(
            "Rollback-Einheitenpräfix ist zu groß",
            "The rollback unit prefix is too large",
        )));
    }
    if matches!(
        journal
            .projections
            .get(ordinal)
            .map(|projection| &projection.projection),
        Some(BidirectionalProjectionKind::TypeSwap { .. })
    ) {
        return expected_maps_after_prefix(
            journal,
            if completed_units == 0 {
                ordinal + 1
            } else {
                ordinal
            },
        );
    }
    let (before_left, before_right) = expected_maps_after_prefix(journal, ordinal)?;
    let (mut current_left, mut current_right) = expected_maps_after_prefix(journal, ordinal + 1)?;
    let side = units
        .first()
        .ok_or_else(|| {
            invalid_data(tr(
                "Rollback-Projektion besitzt keine Einheiten",
                "Rollback projection has no units",
            ))
        })?
        .side;
    let (before, current) = match side {
        EndpointSide::Left => (&before_left, &mut current_left),
        EndpointSide::Right => (&before_right, &mut current_right),
    };
    for unit in units.iter().take(completed_units) {
        replace_map_subtree(current, before, &unit.path);
    }
    Ok((current_left, current_right))
}

fn replace_map_subtree(
    target: &mut BTreeMap<BinaryRelativePath, SnapshotEntry>,
    source: &BTreeMap<BinaryRelativePath, SnapshotEntry>,
    root: &BinaryRelativePath,
) {
    target.retain(|path, _| path != root && !binary_path_contains(root, path));
    for (path, entry) in source
        .iter()
        .filter(|(path, _)| *path == root || binary_path_contains(root, path))
    {
        target.insert(path.clone(), entry.clone());
    }
}

fn expected_maps_after_prefix(
    journal: &BidirectionalRunJournal,
    prefix: usize,
) -> io::Result<(
    BTreeMap<BinaryRelativePath, SnapshotEntry>,
    BTreeMap<BinaryRelativePath, SnapshotEntry>,
)> {
    if prefix > journal.projections.len() {
        return Err(invalid_data(tr(
            "Projektionspräfix ist zu groß",
            "Projection prefix is too large",
        )));
    }
    let (mut left, _) = normalized_journal_snapshot_view(&journal.left_snapshot);
    let (mut right, _) = normalized_journal_snapshot_view(&journal.right_snapshot);
    for projection in journal.projections.iter().take(prefix) {
        apply_projection_state(&projection.projection, &mut left, &mut right)?;
    }
    Ok((left, right))
}

fn observed_projection_prefix(
    journal: &BidirectionalRunJournal,
    current_left: &TreeSnapshot,
    current_right: &TreeSnapshot,
    minimum: usize,
    maximum: usize,
) -> io::Result<usize> {
    if minimum > maximum || maximum > journal.projections.len() {
        return Err(invalid_data(tr(
            "Recovery-Präfixgrenze ist ungültig",
            "Recovery prefix limit is invalid",
        )));
    }
    ensure_journal_prefix_avoids_quarantine(journal, maximum)?;
    if !protected_parents_unchanged(journal, current_left, current_right) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            tr(
                "Geschützte Sicherungsordner haben sich seit dem unterbrochenen Lauf verändert",
                "Protected backup folders changed since the interrupted run",
            ),
        ));
    }
    let (mut expected_left, _) = normalized_journal_snapshot_view(&journal.left_snapshot);
    let (mut expected_right, _) = normalized_journal_snapshot_view(&journal.right_snapshot);
    let current_left = owned_snapshot_map(current_left);
    let current_right = owned_snapshot_map(current_right);
    let mut matches = Vec::new();
    if minimum == 0
        && semantic_maps_equal(&expected_left, &current_left)
        && semantic_maps_equal(&expected_right, &current_right)
    {
        matches.push(0);
    }
    for (index, projection) in journal.projections.iter().enumerate() {
        apply_projection_state(
            &projection.projection,
            &mut expected_left,
            &mut expected_right,
        )?;
        let prefix = index + 1;
        if prefix >= minimum
            && prefix <= maximum
            && semantic_maps_equal(&expected_left, &current_left)
            && semantic_maps_equal(&expected_right, &current_right)
        {
            matches.push(prefix);
        }
        if prefix >= maximum {
            break;
        }
    }
    matches.into_iter().max().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::Interrupted,
            tr("Recovery-Bäume entsprechen weder dem gebundenen Vor- noch Nachzustand", "Recovery trees match neither the expected previous nor the expected resulting state"),
        )
    })
}

fn owned_snapshot_map(snapshot: &TreeSnapshot) -> BTreeMap<BinaryRelativePath, SnapshotEntry> {
    snapshot
        .entries
        .iter()
        .map(|record| (record.path.clone(), record.entry.clone()))
        .collect()
}

fn semantic_maps_equal(
    expected: &BTreeMap<BinaryRelativePath, SnapshotEntry>,
    actual: &BTreeMap<BinaryRelativePath, SnapshotEntry>,
) -> bool {
    expected.len() == actual.len()
        && expected.iter().all(|(path, entry)| {
            actual
                .get(path)
                .is_some_and(|actual| entry.semantically_equal(actual))
        })
}

fn first_pair_map_mismatch(
    expected_left: &BTreeMap<BinaryRelativePath, SnapshotEntry>,
    expected_right: &BTreeMap<BinaryRelativePath, SnapshotEntry>,
    actual_left: &BTreeMap<BinaryRelativePath, SnapshotEntry>,
    actual_right: &BTreeMap<BinaryRelativePath, SnapshotEntry>,
) -> String {
    first_map_mismatch(tr("links", "left"), expected_left, actual_left)
        .or_else(|| first_map_mismatch(tr("rechts", "right"), expected_right, actual_right))
        .unwrap_or_else(|| {
            tr(
                "Snapshots drifteten zwischen den Prüfungen",
                "Snapshots changed between checks",
            )
            .into()
        })
}

fn first_map_mismatch(
    side: &str,
    expected: &BTreeMap<BinaryRelativePath, SnapshotEntry>,
    actual: &BTreeMap<BinaryRelativePath, SnapshotEntry>,
) -> Option<String> {
    for path in expected.keys().chain(actual.keys()) {
        match (expected.get(path), actual.get(path)) {
            (Some(expected), Some(actual)) if !expected.semantically_equal(actual) => {
                return Some(if is_en() {
                    format!(
                        "{side} path {}, same type {}, same size {}, same contents {}, same metadata {}",
                        path.display_lossy(),
                        expected.kind == actual.kind,
                        expected.size == actual.size,
                        expected.content_digest == actual.content_digest,
                        expected.metadata_digest == actual.metadata_digest
                    )
                } else {
                    format!(
                        "{side} Pfad {}, Typ gleich {}, Größe gleich {}, Inhalt gleich {}, Metadaten gleich {}",
                        path.display_lossy(),
                        expected.kind == actual.kind,
                        expected.size == actual.size,
                        expected.content_digest == actual.content_digest,
                        expected.metadata_digest == actual.metadata_digest
                    )
                });
            }
            (Some(_), None) => {
                return Some(if is_en() {
                    format!("{side} path {} is missing", path.display_lossy())
                } else {
                    format!("{side} Pfad {} fehlt", path.display_lossy())
                });
            }
            (None, Some(_)) => {
                return Some(if is_en() {
                    format!("{side} path {} is unexpected", path.display_lossy())
                } else {
                    format!("{side} Pfad {} ist unerwartet", path.display_lossy())
                });
            }
            (Some(_), Some(_)) | (None, None) => {}
        }
    }
    None
}

fn apply_projection_state(
    projection: &BidirectionalProjectionKind,
    left: &mut BTreeMap<BinaryRelativePath, SnapshotEntry>,
    right: &mut BTreeMap<BinaryRelativePath, SnapshotEntry>,
) -> io::Result<()> {
    match projection {
        BidirectionalProjectionKind::ConflictCopy {
            source_path,
            target_path,
            source_side,
            target_side,
            subtree,
        } => {
            for (source_path, target_path) in std::iter::once((source_path, target_path)).chain(
                subtree
                    .iter()
                    .map(|entry| (&entry.source_path, &entry.target_path)),
            ) {
                let source = match source_side {
                    EndpointSide::Left => left.get(source_path),
                    EndpointSide::Right => right.get(source_path),
                }
                .cloned()
                .ok_or_else(|| {
                    invalid_data(tr(
                        "Journal-Konfliktquelle fehlt",
                        "Conflict source in the journal is missing",
                    ))
                })?;
                match target_side {
                    EndpointSide::Left => left.insert(target_path.clone(), source),
                    EndpointSide::Right => right.insert(target_path.clone(), source),
                };
            }
        }
        BidirectionalProjectionKind::Copy {
            direction, paths, ..
        } => {
            for path in paths {
                let source = match direction {
                    SyncDirection::LeftToRight => left.get(path),
                    SyncDirection::RightToLeft => right.get(path),
                }
                .cloned()
                .ok_or_else(|| {
                    invalid_data(tr(
                        "Journal-Kopierquelle fehlt",
                        "Copy source in the journal is missing",
                    ))
                })?;
                match direction {
                    SyncDirection::LeftToRight => right.insert(path.clone(), source),
                    SyncDirection::RightToLeft => left.insert(path.clone(), source),
                };
            }
        }
        BidirectionalProjectionKind::Delete { direction, paths } => {
            for path in paths {
                match direction {
                    SyncDirection::LeftToRight => right.remove(path),
                    SyncDirection::RightToLeft => left.remove(path),
                };
            }
        }
        BidirectionalProjectionKind::TypeSwap {
            path,
            staging_path,
            direction,
        } => {
            let target = match direction {
                SyncDirection::LeftToRight => right,
                SyncDirection::RightToLeft => left,
            };
            apply_type_swap_final_state(target, path, staging_path)?;
        }
    }
    Ok(())
}

fn apply_type_swap_final_state(
    target: &mut BTreeMap<BinaryRelativePath, SnapshotEntry>,
    path: &BinaryRelativePath,
    staging_path: &BinaryRelativePath,
) -> io::Result<()> {
    let staged: Vec<_> = target
        .iter()
        .filter(|(candidate, _)| {
            *candidate == staging_path || binary_path_contains(staging_path, candidate)
        })
        .map(|(candidate, entry)| (candidate.clone(), entry.clone()))
        .collect();
    if staged.is_empty() {
        return Err(invalid_data(tr(
            "Journal-Typwechsel besitzt keinen Staging-Unterbaum",
            "Journal type change has no staging subtree",
        )));
    }
    target.retain(|candidate, _| {
        candidate != path
            && !binary_path_contains(path, candidate)
            && candidate != staging_path
            && !binary_path_contains(staging_path, candidate)
    });
    for (staged_path, entry) in staged {
        let final_path = if staged_path == *staging_path {
            path.clone()
        } else {
            rebase_binary_path(&staged_path, staging_path, path)?
        };
        if target.insert(final_path, entry).is_some() {
            return Err(invalid_data(tr(
                "Journal-Typwechsel kollidiert mit einem gebundenen Zielpfad",
                "Journal type change collides with a bound target path",
            )));
        }
    }
    Ok(())
}

fn snapshots_semantically_equal(left: &TreeSnapshot, right: &TreeSnapshot) -> bool {
    left.entries.len() == right.entries.len()
        && left
            .entries
            .iter()
            .zip(&right.entries)
            .all(|(left, right)| {
                left.path == right.path && left.entry.semantically_equal(&right.entry)
            })
}

fn first_semantic_mismatch(left: &TreeSnapshot, right: &TreeSnapshot) -> String {
    let left = left.map();
    let right = right.map();
    for path in left.keys().chain(right.keys()) {
        match (left.get(path), right.get(path)) {
            (Some(left), Some(right)) if !left.semantically_equal(right) => {
                return if is_en() {
                    format!(
                        "Path {}, same type {}, same size {}, same contents {}, same metadata {}",
                        path.display_lossy(),
                        left.kind == right.kind,
                        left.size == right.size,
                        left.content_digest == right.content_digest,
                        left.metadata_digest == right.metadata_digest
                    )
                } else {
                    format!(
                        "Pfad {}, Typ gleich {}, Größe gleich {}, Inhalt gleich {}, Metadaten gleich {}",
                        path.display_lossy(),
                        left.kind == right.kind,
                        left.size == right.size,
                        left.content_digest == right.content_digest,
                        left.metadata_digest == right.metadata_digest
                    )
                };
            }
            (Some(_), None) => {
                return if is_en() {
                    format!("Path {} is missing on the right", path.display_lossy())
                } else {
                    format!("Pfad {} fehlt rechts", path.display_lossy())
                };
            }
            (None, Some(_)) => {
                return if is_en() {
                    format!("Path {} is missing on the left", path.display_lossy())
                } else {
                    format!("Pfad {} fehlt links", path.display_lossy())
                };
            }
            (Some(_), Some(_)) | (None, None) => {}
        }
    }
    tr(
        "Snapshots drifteten zwischen den beiden finalen Scans",
        "Snapshots changed between the two final scans",
    )
    .into()
}

fn skipped_paths(plan: &BidirectionalPlan) -> BTreeSet<BinaryRelativePath> {
    plan.actions
        .iter()
        .filter_map(|action| match action {
            BidirectionalAction::SkippedConflict { path, .. } => Some(path.clone()),
            _ => None,
        })
        .collect()
}

fn binary_path_contains(parent: &BinaryRelativePath, child: &BinaryRelativePath) -> bool {
    parent != child && parent.0.len() < child.0.len() && child.0.starts_with(parent.0.as_slice())
}

fn path_is_skipped(path: &BinaryRelativePath, skipped: &BTreeSet<BinaryRelativePath>) -> bool {
    skipped
        .iter()
        .any(|root| root == path || binary_path_contains(root, path))
}

fn snapshots_equal_except_skipped(
    left: &TreeSnapshot,
    right: &TreeSnapshot,
    plan: &BidirectionalPlan,
) -> bool {
    let skipped = skipped_paths(plan);
    let left_map = left.map();
    let right_map = right.map();
    left_map
        .keys()
        .chain(right_map.keys())
        .copied()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .all(|path| {
            path_is_skipped(path, &skipped)
                || match (left_map.get(path), right_map.get(path)) {
                    (Some(left), Some(right)) => left.semantically_equal(right),
                    (None, None) => true,
                    _ => false,
                }
        })
}

fn resolved_baseline_entries(
    previous: Option<&BidirectionalBaseline>,
    left: &TreeSnapshot,
    right: &TreeSnapshot,
    skipped: &BTreeSet<BinaryRelativePath>,
) -> io::Result<Vec<BaselineRecord>> {
    let left_map = left.map();
    let right_map = right.map();
    let mut entries: BTreeMap<BinaryRelativePath, SnapshotEntry> = BTreeMap::new();
    for path in left_map
        .keys()
        .chain(right_map.keys())
        .copied()
        .collect::<BTreeSet<_>>()
    {
        if path_is_skipped(path, skipped) {
            continue;
        }
        match (left_map.get(path), right_map.get(path)) {
            (Some(left), Some(right)) if left.semantically_equal(right) => {
                entries.insert(path.clone(), (*left).clone());
            }
            (None, None) => {}
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    tr(
                        "Nicht übersprungener Pfad ist nach dem Lauf nicht identisch",
                        "A path that was not skipped differs after the run",
                    ),
                ));
            }
        }
    }
    if let Some(previous) = previous {
        // Skip bedeutet echte partielle Fortschreibung: Für diesen Unterbaum bleibt
        // exakt die alte gemeinsame Wahrheit bestehen, nicht eine der Konfliktseiten.
        // Reservierte Quarantänepfade aus Alt-Baselines werden nie übernommen.
        for record in &previous.entries {
            if !path_has_quarantine_component(&record.path)
                && path_is_skipped(&record.path, skipped)
            {
                entries.insert(record.path.clone(), record.entry.clone());
            }
        }
    }
    Ok(entries
        .into_iter()
        .map(|(path, entry)| BaselineRecord { path, entry })
        .collect())
}

fn baseline_from_resolved_snapshots(
    pair_id: PairId,
    left_binding: EndpointBinding,
    right_binding: EndpointBinding,
    left: &TreeSnapshot,
    right: &TreeSnapshot,
    plan: &BidirectionalPlan,
) -> io::Result<BidirectionalBaseline> {
    left.validate()?;
    right.validate()?;
    validate_binding_matches_snapshot(&left_binding, left)?;
    validate_binding_matches_snapshot(&right_binding, right)?;
    if initial_one_sided_skipped_path(plan).is_some() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            tr(
                "Einseitig übersprungene Erstkonflikte können keine sichere Baseline bilden",
                "Skipped one-sided initial conflicts cannot form a safe baseline",
            ),
        ));
    }
    if left.metadata_profile != right.metadata_profile
        || !snapshots_equal_except_skipped(left, right, plan)
    {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            tr(
                "Erstbaseline enthält einen nicht entschiedenen Unterschied",
                "The first baseline contains an unresolved difference",
            ),
        ));
    }
    let skipped = skipped_paths(plan);
    let mut baseline = BidirectionalBaseline {
        version: BASELINE_VERSION,
        pair_id,
        generation: 1,
        left_binding,
        right_binding,
        metadata_profile: left.metadata_profile,
        entries: resolved_baseline_entries(None, left, right, &skipped)?,
        tombstones: Vec::new(),
        body_digest: [0; 32],
    };
    baseline.body_digest = baseline.canonical_digest()?;
    baseline.validate()?;
    Ok(baseline)
}

fn validate_binding_matches_snapshot(
    binding: &EndpointBinding,
    snapshot: &TreeSnapshot,
) -> io::Result<()> {
    let actual = match binding {
        EndpointBinding::Local(_) => EndpointBinding::local(&snapshot.root_identity)?,
        EndpointBinding::Sftp(value)
        | EndpointBinding::Ftps(value)
        | EndpointBinding::WebDav(value)
        | EndpointBinding::Smb(value) => {
            EndpointBinding::remote(&snapshot.root_identity, value.account_digest)?
        }
    };
    let legacy_match = legacy_endpoint_bindings(&snapshot.root_identity, binding)?
        .iter()
        .any(|candidate| candidate == binding);
    if &actual != binding && !legacy_match {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            tr(
                "Endpunktbindung passt nicht zur gehaltenen Snapshot-Wurzel",
                "Endpoint binding does not match the held snapshot root",
            ),
        ));
    }
    Ok(())
}

fn legacy_endpoint_bindings(
    identity: &RootIdentity,
    expected: &EndpointBinding,
) -> io::Result<Vec<EndpointBinding>> {
    let account_digest = match expected {
        EndpointBinding::Ftps(value) | EndpointBinding::WebDav(value)
            if value.schema_version == 1 =>
        {
            value.account_digest
        }
        _ => return Ok(Vec::new()),
    };
    let candidates = match identity {
        RootIdentity::Ftps(value) => {
            let mut out = vec![EndpointBinding::Ftps(RemoteEndpointBinding {
                schema_version: 1,
                canonical_root: value.virtual_root.clone(),
                account_digest,
                public_identity_digest: serializable_digest(&(1_u32, "ftps", &value.server))?,
            })];
            if value.server.legacy_welcome_digest != [0; 32]
                && value.server.legacy_welcome_digest != value.server.welcome_digest
            {
                let mut server = value.server.clone();
                server.welcome_digest = server.legacy_welcome_digest;
                out.push(EndpointBinding::Ftps(RemoteEndpointBinding {
                    schema_version: 1,
                    canonical_root: value.virtual_root.clone(),
                    account_digest,
                    public_identity_digest: serializable_digest(&(1_u32, "ftps", &server))?,
                }));
            }
            out
        }
        RootIdentity::WebDav(value) => {
            if value.server.account_digest != account_digest {
                return Ok(Vec::new());
            }
            let mut out = vec![EndpointBinding::WebDav(RemoteEndpointBinding {
                schema_version: 1,
                canonical_root: value.virtual_root.clone(),
                account_digest,
                public_identity_digest: serializable_digest(&(1_u32, "webdav", &value.server))?,
            })];
            for digest in &value.server.legacy_server_header_digests {
                if *digest == value.server.server_header_digest {
                    continue;
                }
                let mut server = value.server.clone();
                server.server_header_digest = *digest;
                out.push(EndpointBinding::WebDav(RemoteEndpointBinding {
                    schema_version: 1,
                    canonical_root: value.virtual_root.clone(),
                    account_digest,
                    public_identity_digest: serializable_digest(&(1_u32, "webdav", &server))?,
                }));
            }
            out
        }
        _ => Vec::new(),
    };
    Ok(candidates)
}

fn bindings_match_same_snapshot(
    persisted: &EndpointBinding,
    current: &EndpointBinding,
    snapshot: &TreeSnapshot,
) -> io::Result<bool> {
    if persisted == current {
        return Ok(true);
    }

    // Nur FTPS und WebDAV haben ihr Bindungsschema geändert. Konto und Root
    // bleiben dabei unverändert; ausschließlich der Digest derselben frisch
    // authentisierten Serveridentität darf zwischen Schema 1 und 2 abweichen.
    // Würden wir hier bloß dieselbe Enum-Variante verlangen, wären insbesondere
    // SFTP- und FTPS-Bindungen verschiedener Konten jeweils für sich gegen den
    // Server-Snapshot gültig und würden anschließend fälschlich als gleich gelten.
    let is_supported_migration = match (persisted, current) {
        (EndpointBinding::Ftps(old), EndpointBinding::Ftps(new))
        | (EndpointBinding::WebDav(old), EndpointBinding::WebDav(new)) => {
            old.schema_version == 1
                && new.schema_version == 2
                && old.canonical_root == new.canonical_root
                && old.account_digest == new.account_digest
        }
        _ => false,
    };
    if !is_supported_migration {
        return Ok(false);
    }
    validate_binding_matches_snapshot(persisted, snapshot)?;
    validate_binding_matches_snapshot(current, snapshot)?;
    Ok(true)
}

fn validate_records(records: &[SnapshotRecord]) -> io::Result<()> {
    for record in records {
        record.path.validate()?;
        record.entry.validate()?;
    }
    if records.windows(2).any(|pair| pair[0].path >= pair[1].path) {
        return Err(invalid_data(tr(
            "Snapshot-Pfade sind nicht eindeutig sortiert",
            "Snapshot paths are not sorted or contain duplicates",
        )));
    }
    Ok(())
}

fn validate_baseline_records(records: &[BaselineRecord]) -> io::Result<()> {
    for record in records {
        record.path.validate()?;
        record.entry.validate()?;
    }
    if records.windows(2).any(|pair| pair[0].path >= pair[1].path) {
        return Err(invalid_data(tr(
            "Baseline-Pfade sind nicht eindeutig sortiert",
            "Baseline paths are not sorted or contain duplicates",
        )));
    }
    Ok(())
}

fn validate_tombstones(tombstones: &[Tombstone], entries: &[BaselineRecord]) -> io::Result<()> {
    for tombstone in tombstones {
        tombstone.path.validate()?;
        if tombstone.baseline_generation == 0 || tombstone.previous_entry_digest == [0; 32] {
            return Err(invalid_data(tr(
                "Tombstone ist unvollständig",
                "Tombstone is incomplete",
            )));
        }
    }
    if tombstones
        .windows(2)
        .any(|pair| pair[0].path >= pair[1].path)
        || tombstones.iter().any(|item| {
            entries
                .binary_search_by(|entry| entry.path.cmp(&item.path))
                .is_ok()
        })
    {
        return Err(invalid_data(tr(
            "Tombstones sind doppelt oder überlappen Baseline-Einträge",
            "Tombstones are duplicated or overlap baseline entries",
        )));
    }
    Ok(())
}

fn encode_path(hash: &mut blake3::Hasher, path: &BinaryRelativePath) {
    hash.update(&(path.0.len() as u64).to_be_bytes());
    for component in &path.0 {
        hash.update(&(component.len() as u64).to_be_bytes());
        hash.update(component);
    }
}

fn encode_optional_bytes(hash: &mut blake3::Hasher, value: Option<&[u8]>) {
    match value {
        Some(value) => {
            hash.update(&[1]);
            hash.update(&(value.len() as u64).to_be_bytes());
            hash.update(value);
        }
        None => {
            hash.update(&[0]);
        }
    }
}

fn metadata_profile_byte(profile: MetadataProfile) -> u8 {
    match profile {
        MetadataProfile::Portable => 1,
        MetadataProfile::NativeStrict => 2,
        MetadataProfile::NativeBestEffort => 3,
    }
}

fn invalid_data(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

fn invalid_input(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

#[cfg(test)]
#[test]
fn englische_kopien_und_konfliktpfade_behalten_erweiterung_und_seite() {
    crate::i18n::with_language(crate::i18n::UiLang::En, || {
        let path = BinaryRelativePath(vec![b"notes.txt".to_vec()]);
        for (generated, prefix) in [
            (generate_file_copy_path(&path), "notes (Copy "),
            (
                generate_conflict_path(&path, EndpointSide::Left),
                "notes (Conflict left ",
            ),
            (
                generate_conflict_path(&path, EndpointSide::Right),
                "notes (Conflict right ",
            ),
        ] {
            let name = generated.unwrap().display_lossy();
            assert!(name.starts_with(prefix), "{name}");
            assert!(name.ends_with(").txt"), "{name}");
        }
    });
}

#[cfg(test)]
#[path = "bidirectional/tests.rs"]
mod tests;
