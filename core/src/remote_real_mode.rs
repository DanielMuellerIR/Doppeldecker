//! Nicht serialisierbarer Realmodus für lokale↔Remote-Synchronisation.
//!
//! Der Aufbau entspricht dem lokalen Vertrag: vollständige Listings, exakte Root-
//! Identitäten, Restore-Probe, Platzbilanz, Zufallsphrase, zehn Minuten gültiges
//! Einmal-Permit und lokales append-only Audit. Ein SFTP-Reconnect ändert die gebundene
//! Sitzungsgeneration und verwirft damit Vorbereitung und Permit.

use crate::i18n::{is_en, tr};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::atomic_file::{hash_vfs_file, sibling_candidate, sync_rename_parents};
use crate::error::{coded_error, with_recovery_context, ErrorCode};
use crate::progress::{Cancel, Progress};
use crate::real_mode::{
    bind_capabilities_digest, binding_digest, build_listing_proof, confirmation_mismatch,
    confirmation_phrase, create_real_audit_context, create_real_permit, ensure_quarantine_root,
    ensure_same_mount, execute_real_with_audit_detailed, impact_for_plan, plan_drift,
    reserve_quarantine_run_name, run_restore_probe as run_local_restore_probe, validate_real_plan,
    validate_real_target, RealAuditContext, RealAuditExecutionSuccess, RealAuditRun,
    RealPermitRequest, RealRunPreview, REAL_PERMIT_LIFETIME,
};
use crate::remote::combine_probe_outcome;
use crate::remote_rename::{ProviderRenameCapabilities, RenameReport};
use crate::sync::{self, Compare, Safety, SyncMode, SyncOptions, SyncPlan, SyncStats};
use crate::vfs::{
    BoundParentsRenameRequest, ConditionalContentReplaceRequest, Entry, MutationFailure,
    ProofListEntry,
};
use crate::{
    FtpsVfs, LocalVfs, RemoteCapabilities, SftpReadSecurity, SftpVfs, SmbVfs, Vfs, WebDavVfs,
};

enum RunVfs {
    Local(Box<LocalVfs>),
    Projected(Arc<dyn Vfs>),
    Sftp(Arc<SftpVfs>),
    Ftps(Arc<FtpsVfs>),
    WebDav(Arc<WebDavVfs>),
    Smb(Arc<SmbVfs>),
}

impl RunVfs {
    fn as_vfs(&self) -> &dyn Vfs {
        match self {
            Self::Local(vfs) => vfs.as_ref(),
            Self::Projected(vfs) => vfs.as_ref(),
            Self::Sftp(vfs) => vfs.as_ref(),
            Self::Ftps(vfs) => vfs.as_ref(),
            Self::WebDav(vfs) => vfs.as_ref(),
            Self::Smb(vfs) => vfs.as_ref(),
        }
    }

    fn sftp(&self) -> Option<&SftpVfs> {
        match self {
            Self::Sftp(vfs) => Some(vfs.as_ref()),
            Self::Local(_)
            | Self::Projected(_)
            | Self::Ftps(_)
            | Self::WebDav(_)
            | Self::Smb(_) => None,
        }
    }

    fn smb(&self) -> Option<&SmbVfs> {
        match self {
            Self::Smb(vfs) => Some(vfs.as_ref()),
            Self::Local(_)
            | Self::Projected(_)
            | Self::Sftp(_)
            | Self::Ftps(_)
            | Self::WebDav(_) => None,
        }
    }

    fn ftps(&self) -> Option<&FtpsVfs> {
        match self {
            Self::Ftps(vfs) => Some(vfs.as_ref()),
            Self::Local(_)
            | Self::Projected(_)
            | Self::Sftp(_)
            | Self::WebDav(_)
            | Self::Smb(_) => None,
        }
    }

    fn webdav(&self) -> Option<&WebDavVfs> {
        match self {
            Self::WebDav(vfs) => Some(vfs.as_ref()),
            Self::Local(_) | Self::Projected(_) | Self::Sftp(_) | Self::Ftps(_) | Self::Smb(_) => {
                None
            }
        }
    }

    fn probe_target_add_only(
        &self,
        target_root: &Path,
    ) -> io::Result<Option<crate::RemoteCapabilities>> {
        match self {
            Self::Sftp(vfs) => vfs.probe_add_only_capabilities_at(target_root).map(Some),
            Self::Ftps(vfs) => vfs.probe_add_only_capabilities_at(target_root).map(Some),
            Self::WebDav(vfs) => vfs.probe_add_only_capabilities_at(target_root).map(Some),
            Self::Smb(vfs) => vfs.probe_add_only_capabilities_at(target_root).map(Some),
            Self::Local(_) | Self::Projected(_) => Ok(None),
        }
    }

    fn probe_target_entry_delete(&self, target_root: &Path) -> io::Result<()> {
        match self {
            Self::Sftp(vfs) => require_quarantine_purge_contract(
                vfs.probe_delete_capability_at(target_root)?,
                "SFTP",
            ),
            Self::Smb(vfs) => require_quarantine_purge_contract(
                vfs.probe_delete_capability_at(target_root)?,
                "SMB",
            ),
            Self::Local(_) | Self::Projected(_) | Self::Ftps(_) | Self::WebDav(_) => Ok(()),
        }
    }

    fn remote_generation(&self) -> Option<u64> {
        match self {
            Self::Sftp(vfs) => Some(vfs.session_generation()),
            Self::Ftps(vfs) => Some(vfs.session_generation()),
            Self::WebDav(vfs) => Some(vfs.session_generation()),
            Self::Smb(vfs) => Some(vfs.session_generation()),
            Self::Local(_) | Self::Projected(_) => None,
        }
    }

    fn is_webdav(&self) -> bool {
        matches!(self, Self::WebDav(_))
    }

    fn is_projected(&self) -> bool {
        matches!(self, Self::Projected(_))
    }

    fn uses_local_restore_probe(&self) -> bool {
        matches!(self, Self::Local(_) | Self::Projected(_))
    }

    fn kind(&self) -> ProviderKind {
        match self {
            Self::Local(_) | Self::Projected(_) => ProviderKind::Local,
            Self::Sftp(_) => ProviderKind::Sftp,
            Self::Ftps(_) => ProviderKind::Ftps,
            Self::WebDav(_) => ProviderKind::WebDav,
            Self::Smb(_) => ProviderKind::Smb,
        }
    }

    fn current_transfer_capabilities(&self) -> ProviderTransferCapabilities {
        match self {
            Self::Local(_) | Self::Projected(_) => ProviderTransferCapabilities::local(),
            Self::Sftp(vfs) => {
                ProviderTransferCapabilities::remote(self.kind(), vfs.capabilities())
            }
            Self::Ftps(vfs) => {
                ProviderTransferCapabilities::remote(self.kind(), vfs.capabilities())
            }
            Self::WebDav(vfs) => {
                ProviderTransferCapabilities::remote(self.kind(), vfs.capabilities())
            }
            Self::Smb(vfs) => ProviderTransferCapabilities::remote(self.kind(), vfs.capabilities()),
        }
    }
}

fn cleanup_probe_quarantine_root(
    vfs: &dyn Vfs,
    parent: &Path,
    base: &Path,
    proof: Option<&ProofListEntry>,
) -> io::Result<()> {
    let Some(proof) = proof else {
        return Ok(());
    };
    // Der Name kann nach der Anlage ausgetauscht werden. Deshalb darf hier weder
    // ein getrenntes `stat` noch ein pfadbasiertes `remove_dir` entscheiden.
    vfs.remove_if_matches(base, proof).map_err(|error| {
        with_recovery_context(
            coded_error(
                error.kind(),
                ErrorCode::OutcomeUnclear,
                if is_en() { format!(
                    "The quarantine folder created for the probe was left at {} for recovery: {error}",
                    base.display()
                ) } else { format!(
                    "Der nur für die Probe angelegte Quarantäneordner blieb zur Wiederherstellung unter {} stehen: {error}",
                    base.display()
                ) },
            ),
            &[&error],
            &[base],
        )
    })?;
    vfs.sync_dir(parent).map_err(|error| {
        with_recovery_context(
            coded_error(
                error.kind(),
                ErrorCode::OutcomeUnclear,
                if is_en() { format!(
                    "The probe folder {} was removed conditionally, but its parent folder could not be confirmed as durable. The name may reappear after a crash: {error}",
                    base.display()
                ) } else { format!(
                    "Der Probeordner {} wurde bedingt entfernt, aber sein Elternordner konnte nicht bestätigt werden. Der Name kann nach einem Absturz wieder sichtbar sein: {error}",
                    base.display()
                ) },
            ),
            &[&error],
            &[base],
        )
    })
}

#[derive(Debug)]
struct BoundProbeQuarantineRoot {
    path: PathBuf,
    identity: ProofListEntry,
}

fn same_probe_proof(left: &ProofListEntry, right: &ProofListEntry) -> bool {
    let stable_identity = match (&left.provider_token, &right.provider_token) {
        (Some(left), Some(right)) => left == right,
        (None, None)
            if left.entry.device.is_some()
                && left.entry.inode.is_some()
                && right.entry.device.is_some()
                && right.entry.inode.is_some() =>
        {
            left.entry.device == right.entry.device && left.entry.inode == right.entry.inode
        }
        (None, None) => {
            left.entry.size == right.entry.size
                && left.entry.mtime == right.entry.mtime
                && left.entry.mode == right.entry.mode
        }
        _ => false,
    };
    stable_identity
        && left.raw_name == right.raw_name
        && left.entry.name == right.entry.name
        && left.entry.is_dir == right.entry.is_dir
        && left.entry.is_file == right.entry.is_file
        && left.entry.is_symlink == right.entry.is_symlink
}

fn listed_bound_probe_directory(
    vfs: &dyn Vfs,
    parent: &Path,
    directory: &Path,
    role: &str,
) -> io::Result<Option<ProofListEntry>> {
    let name = directory
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| {
            coded_error(
                io::ErrorKind::InvalidData,
                ErrorCode::InvalidData,
                if is_en() {
                    format!("The {role} cannot be represented unambiguously in UTF-8")
                } else {
                    format!("Der {role} ist nicht eindeutig als UTF-8 darstellbar")
                },
            )
        })?;
    let listing = vfs.list_complete(parent).map_err(|error| {
        coded_error(
            error.kind(),
            ErrorCode::InvalidData,
            if is_en() { format!(
                "A complete listing of the parent of {} could not be bound without symlinks: {error}",
                directory.display()
            ) } else { format!(
                "Der Elternbestand von {} konnte nicht vollständig und symlinkfrei gebunden werden: {error}",
                directory.display()
            ) },
        )
    })?;
    crate::real_mode::require_complete_safe_listing(
        &listing,
        &if is_en() {
            format!("Bound parent listing for {}", directory.display())
        } else {
            format!("Gebundener Elternbestand für {}", directory.display())
        },
    )?;
    let mut matches = listing.entries.into_iter().filter(|entry| {
        entry.raw_name == name.as_bytes() || entry.entry.name.eq_ignore_ascii_case(name)
    });
    let Some(found) = matches.next() else {
        return Ok(None);
    };
    if matches.next().is_some() || found.entry.is_symlink || !found.entry.is_dir {
        return Err(coded_error(
            io::ErrorKind::InvalidData,
            ErrorCode::InvalidData,
            if is_en() {
                format!(
                    "The {role} is not an unambiguous folder free of symlinks: {}",
                    directory.display()
                )
            } else {
                format!(
                    "Der {role} ist kein eindeutiger, symlinkfreier Ordner: {}",
                    directory.display()
                )
            },
        ));
    }
    Ok(Some(found))
}

fn listed_bound_probe_file(
    vfs: &dyn Vfs,
    parent: &Path,
    file: &Path,
) -> io::Result<ProofListEntry> {
    let name = file
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| {
            invalid(tr(
                "Restore-Probenname ist nicht eindeutig als UTF-8 darstellbar",
                "The restore probe name cannot be represented unambiguously in UTF-8",
            ))
        })?;
    let listing = vfs.list_complete(parent)?;
    crate::real_mode::require_complete_safe_listing(
        &listing,
        &if is_en() {
            format!("Bound parent listing for {}", file.display())
        } else {
            format!("Gebundener Elternbestand für {}", file.display())
        },
    )?;
    let mut matches = listing.entries.into_iter().filter(|entry| {
        entry.raw_name == name.as_bytes() || entry.entry.name.eq_ignore_ascii_case(name)
    });
    let found = matches.next().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            if is_en() {
                format!(
                    "The restore probe is missing after the conditional manifest update: {}",
                    file.display()
                )
            } else {
                format!("Restore-Probe fehlt nach Manifest-CAS: {}", file.display())
            },
        )
    })?;
    if matches.next().is_some()
        || found.entry.is_symlink
        || !found.entry.is_file
        || found.entry.is_dir
    {
        return Err(invalid(if is_en() {
            format!(
                "The restore probe is not an unambiguous file free of symlinks: {}",
                file.display()
            )
        } else {
            format!(
                "Restore-Probe ist keine eindeutige, symlinkfreie Datei: {}",
                file.display()
            )
        }));
    }
    Ok(found)
}

fn listed_probe_quarantine_root(
    vfs: &dyn Vfs,
    parent: &Path,
    base: &Path,
) -> io::Result<Option<ProofListEntry>> {
    listed_bound_probe_directory(
        vfs,
        parent,
        base,
        tr("Probe-Quarantäneroot", "probe quarantine root"),
    )
}

fn bind_restore_target_root(vfs: &dyn Vfs, target: &Path) -> io::Result<ProofListEntry> {
    let parent = target.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::Unsupported,
            if is_en() {
                format!(
                    "The restore destination root {} has no parent folder that can be bound",
                    target.display()
                )
            } else {
                format!(
                    "Der Restore-Zielroot {} besitzt keinen bindbaren Elternordner",
                    target.display()
                )
            },
        )
    })?;
    listed_bound_probe_directory(vfs, parent, target, tr("Restore-Zielroot", "restore destination root"))?.ok_or_else(|| {
        coded_error(
            io::ErrorKind::NotFound,
            ErrorCode::OutcomeUnclear,
            if is_en() { format!(
                "The identity of the restore destination root could not be verified before the probe: {}",
                target.display()
            ) } else { format!(
                "Der Restore-Zielroot konnte vor der Probe nicht identitätsgebunden werden: {}",
                target.display()
            ) },
        )
    })
}

fn ensure_probe_quarantine_root(
    vfs: &dyn Vfs,
    parent: &Path,
    base: &Path,
) -> io::Result<BoundProbeQuarantineRoot> {
    if let Some(identity) = listed_probe_quarantine_root(vfs, parent, base)? {
        return Ok(BoundProbeQuarantineRoot {
            path: base.to_path_buf(),
            identity,
        });
    }
    match vfs.create_dir_with_removal_proof(base) {
        Ok(Some(proof)) => {
            let proof = proof_at(proof, base)?;
            match vfs.sync_dir(parent) {
                Ok(()) => {
                    let rebound = listed_probe_quarantine_root(vfs, parent, base);
                    let identity = match rebound {
                        Ok(Some(current)) if same_probe_proof(&current, &proof) => current,
                        Ok(_) => {
                            let error = io::Error::new(
                                io::ErrorKind::AlreadyExists,
                                tr("der sichtbare Name stimmt nicht mehr mit dem Erzeugungsbeleg überein", "the visible name no longer matches the creation record"),
                            );
                            let original = coded_error(
                                io::ErrorKind::Other,
                                ErrorCode::OutcomeUnclear,
                                if is_en() {
                                    format!(
                                    "After syncing its parent, the new probe folder no longer matched its creation record ({error}). Recovery path: {}",
                                    base.display()
                                )
                                } else {
                                    format!(
                                    "Der neu angelegte Probeordner ließ sich nach dem Parent-Sync nicht mehr an seinen Erzeugungsbeleg binden ({error}). Recoverypfad: {}",
                                    base.display()
                                )
                                },
                            );
                            let cleanup =
                                cleanup_probe_quarantine_root(vfs, parent, base, Some(&proof));
                            let original = with_recovery_context(original, &[&error], &[base]);
                            return combine_probe_outcome(
                                tr("Quarantäne", "quarantine"),
                                Err(original),
                                cleanup,
                                &base.to_string_lossy(),
                            );
                        }
                        Err(error) => {
                            let original = coded_error(
                                io::ErrorKind::Other,
                                ErrorCode::OutcomeUnclear,
                                if is_en() {
                                    format!(
                                    "The new probe folder could not be read back completely after syncing its parent ({error}). Recovery path: {}",
                                    base.display()
                                )
                                } else {
                                    format!(
                                    "Der neu angelegte Probeordner konnte nach dem Parent-Sync nicht mehr vollständig zurückgelesen werden ({error}). Recoverypfad: {}",
                                    base.display()
                                )
                                },
                            );
                            let cleanup =
                                cleanup_probe_quarantine_root(vfs, parent, base, Some(&proof));
                            let original = with_recovery_context(original, &[&error], &[base]);
                            return combine_probe_outcome(
                                tr("Quarantäne", "quarantine"),
                                Err(original),
                                cleanup,
                                &base.to_string_lossy(),
                            );
                        }
                    };
                    Ok(BoundProbeQuarantineRoot {
                        path: base.to_path_buf(),
                        identity,
                    })
                }
                Err(sync_error) => {
                    // Der Ordner ist bereits sichtbar und sein bei der Anlage
                    // gebundener Beleg darf bei einem Parent-Sync-Fehler nicht
                    // verloren gehen. Nur dieser Beleg darf den Cleanup auslösen.
                    let original = coded_error(
                        sync_error.kind(),
                        ErrorCode::OutcomeUnclear,
                        if is_en() {
                            format!(
                            "The new probe quarantine folder was created at {}, but its parent folder could not be confirmed as durable ({sync_error}). Recovery path: {}",
                            base.display(),
                            base.display()
                        )
                        } else {
                            format!(
                            "Der neue Probe-Quarantäneordner wurde unter {} angelegt, aber sein Elternordner konnte nicht bestätigt werden ({sync_error}). Recoverypfad: {}",
                            base.display(),
                            base.display()
                        )
                        },
                    );
                    let cleanup = cleanup_probe_quarantine_root(vfs, parent, base, Some(&proof));
                    let original = with_recovery_context(original, &[&sync_error], &[base]);
                    combine_probe_outcome(
                        tr("Quarantäne", "quarantine"),
                        Err(original),
                        cleanup,
                        &base.to_string_lossy(),
                    )
                }
            }
        }
        Ok(None) => Err(with_recovery_context(
            coded_error(
                io::ErrorKind::Other,
                ErrorCode::OutcomeUnclear,
                if is_en() {
                    format!(
                    "The provider could not atomically bind the newly created probe folder to a removal record. It was left at {} for recovery.",
                    base.display()
                )
                } else {
                    format!(
                    "Der Provider konnte den neu angelegten Probeordner nicht atomar an einen Entfernungsbeleg binden. Er bleibt zur Wiederherstellung unter {} stehen",
                    base.display()
                )
                },
            ),
            &[],
            &[base],
        )),
        Err(MutationFailure::Unchanged(error)) => Err(error),
        Err(MutationFailure::OutcomeUnclear(error)) => Err(with_recovery_context(
            coded_error(
                error.kind(),
                ErrorCode::OutcomeUnclear,
                if is_en() {
                    format!(
                    "The outcome of creating the probe folder is uncertain. Check both listings. Possible recovery path: {}: {error}",
                    base.display()
                )
                } else {
                    format!(
                    "Die Anlage des Probeordners hat einen unklaren Ausgang. Bitte beide Bestände prüfen; der mögliche Recoverypfad ist {}: {error}",
                    base.display()
                )
                },
            ),
            &[&error],
            &[base],
        )),
    }
}

fn proof_at(mut proof: ProofListEntry, path: &Path) -> io::Result<ProofListEntry> {
    let name = path.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            if is_en() {
                format!("The probe path has no filename: {}", path.display())
            } else {
                format!("Probenpfad besitzt keinen Dateinamen: {}", path.display())
            },
        )
    })?;
    let name = name.to_str().ok_or_else(|| {
        coded_error(
            io::ErrorKind::InvalidData,
            ErrorCode::InvalidData,
            tr(
                "Probenname ist nicht eindeutig als UTF-8 darstellbar",
                "The probe name cannot be represented unambiguously in UTF-8",
            ),
        )
    })?;
    proof.entry.name = name.to_owned();
    proof.raw_name = name.as_bytes().to_vec();
    proof.safely_decoded = true;
    Ok(proof)
}

fn probe_recovery_error(path: &Path, action: &str, error: io::Error) -> io::Error {
    with_recovery_context(
        coded_error(
            error.kind(),
            ErrorCode::OutcomeUnclear,
            if is_en() {
                format!(
                    "{action}. The identity-bound probe was left at {} for recovery: {error}",
                    path.display()
                )
            } else {
                format!(
                "{action}. Die identitätsgebundene Probe bleibt zur Wiederherstellung unter {} stehen: {error}",
                path.display()
            )
            },
        ),
        &[&error],
        &[path],
    )
}

fn cleanup_bound_probe(
    vfs: &dyn Vfs,
    path: &Path,
    proof: &ProofListEntry,
    cause: io::Error,
) -> io::Error {
    match vfs.remove_if_matches(path, proof) {
        Ok(()) => match vfs.sync_dir(path.parent().unwrap_or_else(|| Path::new("/"))) {
            Ok(()) => cause,
            Err(sync_error) => coded_error(
                sync_error.kind(),
                ErrorCode::OutcomeUnclear,
                if is_en() {
                    format!(
                    "The probe was removed conditionally, but directory durability could not be confirmed. The former probe path may reappear after a crash: {}: {sync_error}",
                    path.display()
                )
                } else {
                    format!(
                    "Die Probe wurde bedingt entfernt, aber die Verzeichnisbestätigung scheiterte. Der frühere Probenpfad kann nach einem Absturz wieder sichtbar sein: {}: {sync_error}",
                    path.display()
                )
                },
            ),
        },
        Err(cleanup_error) => probe_recovery_error(
            path,
            &if is_en() {
                format!("The probe failed ({cause}), and conditional cleanup also failed")
            } else {
                format!("Die Probe scheiterte ({cause}); auch die bedingte Bereinigung scheiterte")
            },
            cleanup_error,
        ),
    }
}

fn run_bound_restore_probe(
    vfs: &dyn Vfs,
    target: &Path,
    quarantine: &BoundProbeQuarantineRoot,
) -> io::Result<()> {
    const CONTENT: &[u8] = b"doppeldecker-identitaetsgebundene-restore-probe";
    const CAS_CONTENT: &[u8] = b"doppeldecker-dauerhafter-manifest-cas-probe";
    // Der Rückweg endet im Zielroot, nicht im Quarantäneroot. Deshalb binden wir
    // diesen Elternordner separat vor der ersten Probenmutation und tragen genau
    // seinen Beleg bis zum atomar bedingten Rückrename.
    let _target_listing_proof = bind_restore_target_root(vfs, target)?;
    let target_identity = vfs.root_identity(target)?;
    let current_quarantine = listed_probe_quarantine_root(
        vfs,
        quarantine.path.parent().ok_or_else(|| {
            invalid(tr(
                "Probe-Quarantäneroot besitzt keinen Elternpfad",
                "The probe quarantine root has no parent path",
            ))
        })?,
        &quarantine.path,
    )?
    .ok_or_else(|| {
        invalid(tr(
            "Probe-Quarantäneroot fehlt vor der Restore-Probe",
            "The probe quarantine root is missing before the restore probe",
        ))
    })?;
    if !same_probe_proof(&quarantine.identity, &current_quarantine) {
        return Err(coded_error(
            io::ErrorKind::InvalidData,
            ErrorCode::PlanDrift,
            tr(
                "Probe-Quarantäneroot änderte sich vor der Restore-Probe",
                "The probe quarantine root changed before the restore probe",
            ),
        ));
    }
    let quarantine_identity = vfs.root_identity(&quarantine.path)?;
    let (first, mut writer, proof) = loop {
        let candidate = sibling_candidate(&target.join("restore-probe"), "remote-restore-probe")?;
        match vfs.open_write_new_with_removal_proof(&candidate) {
            Ok((writer, Some(proof))) => break (candidate, writer, proof),
            Ok((writer, None)) => {
                drop(writer);
                return Err(coded_error(
                    io::ErrorKind::Other,
                    ErrorCode::OutcomeUnclear,
                    if is_en() {
                        format!(
                        "The provider could not atomically bind the exclusively created restore probe to a removal record. It was left at {}.",
                        candidate.display()
                    )
                    } else {
                        format!(
                        "Der Provider konnte die exklusiv angelegte Restore-Probe nicht atomar an einen Entfernungsbeleg binden. Sie bleibt unter {} stehen",
                        candidate.display()
                    )
                    },
                ));
            }
            Err(MutationFailure::Unchanged(error))
                if error.kind() == io::ErrorKind::AlreadyExists =>
            {
                continue
            }
            Err(MutationFailure::Unchanged(error)) => return Err(error),
            Err(MutationFailure::OutcomeUnclear(error)) => {
                return Err(probe_recovery_error(
                    &candidate,
                    tr(
                        "Die exklusive Anlage der Restore-Probe hat einen unklaren Ausgang",
                        "The outcome of exclusively creating the restore probe is uncertain",
                    ),
                    error,
                ))
            }
        }
    };
    let proof = proof_at(proof.clone(), &first)
        .map_err(|error| cleanup_bound_probe(vfs, &first, &proof, error))?;
    if let Err(error) = std::io::Write::write_all(&mut writer, CONTENT)
        .and_then(|()| std::io::Write::flush(&mut writer))
    {
        drop(writer);
        return Err(cleanup_bound_probe(vfs, &first, &proof, error));
    }
    drop(writer);
    if let Err(error) = vfs.sync_file(&first) {
        return Err(cleanup_bound_probe(vfs, &first, &proof, error));
    }
    let initial_hash = hash_vfs_file(vfs, &first)
        .map_err(|error| cleanup_bound_probe(vfs, &first, &proof, error))?;
    vfs.replace_file_if_content_matches(ConditionalContentReplaceRequest {
        path: &first,
        expected_digest: *initial_hash.as_bytes(),
        replacement: CAS_CONTENT,
    })
    .map_err(|failure| match failure {
        MutationFailure::Unchanged(error) => cleanup_bound_probe(vfs, &first, &proof, error),
        MutationFailure::OutcomeUnclear(error) => probe_recovery_error(
            &first,
            tr("Der erfolgreiche Manifest-CAS der Restore-Probe hat einen unklaren Ausgang", "The conditional manifest update for the restore probe reported success, but its outcome is uncertain"),
            error,
        ),
    })?;
    let proof = listed_bound_probe_file(vfs, target, &first).map_err(|error| {
        probe_recovery_error(
            &first,
            tr("Die Restore-Probe konnte nach dem erfolgreichen Manifest-CAS nicht neu gebunden werden", "The identity of the restore probe could not be bound again after the successful conditional manifest update"),
            error,
        )
    })?;
    let expected_hash = hash_vfs_file(vfs, &first).map_err(|error| {
        probe_recovery_error(
            &first,
            tr(
                "Der erfolgreiche Manifest-CAS konnte nicht zurückgelesen werden",
                "The manifest could not be read back after the successful conditional update",
            ),
            error,
        )
    })?;
    if expected_hash != blake3::hash(CAS_CONTENT) {
        return Err(probe_recovery_error(
            &first,
            tr("Der erfolgreiche Manifest-CAS schrieb nicht den erwarteten Inhalt", "The conditional manifest update reported success but did not write the expected contents"),
            io::Error::new(io::ErrorKind::InvalidData, tr("Inhaltsdigest weicht ab", "Content digest does not match")),
        ));
    }
    let mut wrong_digest = *expected_hash.as_bytes();
    wrong_digest[0] ^= 0xff;
    match vfs.replace_file_if_content_matches(ConditionalContentReplaceRequest {
        path: &first,
        expected_digest: wrong_digest,
        replacement: b"ungebundener-inhalt",
    }) {
        Err(MutationFailure::Unchanged(_)) => {}
        Err(MutationFailure::OutcomeUnclear(error)) => {
            return Err(probe_recovery_error(
                &first,
                tr("Der abgelehnte Manifest-CAS garantierte keinen unveränderten Bestand", "The rejected conditional manifest update did not guarantee the listing was unchanged"),
                error,
            ))
        }
        Ok(()) => {
            return Err(probe_recovery_error(
                &first,
                tr("Der Manifest-CAS akzeptierte einen falschen Inhaltsdigest", "The conditional manifest update accepted an incorrect content digest"),
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    tr("Digestbedingung wurde übergangen", "The digest condition was ignored"),
                ),
            ))
        }
    }
    let rejected_hash = hash_vfs_file(vfs, &first).map_err(|error| {
        probe_recovery_error(
            &first,
            tr(
                "Der abgelehnte Manifest-CAS konnte nicht zurückgelesen werden",
                "The manifest could not be read back after the conditional update was rejected",
            ),
            error,
        )
    })?;
    if rejected_hash != expected_hash {
        return Err(probe_recovery_error(
            &first,
            tr(
                "Der abgelehnte Manifest-CAS veränderte den Probeninhalt",
                "The rejected conditional manifest update changed the probe contents",
            ),
            io::Error::new(
                io::ErrorKind::InvalidData,
                tr("Inhaltsdigest weicht ab", "Content digest does not match"),
            ),
        ));
    }
    let renamed = sibling_candidate(&target.join("restore-probe"), "remote-restore-renamed")
        .map_err(|error| cleanup_bound_probe(vfs, &first, &proof, error))?;
    vfs.rename_noreplace_if_matches_in_bound_parents(BoundParentsRenameRequest {
        from: &first,
        to: &renamed,
        expected: &proof,
        from_parent: target,
        expected_from_parent: &target_identity,
        to_parent: target,
        expected_to_parent: &target_identity,
        required_content: None,
    })
    .map_err(|error| cleanup_bound_probe(vfs, &first, &proof, error))?;
    let proof = proof_at(proof, &renamed).map_err(|error| {
        probe_recovery_error(
            &renamed,
            tr("Das erste Probe-Rename wurde sichtbar, der Beleg konnte aber nicht auf den neuen Namen übertragen werden", "The first probe rename became visible, but its identity record could not be transferred to the new name"),
            error,
        )
    })?;
    sync_rename_parents(vfs, &first, &renamed).map_err(|error| {
        probe_recovery_error(
            &renamed,
            tr(
                "Das erste Probe-Rename wurde sichtbar, seine Bestätigung scheiterte",
                "The first probe rename became visible, but verification failed",
            ),
            error,
        )
    })?;
    let renamed_hash = hash_vfs_file(vfs, &renamed).map_err(|error| {
        probe_recovery_error(
            &renamed,
            tr(
                "Die umbenannte Restore-Probe konnte nicht zurückgelesen werden",
                "The renamed restore probe could not be read back",
            ),
            error,
        )
    })?;
    if renamed_hash != expected_hash {
        return Err(probe_recovery_error(
            &renamed,
            tr(
                "Der Inhalt der umbenannten Restore-Probe stimmt nicht mehr",
                "The renamed restore probe contents no longer match",
            ),
            io::Error::new(
                io::ErrorKind::InvalidData,
                tr("Inhaltsdigest weicht ab", "Content digest does not match"),
            ),
        ));
    }
    let parked = sibling_candidate(
        &quarantine.path.join("restore-probe"),
        "remote-restore-parked",
    )
    .map_err(|error| {
        probe_recovery_error(
            &renamed,
            tr(
                "Für die Restore-Probe konnte kein sicherer Parkname gebildet werden",
                "A safe temporary name could not be generated for the restore probe",
            ),
            error,
        )
    })?;
    // Der Quarantäneordner kann zwischen Listing und Wirkung ausgetauscht werden.
    // Deshalb müssen Quellbeleg, Elternbeleg und Rename eine einzige
    // Providerwirkung bilden; ein separater Recheck wäre nur ein neues Rennen.
    vfs.rename_noreplace_if_matches_in_bound_parents(BoundParentsRenameRequest {
        from: &renamed,
        to: &parked,
        expected: &proof,
        from_parent: target,
        expected_from_parent: &target_identity,
        to_parent: &quarantine.path,
        expected_to_parent: &quarantine_identity,
        required_content: None,
    })
    .map_err(|error| cleanup_bound_probe(vfs, &renamed, &proof, error))?;
    let proof = proof_at(proof, &parked).map_err(|error| {
        probe_recovery_error(
            &parked,
            tr("Das Parken wurde sichtbar, der Beleg konnte aber nicht auf den Parknamen übertragen werden", "The move to its temporary location became visible, but the identity record could not be transferred to the temporary name"),
            error,
        )
    })?;
    sync_rename_parents(vfs, &renamed, &parked).map_err(|error| {
        probe_recovery_error(
            &parked,
            tr("Das Parken der Restore-Probe wurde sichtbar, seine Bestätigung scheiterte", "The move of the restore probe to its temporary location became visible, but verification failed"),
            error,
        )
    })?;
    vfs.rename_noreplace_if_matches_in_bound_parents(BoundParentsRenameRequest {
        from: &parked,
        to: &first,
        expected: &proof,
        from_parent: &quarantine.path,
        expected_from_parent: &quarantine_identity,
        to_parent: target,
        expected_to_parent: &target_identity,
        required_content: None,
    })
    .map_err(|error| cleanup_bound_probe(vfs, &parked, &proof, error))?;
    let proof = proof_at(proof, &first).map_err(|error| {
        probe_recovery_error(
            &first,
            tr("Das Restore wurde sichtbar, der Beleg konnte aber nicht auf den Zielnamen übertragen werden", "The restore became visible, but the identity record could not be transferred to the destination name"),
            error,
        )
    })?;
    sync_rename_parents(vfs, &parked, &first).map_err(|error| {
        probe_recovery_error(
            &first,
            tr("Das Wiederherstellen der Restore-Probe wurde sichtbar, seine Bestätigung scheiterte", "The restored probe became visible, but verification failed"),
            error,
        )
    })?;
    let restored_hash = hash_vfs_file(vfs, &first).map_err(|error| {
        probe_recovery_error(
            &first,
            tr(
                "Die wiederhergestellte Restore-Probe konnte nicht zurückgelesen werden",
                "The restored probe could not be read back",
            ),
            error,
        )
    })?;
    if restored_hash != expected_hash {
        return Err(probe_recovery_error(
            &first,
            tr(
                "Der Inhalt der wiederhergestellten Restore-Probe stimmt nicht mehr",
                "The restored probe contents no longer match",
            ),
            io::Error::new(
                io::ErrorKind::InvalidData,
                tr("Inhaltsdigest weicht ab", "Content digest does not match"),
            ),
        ));
    }
    vfs.remove_if_matches(&first, &proof).map_err(|error| {
        probe_recovery_error(
            &first,
            tr(
                "Die bedingte Probe-Bereinigung scheiterte",
                "Conditional probe cleanup failed",
            ),
            error,
        )
    })?;
    vfs.sync_dir(target).map_err(|error| {
        coded_error(
            error.kind(),
            ErrorCode::OutcomeUnclear,
            if is_en() { format!(
                "The restore probe was removed conditionally, but the destination folder could not be confirmed as durable. The former probe path may reappear after a crash: {}: {error}",
                first.display()
            ) } else { format!(
                "Die Restore-Probe wurde bedingt entfernt, aber der Zielordner konnte nicht bestätigt werden. Der frühere Probenpfad kann nach einem Absturz wieder sichtbar sein: {}: {error}",
                first.display()
            ) },
        )
    })
}

/// Providerart einer konkreten Richtung. Die Zielseite entscheidet über die
/// freigegebenen Modi; die Quellart darf keine Zielgarantie vortäuschen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Local,
    Sftp,
    Ftps,
    WebDav,
    Smb,
}

/// Getrennte Fähigkeiten der vorhandenen Provider-Quarantäne. Listing liest nur
/// Manifeste; Restore und Purge mutieren dagegen jeweils mit eigenen Gates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct ProviderQuarantineManagementCapabilities {
    pub listing: bool,
    pub restore: bool,
    pub purge: bool,
}

impl ProviderKind {
    pub fn quarantine_management_capabilities(self) -> ProviderQuarantineManagementCapabilities {
        match self {
            Self::Smb => ProviderQuarantineManagementCapabilities {
                listing: true,
                // SMB kann die manifestierten Läufe stabil über File-ID lesen. Die
                // heutigen Rename-/Delete-Befehle sind jedoch nur pfadbasiert und
                // schließen einen Austausch zwischen Run-Readback und Wirkung nicht.
                restore: false,
                purge: false,
            },
            // Schon das Manifestlisting benötigt pfadbasiertes READDIR und OPEN.
            // SFTP v3 kann beides nicht atomar unter dem Pane-Root halten; Restore
            // und Purge besitzen zusätzlich keine elterngebundene Mutation.
            Self::Sftp | Self::Local | Self::Ftps | Self::WebDav => {
                ProviderQuarantineManagementCapabilities {
                    listing: false,
                    restore: false,
                    purge: false,
                }
            }
        }
    }

    /// Ob bereits manifestierte Remote-Quarantäneläufe dieses Providers gelistet,
    /// wiederhergestellt und endgültig geleert werden können. Das ist bewusst eine
    /// statische Verwaltungsfähigkeit: Ob eine konkrete Sitzung NEUE Einträge
    /// quarantänisieren darf, entscheidet weiterhin ausschließlich die mutierende
    /// [`ProviderDeleteCapabilities`]-Probe.
    pub fn supports_quarantine_management(self) -> bool {
        self.quarantine_management_capabilities().listing
    }
}

/// Konkrete, für eine einzelne verbundene Sitzung geprüfte Fähigkeiten der
/// interaktiven Dateimanager-Operationen. Ersetzungen bleiben getrennt von neuen
/// Namen, damit ein AddOnly-Server F5 nicht vollständig verliert.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct ProviderFileCapabilities {
    pub provider: ProviderKind,
    pub copy_new: bool,
    /// Neue Dateien laufen als sichtbarer Best-Effort-Commit: frischer vollständiger
    /// Elternbestand, providergebundene Tempanlage, genau ein Commit und Readback
    /// gemäß der gewählten Inhaltsprüfung. Serverbedingungen und fehlende Garantien stehen
    /// in limitations; daraus entsteht keine allgemeine Syncfreigabe.
    #[serde(default)]
    pub copy_new_best_effort: bool,
    pub replace: bool,
    /// Ersetzen ist nur ohne Quarantäne/Wiederherstellung möglich und verlangt eine
    /// sichtbare Bestätigung der konkreten vorhandenen Zieldateien.
    #[serde(default)]
    pub replace_best_effort: bool,
    /// Eine Quellentfernung ist durch einen provideratomaren Identitätsbeleg bis
    /// zur Wirkung gebunden. Eine bloß bestandene Pfad-Löschprobe reicht dafür nicht.
    pub remove_source: bool,
    /// Die Quelle kann nach vollständigem frischem Readback manifestgebunden Blatt
    /// für Blatt und bei Ordnern ausschließlich leer entfernt werden. Zwischen dem
    /// letzten Readback und der Einzelwirkung bleibt ein sichtbares Restrisiko.
    #[serde(default)]
    pub remove_source_best_effort: bool,
    pub rename_noreplace: bool,
    /// Konkrete Einschränkungen der Best-Effort-Wege, für Anzeige in GUI und CLI.
    #[serde(default)]
    pub limitations: Vec<String>,
    pub blockers: Vec<String>,
}

pub(crate) fn file_move_rename_candidate(
    kind: crate::FileQueueKind,
    same_remote_namespace: bool,
    all_top_level_targets_missing: bool,
) -> bool {
    kind == crate::FileQueueKind::Move && same_remote_namespace && all_top_level_targets_missing
}

/// Ausschließlich Backendzustand nach statischer Requestvalidierung und frischer
/// Konfliktprüfung. Die Oberfläche übergibt weder Typbelege noch Renamefreigaben.
pub struct ProviderFileTargetProbe<'a> {
    pub target: &'a ProviderEndpoint,
    pub items: &'a [PathBuf],
    pub kind: crate::FileQueueKind,
    pub overwrite: bool,
    /// Die übersprungenen Konflikte sind bereits die gewählte Wirkung.
    pub skip_conflicts: bool,
    pub inspect_conflicts: bool,
    /// Erwartete Konfliktlage vor jeder mutierenden Teilprobe erneut prüfen.
    pub expected_conflicts: Option<&'a [String]>,
    pub shared_session: bool,
    pub targets_missing: bool,
    pub capabilities_override: Option<ProviderFileCapabilities>,
}

pub struct ProviderFileTargetPreparation {
    /// Ausschließlich Überspringen, ohne irgendeine Provider-Mutationsfreigabe.
    pub skip_only: bool,
    pub choice_required: bool,
    pub rename_only: bool,
    /// Nur tatsächlich vollständig übertragbare Move-Auswahlen benötigen Abbau.
    pub source_removal_required: bool,
    /// Frisch gezählte Blätter; ausschließlich für den mutationsfreien Abschluss.
    pub skipped_stats: crate::fileops::OpStats,
    pub capabilities: Option<ProviderFileCapabilities>,
}

#[derive(Default)]
struct FileSelectionEffects {
    files: bool,
    create_directories: bool,
    remove_source: bool,
    stats: crate::fileops::OpStats,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct ProviderDeleteCapabilities {
    pub provider: ProviderKind,
    pub quarantine: bool,
    pub permanent: bool,
    pub limitations: Vec<String>,
    pub blockers: Vec<String>,
}

pub(crate) fn ordinary_remote_limitation(provider: ProviderKind) -> &'static str {
    match provider {
        ProviderKind::Smb => tr("SMB verwendet echte exklusive Tempanlage und serverseitiges No-Replace-Rename; bestätigtes Ersetzen verwirft die Altversion dauerhaft. Root, Eltern, Bestand und Ergebnis werden frisch geprüft. Das erste Öffnen bleibt pfadbasiert: Gleichzeitiger Elternwechsel ist nicht atomar ausgeschlossen. Keine künstlichen Schreibproben oder blinden Mutationswiederholungen.", "SMB creates temporary files exclusively and uses server-side rename without replacement. Confirmed replacement permanently discards the old version. The root, parent folders, listing, and outcome are checked again. The initial open still uses the path, so a concurrent parent change remains possible. The operation performs no artificial write probes or automatic mutation retries."),
        ProviderKind::Ftps => tr("FTP/FTPS verwendet die echte STOU-Tempanlage, frische Zielprüfung und genau ein RNFR/RNTO; bestätigtes Ersetzen verwirft die Altversion dauerhaft. Zwischen Bestandscheck und Rename bleibt ein Kollisionsfenster; ein später Name-/Elternwechsel kann ein anderes Objekt treffen. Keine künstlichen Schreibproben oder blinden Mutationswiederholungen; bei Antwortverlust bleibt der Ausgang sichtbar unklar.", "FTP/FTPS creates an exclusive temporary file with STOU, checks the destination again, and sends exactly one RNFR/RNTO sequence. Confirmed replacement permanently discards the old version. A collision remains possible between the listing check and rename, and a late name or parent change may affect another item. The operation performs no artificial write probes or automatic mutation retries. If the reply is lost, the outcome remains uncertain."),
        _ => tr("WebDAV verwendet frische Versionsbedingungen, vollständige Listings und Ergebnisreadback als Best Effort; Elternwechsel bleiben möglich. Dauerhafte Löschungen und Ersetzungen besitzen keine Quarantäne. Keine blinde Mutationswiederholung.", "WebDAV uses fresh version conditions, complete listings, and readback to verify the result on a best-effort basis. Parent folders can still change. Permanent deletions and replacements use no quarantine. Mutations are never retried without verification."),
    }
}

/// Reine Anzeige vor einer abbrechbaren Inhaltsvorbereitung. Die konkrete
/// Zielklasse entsteht erst aus den anschließend gehaltenen Coreansichten.
pub fn interactive_file_preparation_notice(
    source: ProviderKind,
    target: ProviderKind,
    move_source: bool,
) -> Option<&'static str> {
    if source == ProviderKind::Sftp || target == ProviderKind::Sftp {
        Some(crate::sftp::sftp_write_limitation())
    } else if source == ProviderKind::Ftps || target == ProviderKind::Ftps {
        Some(tr("FTP-/FTPS-Dateioperation wird vorbereitet. Abbruch verhindert die spätere Einreihung; ein bereits laufender Serverzugriff wird noch geprüft beendet.", "Preparing the FTP/FTPS file operation. Cancelling prevents it from entering the queue. Any server request already in progress is still completed and checked."))
    } else if source == ProviderKind::Local && target == ProviderKind::WebDav && !move_source {
        Some(tr("Lokale Inhalte und WebDAV-Zielbedingungen werden frisch geprüft. Reguläre additive Dateien verwenden bedingtes PUT/MOVE als Best Effort ohne künstliche Collection-/Löschprobe. Die Quellprüfung ist auf 60 Sekunden begrenzt; Abbruch hält vor dem Zielcommit an.", "Local contents and WebDAV destination conditions are checked again. New regular files use conditional PUT/MOVE on a best-effort basis without artificial collection or deletion probes. Source verification has a 60-second limit. Cancelling stops the operation before the destination commit."))
    } else {
        None
    }
}

#[derive(Clone)]
pub(crate) struct InteractiveFileOwner {
    pub(crate) staging: crate::local_staging::StagingOwner,
    pub(crate) profiles: Vec<crate::RemoteProfileBinding>,
}

/// Gehaltene Inhaltsansichten einer gewöhnlichen Dateioperation. Eine optionale
/// Zielklasse gilt nur für diese Auswahl, niemals für globale Syncfähigkeiten.
pub struct InteractiveFileContexts {
    pub source_vfs: Arc<dyn Vfs>,
    pub target_vfs: Arc<dyn Vfs>,
    pub target_capabilities: Option<ProviderFileCapabilities>,
}

/// Reine Eingabegrenze vor Profil-, Secret- und Providerzugriff. Persistiertes
/// Overwrite und eine frühere Capability-Probe ersetzen keinen Wirkungsbeleg.
pub fn validate_interactive_file_transfer_request(
    source: ProviderKind,
    target: ProviderKind,
    move_source: bool,
    overwrite: bool,
) -> io::Result<()> {
    let _ = (source, target, move_source, overwrite);
    Ok(())
}

/// Nicht serialisierbarer, bereits verbundener Endpunkt. Remote-Sitzungen und
/// kurzlebige Secretwerte bleiben damit ausschließlich im RAM.
#[derive(Clone)]
pub struct ProviderEndpoint {
    inner: ProviderEndpointInner,
}

/// Ausschließlich für interaktive Verzeichnisanzeigen. Das SFTP-Ergebnis trägt
/// sichtbar seine pfadbasierte Best-Effort-Klasse und kann dadurch nicht als
/// vollständiger Planner- oder Mutationsbeleg wiederverwendet werden.
#[derive(Clone, Debug)]
pub struct ProviderInteractiveListing {
    pub entries: Vec<ProviderInteractiveEntry>,
    pub omitted: Vec<InteractiveListingOmission>,
    /// Vollständiger Providerbeleg. Beim SFTP-v3-Anzeigepfad bleibt dies trotz
    /// vollständig gelesener READDIR-Antwort falsch, weil der Pfadnamespace nicht
    /// bis zum Handle gebunden werden kann.
    pub complete: bool,
    pub security: Option<SftpReadSecurity>,
}

/// Reine Anzeigebilanz. Der maskierte Anzeigename ist ausdrücklich kein VFS-Pfad.
#[derive(Clone, Debug, serde::Serialize)]
pub struct InteractiveListingOmission {
    pub display_name: String,
    pub is_hidden: bool,
    pub reason: String,
}

#[derive(Clone, Debug)]
pub struct ProviderInteractiveEntry {
    pub entry: Entry,
    pub safely_decoded: bool,
    /// Nur Darstellungswissen; ein fehlender Wert darf keine Nullgröße behaupten.
    pub size_known: bool,
}

impl ProviderInteractiveEntry {
    pub fn display_entry(&self) -> io::Result<serde_json::Value> {
        let mut value = serde_json::to_value(&self.entry).map_err(io::Error::other)?;
        if !self.size_known {
            value["size"] = serde_json::Value::Null;
        }
        Ok(value)
    }
}

#[derive(Clone)]
enum ProviderEndpointInner {
    Local(PathBuf),
    #[cfg_attr(not(test), allow(dead_code))]
    TestRemoteLocal(ProviderKind, PathBuf),
    Sftp(Arc<SftpVfs>, PathBuf),
    Ftps(Arc<FtpsVfs>, PathBuf),
    WebDav(Arc<WebDavVfs>, PathBuf),
    Smb(Arc<SmbVfs>, PathBuf),
}

fn require_quarantine_restore_contract(
    capabilities: RemoteCapabilities,
    provider: &str,
) -> io::Result<()> {
    if capabilities.permits_add_only() && capabilities.atomic_noreplace_rename {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            if is_en() {
                format!(
                "{provider} restore requires verified Add Only and conditional rename without replacement"
            )
            } else {
                format!(
                "{provider}-Restore benötigt bewiesenes AddOnly und bedingtes No-Replace-Rename"
            )
            },
        ))
    }
}

fn require_quarantine_purge_contract(
    capabilities: RemoteCapabilities,
    provider: &str,
) -> io::Result<()> {
    if capabilities.permits_entry_delete() {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            if is_en() {
                format!("{provider} purge requires verified identity-bound deletion")
            } else {
                format!("{provider}-Purge benötigt bewiesenes identitätsgebundenes Löschen")
            },
        ))
    }
}

impl ProviderEndpoint {
    // Transportabbruch, unklarer Ausgang, Drift und Abbruch bleiben Fehler mit
    // ihrem stabilen Code und Recoverypfad. Ein gewöhnlicher Blockertext würde
    // Wiederherstellung und Stoppen weiterer Proben verhindern.
    fn probe_blocker_or_error(error: io::Error, label: &str) -> io::Result<String> {
        if matches!(
            crate::error::error_code(&error),
            crate::ErrorCode::ConnectionLost
                | crate::ErrorCode::OutcomeUnclear
                | crate::ErrorCode::PlanDrift
                | crate::ErrorCode::Interrupted
        ) {
            return Err(error);
        }
        Ok(format!("{label}: {error}"))
    }

    /// Wählt für alle drei Einstiege dieselbe tatsächliche Wirkung. Eine fehlende
    /// FTPS-Renamegarantie führt in die bestehende bestätigte Copy-/Remove-Route;
    /// unklare Probenfehler beenden die Vorbereitung unverändert.
    pub fn probe_interactive_file_target(
        &self,
        request: ProviderFileTargetProbe<'_>,
    ) -> io::Result<ProviderFileTargetPreparation> {
        self.probe_interactive_file_target_with_effect_limit(request, 100_000)
    }

    fn probe_interactive_file_target_with_effect_limit(
        &self,
        request: ProviderFileTargetProbe<'_>,
        maximum_entries: usize,
    ) -> io::Result<ProviderFileTargetPreparation> {
        let move_source = request.kind == crate::FileQueueKind::Move;
        self.validate_interactive_file_transfer(request.target, move_source, request.overwrite)?;
        if request.items.is_empty() {
            return Err(invalid(tr(
                "Dateiauswahl ist leer",
                "The file selection is empty",
            )));
        }
        crate::validate_file_operation_scope(self.root(), request.items)?;
        if move_source {
            if let ProviderEndpointInner::Ftps(vfs, _) = &self.inner {
                vfs.require_mutation_owner()?;
            }
        }
        if let ProviderEndpointInner::Ftps(vfs, _) = &request.target.inner {
            vfs.require_mutation_owner()?;
        }
        let same_runtime_namespace = self.shares_runtime_namespace(request.target)?;
        let ftps_selection =
            self.kind() == ProviderKind::Ftps || request.target.kind() == ProviderKind::Ftps;
        let current_conflicts = if ftps_selection {
            let source = self.ordinary_file_context()?.0;
            let target = request.target.ordinary_file_context()?.0;
            crate::find_recursive_conflicts(
                source.as_ref(),
                target.as_ref(),
                request.target.root(),
                request.items,
            )?
        } else {
            Vec::new()
        };
        if ftps_selection {
            if let Some(expected) = request.expected_conflicts {
                let mut expected = expected.to_vec();
                expected.sort();
                if expected != current_conflicts {
                    return Err(crate::real_mode::plan_drift(tr("FTPS-Konflikte wechselten vor der Wirkungsprobe; nichts neu vorbereiten oder übertragen", "FTPS conflicts changed before the operation probe. Preparation and transfer were stopped.")));
                }
            }
        }
        if request.inspect_conflicts
            && !request.overwrite
            && ftps_selection
            && !current_conflicts.is_empty()
        {
            let mut prepared = self.skipped_file_preparation(request.target.kind());
            prepared.skip_only = false;
            prepared.choice_required = true;
            prepared.capabilities.as_mut().expect("Display data").blockers = vec![tr("Zuerst Konfliktentscheidung wählen; erst danach werden die dafür nötigen Fähigkeiten geprüft.", "Choose how to resolve the conflict first. The required capabilities are checked after that choice.").into()];
            return Ok(prepared);
        }
        let mut rename_candidate = file_move_rename_candidate(
            request.kind,
            request.shared_session && same_runtime_namespace && current_conflicts.is_empty(),
            request.targets_missing,
        );
        if let (ProviderEndpointInner::Ftps(source, _), ProviderEndpointInner::Ftps(target, _)) =
            (&self.inner, &request.target.inner)
        {
            rename_candidate &= source.shares_connection_mapping(target);
        }
        let mut ftps_file_probe_used = false;
        if rename_candidate {
            let rename = if self.kind() == ProviderKind::Ftps {
                let vfs = self.ordinary_file_context()?.0;
                let mut files = false;
                let mut directories = false;
                let mut supported = true;
                for path in request.items {
                    let entry = vfs.stat(path)?;
                    supported &= !entry.is_symlink && (entry.is_file || entry.is_dir);
                    files |= entry.is_file && !entry.is_symlink;
                    directories |= entry.is_dir && !entry.is_symlink;
                }
                if supported {
                    ftps_file_probe_used = files;
                    Some(
                        request
                            .target
                            .probe_rename_capabilities_for_types(files, directories)?,
                    )
                } else {
                    None
                }
            } else {
                Some(self.probe_rename_capabilities()?)
            };
            if let Some(rename) = rename {
                if rename.assured {
                    if let (
                        ProviderEndpointInner::Ftps(source, _),
                        ProviderEndpointInner::Ftps(target, _),
                    ) = (&self.inner, &request.target.inner)
                    {
                        source.adopt_rename_proofs(target)?;
                    }
                    return Ok(ProviderFileTargetPreparation {
                        skip_only: false,
                        choice_required: false,
                        rename_only: true,
                        source_removal_required: true,
                        skipped_stats: crate::fileops::OpStats::default(),
                        capabilities: None,
                    });
                }
                if !matches!(self.kind(), ProviderKind::Ftps | ProviderKind::Sftp) {
                    let mut reasons = rename.blockers;
                    reasons.extend(rename.limitations.into_iter().filter(|note| {
                        note != crate::remote_rename::source_path_binding_limitation()
                    }));
                    return Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        if is_en() {
                            format!("A move within the same namespace requires verified rename without replacement: {}", reasons.join("; "))
                        } else {
                            format!("Verschieben im selben Namespace benötigt bewiesenes No-Replace-Rename: {}", reasons.join("; "))
                        },
                    ));
                }
            }
        }
        let effects = if ftps_selection && request.skip_conflicts && !request.overwrite {
            self.skipped_file_selection_effects(&request, &current_conflicts, maximum_entries)?
        } else {
            None
        };
        let source_removal_required = effects
            .as_ref()
            .map_or(move_source, |effects| effects.remove_source);
        if let Some(effects) = &effects {
            if !effects.files && !effects.create_directories && !effects.remove_source {
                let mut prepared = self.skipped_file_preparation(request.target.kind());
                prepared.skipped_stats = effects.stats.clone();
                return Ok(prepared);
            }
        }
        let directory_selection = if request.target.kind() == ProviderKind::Ftps
            || (move_source && self.kind() == ProviderKind::Ftps)
        {
            match &effects {
                Some(effects) if !effects.files => Some(effects.create_directories),
                Some(_) => None,
                None => self.directory_only_file_selection(&request)?,
            }
        } else {
            None
        };
        if let Some(needs_directory_create) = directory_selection {
            if source_removal_required {
                if let ProviderEndpointInner::Ftps(vfs, _) = &self.inner {
                    vfs.restrict_to_directories()?;
                }
            }
            if let ProviderEndpointInner::Ftps(vfs, root) = &request.target.inner {
                vfs.restrict_to_directories()?;
                let _ = (needs_directory_create, root);
                return Ok(ProviderFileTargetPreparation {
                    skip_only: false,
                    choice_required: false,
                    rename_only: false,
                    source_removal_required,
                    skipped_stats: crate::fileops::OpStats::default(),
                    capabilities: Some(ProviderFileCapabilities {
                        provider: ProviderKind::Ftps,
                        copy_new: false, copy_new_best_effort: true,
                        replace: false, replace_best_effort: false,
                        remove_source: false, remove_source_best_effort: false,
                        rename_noreplace: false,
                        limitations: vec![tr("Nur Ordner ohne Dateiinhalt werden mit MKD und Readback angelegt; zwischen Zielprüfung und Anlage bleibt ein Kollisionsfenster (Best Effort). Dateiinhalt benötigt eine neue Vorbereitung.", "Only folders without file contents are created with MKD and readback. A collision remains possible between the destination check and creation (best effort). File contents require a new preparation.").into()],
                        blockers: vec![tr("Ersetzen ist für die reine Ordnerauswahl nicht gebunden", "Replacement is unavailable for this folder-only selection").into()],
                    }),
                });
            }
        }
        let mut capabilities = match request.capabilities_override {
            Some(capabilities) => capabilities,
            None if ftps_file_probe_used => request.target.file_capabilities(false, false)?,
            None => request.target.probe_file_target_capabilities()?,
        };
        if request.overwrite {
            if let ProviderEndpointInner::Sftp(vfs, _) = &request.target.inner {
                capabilities
                    .limitations
                    .extend(vfs.interactive_replace_limitations());
            }
        }
        Ok(ProviderFileTargetPreparation {
            skip_only: false,
            choice_required: false,
            rename_only: false,
            source_removal_required,
            skipped_stats: crate::fileops::OpStats::default(),
            capabilities: Some(capabilities),
        })
    }

    fn skipped_file_preparation(&self, provider: ProviderKind) -> ProviderFileTargetPreparation {
        ProviderFileTargetPreparation {
            skip_only: true,
            choice_required: false,
            rename_only: false,
            source_removal_required: false,
            skipped_stats: crate::fileops::OpStats::default(),
            capabilities: Some(ProviderFileCapabilities {
                provider, copy_new: false, copy_new_best_effort: false,
                replace: false, replace_best_effort: false,
                remove_source: false, remove_source_best_effort: false,
                rename_noreplace: false,
                limitations: Vec::new(),
                blockers: vec![tr("Diese Auswahl wird vollständig übersprungen; keine Schreib- oder Quellentfernungswirkung ist gebunden.", "The entire selection will be skipped. This preparation authorizes no writes or source removals.").into()],
            }),
        }
    }

    fn skipped_file_selection_effects(
        &self,
        request: &ProviderFileTargetProbe<'_>,
        conflicts: &[String],
        maximum_entries: usize,
    ) -> io::Result<Option<FileSelectionEffects>> {
        let source = self.ordinary_file_context()?.0;
        let target = request.target.ordinary_file_context()?.0;
        // Ohne vollständige begrenzte Bilanz keine vereinfachte Klasse vergeben.
        // Der reguläre Datei-/Quellvertrag prüft seine Fähigkeiten unabhängig weiter.
        let mut effects = FileSelectionEffects::default();
        let mut visited = 0usize;
        for root in request.items {
            let before = (effects.stats.skipped, effects.stats.symlinks_skipped);
            let mut pending = vec![(
                root.clone(),
                request
                    .target
                    .root()
                    .join(root.file_name().expect("Source scope already validated")),
                false,
            )];
            while let Some((path, destination, parent_missing)) = pending.pop() {
                for (endpoint, mutation) in [
                    (self, request.kind == crate::FileQueueKind::Move),
                    (request.target, true),
                ] {
                    if mutation {
                        if let ProviderEndpointInner::Ftps(vfs, _) = &endpoint.inner {
                            vfs.check_preparation_cancel()?;
                        }
                    }
                }
                visited += 1;
                if visited > maximum_entries {
                    return Ok(None);
                }
                let entry = source.stat(&path)?;
                if entry.is_symlink || (!entry.is_file && !entry.is_dir) {
                    effects.stats.symlinks_skipped += 1;
                    continue;
                }
                // Dieselbe geprüfte Konfliktmenge entscheidet auch nach einem
                // späteren Verschwinden des Ziels weiter auf Überspringen.
                if conflicts
                    .iter()
                    .any(|conflict| Path::new(conflict) == destination)
                {
                    effects.stats.skipped += 1;
                    continue;
                }
                if entry.is_file {
                    effects.files = true;
                    continue;
                }
                let missing = if parent_missing {
                    true
                } else {
                    match target.stat(&destination) {
                        Ok(entry) if entry.is_dir && !entry.is_symlink => false,
                        Ok(_) => {
                            return Err(crate::real_mode::plan_drift(tr(
                                "FTPS-Merge-Ziel wechselte seinen Typ",
                                "The FTPS merge destination changed type",
                            )))
                        }
                        Err(error) if error.kind() == io::ErrorKind::NotFound => true,
                        Err(error) => return Err(error),
                    }
                };
                effects.create_directories |= missing;
                let listing = source.list_complete(&path)?;
                crate::fileops::require_complete_safe_listing(
                    &listing,
                    tr("FTPS-Skip-Wirkung", "FTPS skip verification"),
                )?;
                if visited + pending.len() + listing.entries.len() > maximum_entries {
                    return Ok(None);
                }
                pending.extend(listing.entries.into_iter().map(|child| {
                    (
                        path.join(&child.entry.name),
                        destination.join(&child.entry.name),
                        missing,
                    )
                }));
            }
            // Fileops behält bei jedem ausgelassenen Nachfahren den vollständigen
            // Top-Level-Quellbaum. Andere vollständig kopierte Auswahlen dürfen
            // weiterhin ihre eigene frisch manifestierte Entfernung benötigen.
            effects.remove_source |= request.kind == crate::FileQueueKind::Move
                && before == (effects.stats.skipped, effects.stats.symlinks_skipped);
        }
        Ok(Some(effects))
    }

    fn directory_only_file_selection(
        &self,
        request: &ProviderFileTargetProbe<'_>,
    ) -> io::Result<Option<bool>> {
        let source = self.ordinary_file_context()?.0;
        let target = (request.target.kind() == ProviderKind::Ftps)
            .then(|| request.target.ordinary_file_context())
            .transpose()?
            .map(|context| context.0);
        let mut pending = request
            .items
            .iter()
            .map(|path| {
                let destination = target.as_ref().map(|_| {
                    (
                        request
                            .target
                            .root()
                            .join(path.file_name().expect("Source scope already validated")),
                        false,
                    )
                });
                (path.clone(), destination)
            })
            .collect::<Vec<_>>();
        let mut visited = 0usize;
        let mut needs_create = false;
        // Nur vollständig gelesene, begrenzte Ordnerbäume erhalten diese Klasse.
        // Unter einem bekannten fehlenden Ziel wird nicht stat abgefragt: Ein
        // fehlender Elternordner ist bei FTP sonst kein belegtes NotFound.
        const MAX_DIRECTORY_ENTRIES: usize = 100_000;
        while let Some((path, destination)) = pending.pop() {
            for endpoint in [self, request.target] {
                if let ProviderEndpointInner::Ftps(vfs, _) = &endpoint.inner {
                    vfs.check_preparation_cancel()?;
                }
            }
            visited += 1;
            if visited > MAX_DIRECTORY_ENTRIES {
                return Ok(None);
            }
            let entry = source.stat(&path)?;
            if entry.is_symlink || (!entry.is_file && !entry.is_dir) {
                continue;
            }
            if entry.is_file {
                return Ok(None);
            }
            let listing = source.list_complete(&path)?;
            crate::fileops::require_complete_safe_listing(
                &listing,
                tr("FTPS-Ordnerauswahl", "FTPS folder selection"),
            )?;
            if listing
                .entries
                .iter()
                .any(|item| item.entry.is_file && !item.entry.is_symlink)
            {
                return Ok(None);
            }
            if visited + pending.len() + listing.entries.len() > MAX_DIRECTORY_ENTRIES {
                return Ok(None);
            }
            let child_destination = if let Some((destination, parent_missing)) = destination {
                if parent_missing {
                    needs_create = true;
                    Some((destination, true))
                } else {
                    match target
                        .as_ref()
                        .expect("Destination bound for FTPS only")
                        .stat(&destination)
                    {
                        Ok(entry) if entry.is_dir && !entry.is_symlink => {
                            Some((destination, false))
                        }
                        Ok(_) => None,
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {
                            needs_create = true;
                            Some((destination, true))
                        }
                        Err(error) => return Err(error),
                    }
                }
            } else {
                None
            };
            pending.extend(
                listing
                    .entries
                    .into_iter()
                    .filter(|item| item.entry.is_dir && !item.entry.is_symlink)
                    .map(|item| {
                        let destination = child_destination
                            .as_ref()
                            .map(|(parent, missing)| (parent.join(&item.entry.name), *missing));
                        (path.join(item.entry.name), destination)
                    }),
            );
        }
        Ok(Some(needs_create))
    }

    pub(crate) fn with_queue_owner(
        &self,
        queue: &crate::OperationQueue,
        operation: Option<&str>,
        additional_roots: &[&Path],
    ) -> io::Result<Self> {
        self.with_queue_owner_with_cancel(queue, operation, additional_roots, None)
    }

    pub(crate) fn with_queue_owner_with_cancel(
        &self,
        queue: &crate::OperationQueue,
        operation: Option<&str>,
        additional_roots: &[&Path],
        cancel: Option<&Cancel>,
    ) -> io::Result<Self> {
        match &self.inner {
            ProviderEndpointInner::Ftps(vfs, root) => Self::ftps(
                Arc::new(vfs.for_queue_operation_with_cancel(
                    queue,
                    operation,
                    root,
                    additional_roots,
                    cancel,
                )?),
                root,
            ),
            _ => Ok(self.clone()),
        }
    }

    pub(crate) fn finish_ftps_intents(&self) -> io::Result<()> {
        match &self.inner {
            ProviderEndpointInner::Ftps(vfs, _) => vfs.finish_operation_intents(),
            _ => Ok(()),
        }
    }
    pub fn local(root: &Path) -> io::Result<Self> {
        let root = std::fs::canonicalize(root)?;
        let metadata = std::fs::symlink_metadata(&root)?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err(invalid(tr(
                "Lokaler Provider-Endpunkt ist kein echtes Verzeichnis",
                "The local provider endpoint is not a real directory",
            )));
        }
        Ok(Self {
            inner: ProviderEndpointInner::Local(root),
        })
    }

    pub fn sftp(vfs: Arc<SftpVfs>, root: &Path) -> io::Result<Self> {
        Self::remote(ProviderEndpointInner::Sftp(vfs, root.to_path_buf()), root)
    }

    /// Testet den providerneutralen Orchestrator gegen echte lokale, descriptor-
    /// relative Mutationen. Identität und Capability-Proben echter SFTP-Sitzungen
    /// bleiben zusätzlich dem isolierten SFTP-E2E vorbehalten.
    #[cfg(test)]
    pub(crate) fn test_sftp_local(root: &Path) -> io::Result<Self> {
        Self::test_remote_local(ProviderKind::Sftp, root)
    }

    /// Simuliert ausschließlich die providerneutrale Orchestrierung mit lokalen
    /// Wegwerfbäumen. Echte Protokollidentität und Capability-Proben bleiben den
    /// jeweiligen opt-in E2E-Tests vorbehalten.
    #[cfg(test)]
    pub(crate) fn test_remote_local(kind: ProviderKind, root: &Path) -> io::Result<Self> {
        if kind == ProviderKind::Local {
            return Err(invalid(tr(
                "Test-Remote-Endpunkt benötigt eine Remote-Providerart",
                "The test endpoint requires a remote provider type",
            )));
        }
        let root = std::fs::canonicalize(root)?;
        validate_real_target(&root)?;
        Ok(Self {
            inner: ProviderEndpointInner::TestRemoteLocal(kind, root),
        })
    }

    pub fn ftps(vfs: Arc<FtpsVfs>, root: &Path) -> io::Result<Self> {
        Self::remote(ProviderEndpointInner::Ftps(vfs, root.to_path_buf()), root)
    }

    pub fn webdav(vfs: Arc<WebDavVfs>, root: &Path) -> io::Result<Self> {
        Self::remote(ProviderEndpointInner::WebDav(vfs, root.to_path_buf()), root)
    }

    pub fn prepare_remote_resumable_copies(
        &self,
        endpoint: &crate::BidirectionalQueueEndpoint,
        sources: &[PathBuf],
        target_root: &Path,
        sandbox: Option<&Path>,
        cancel: &Cancel,
    ) -> io::Result<Vec<crate::resumable_copy::ResumeCopyPlan>> {
        if self.root() != Path::new(endpoint.root()) {
            return Err(crate::real_mode::plan_drift(tr(
                "Quellpane wurde gewechselt",
                "The source pane changed",
            )));
        }
        match &self.inner {
            ProviderEndpointInner::WebDav(vfs, _) => {
                crate::resumable_copy::prepare_webdav_resume_copies(
                    vfs,
                    endpoint,
                    sources,
                    target_root,
                    sandbox,
                    cancel,
                )
            }
            ProviderEndpointInner::Ftps(vfs, _) => {
                crate::resumable_copy::prepare_ftps_resume_copies(
                    vfs,
                    endpoint,
                    sources,
                    target_root,
                    sandbox,
                    cancel,
                )
            }
            ProviderEndpointInner::Sftp(vfs, _) => {
                crate::resumable_copy::prepare_sftp_resume_copies(
                    vfs,
                    endpoint,
                    sources,
                    target_root,
                    sandbox,
                    cancel,
                )
            }
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr(
                    "Fortsetzbarer Download benötigt WebDAV, FTPS oder SFTP",
                    "A resumable download requires WebDAV, FTPS, or SFTP",
                ),
            )),
        }
    }

    pub fn smb(vfs: Arc<SmbVfs>, root: &Path) -> io::Result<Self> {
        Self::remote(ProviderEndpointInner::Smb(vfs, root.to_path_buf()), root)
    }

    fn remote(inner: ProviderEndpointInner, root: &Path) -> io::Result<Self> {
        validate_remote_root(root, tr("Remote-Endpunkt", "Remote endpoint"))?;
        Ok(Self { inner })
    }

    pub fn kind(&self) -> ProviderKind {
        match self.inner {
            ProviderEndpointInner::Local(_) => ProviderKind::Local,
            ProviderEndpointInner::TestRemoteLocal(kind, _) => kind,
            ProviderEndpointInner::Sftp(_, _) => ProviderKind::Sftp,
            ProviderEndpointInner::Ftps(_, _) => ProviderKind::Ftps,
            ProviderEndpointInner::WebDav(_, _) => ProviderKind::WebDav,
            ProviderEndpointInner::Smb(_, _) => ProviderKind::Smb,
        }
    }

    pub fn root(&self) -> &Path {
        match &self.inner {
            ProviderEndpointInner::Local(root)
            | ProviderEndpointInner::TestRemoteLocal(_, root)
            | ProviderEndpointInner::Sftp(_, root)
            | ProviderEndpointInner::Ftps(_, root)
            | ProviderEndpointInner::WebDav(_, root)
            | ProviderEndpointInner::Smb(_, root) => root,
        }
    }

    /// Bindet dieselbe bereits identitätsgeprüfte Remote-Sitzung an einen anderen
    /// virtuellen Pane-Root desselben Profil-Namespace. Für lokale Endpunkte wird
    /// bewusst keine implizite gemeinsame Rename-Grenze erfunden.
    pub fn with_root(&self, root: &Path) -> io::Result<Self> {
        match &self.inner {
            ProviderEndpointInner::Sftp(vfs, _) => Self::sftp(vfs.clone(), root),
            ProviderEndpointInner::Ftps(vfs, _) => Self::ftps(vfs.clone(), root),
            ProviderEndpointInner::WebDav(vfs, _) => Self::webdav(vfs.clone(), root),
            ProviderEndpointInner::Smb(vfs, _) => Self::smb(vfs.clone(), root),
            ProviderEndpointInner::Local(_) | ProviderEndpointInner::TestRemoteLocal(_, _) => {
                Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    tr("Lokale Pane-Roots teilen ohne gemeinsame descriptor-relative Wurzel keinen Rename-Schnellweg", "Local pane roots without a common descriptor-relative root cannot use the rename fast path"),
                ))
            }
        }
    }

    /// Liefert eine gehaltene VFS-Sicht für genau den bereits validierten Pane-Root.
    /// Lokale Endpunkte bleiben descriptor-relativ an diesen Root gebunden; Remote-
    /// Endpunkte behalten ihre kanonische Profilwurzel und Sitzungsidentität.
    pub fn file_context(&self) -> io::Result<(Arc<dyn Vfs>, PathBuf)> {
        let root = self.root().to_path_buf();
        let vfs: Arc<dyn Vfs> = match &self.inner {
            ProviderEndpointInner::Local(root)
            | ProviderEndpointInner::TestRemoteLocal(_, root) => Arc::new(LocalVfs::rooted(root)?),
            ProviderEndpointInner::Sftp(vfs, _) => vfs.clone(),
            ProviderEndpointInner::Ftps(vfs, _) => vfs.clone(),
            ProviderEndpointInner::WebDav(vfs, _) => vfs.clone(),
            ProviderEndpointInner::Smb(vfs, _) => vfs.clone(),
        };
        Ok((vfs, root))
    }

    /// Wirkungsbezogene gewöhnliche Dateiaktionen. Die SFTP-Sicht trägt nur
    /// beobachtete Pfadbelege; Materialisierung für Sync verwendet weiter SftpVfs.
    pub fn ordinary_file_context(&self) -> io::Result<(Arc<dyn Vfs>, PathBuf)> {
        match &self.inner {
            ProviderEndpointInner::Sftp(vfs, root) => {
                return Ok((
                    vfs.interactive_mutations(root, &Cancel::new(), None)?,
                    root.clone(),
                ))
            }
            ProviderEndpointInner::Ftps(vfs, root) => {
                return Ok((vfs.ordinary_mutations(root)?, root.clone()))
            }
            ProviderEndpointInner::Smb(vfs, root) => {
                return Ok((
                    vfs.ordinary_mutations(root, &Cancel::new(), None)?,
                    root.clone(),
                ))
            }
            ProviderEndpointInner::WebDav(vfs, root) => {
                return Ok((vfs.ordinary_delete(root)?, root.clone()))
            }
            _ => {}
        }
        self.file_context()
    }

    pub(crate) fn queue_reference(&self) -> crate::BidirectionalQueueEndpoint {
        use crate::BidirectionalQueueEndpoint as Q;
        let root = self.root().to_string_lossy().into_owned();
        match &self.inner {
            ProviderEndpointInner::Local(_) => Q::Local { root },
            ProviderEndpointInner::Sftp(vfs, _) => Q::Sftp {
                connection: Box::new(vfs.connection_config().clone()),
                root,
            },
            ProviderEndpointInner::Ftps(vfs, _) => Q::Ftps {
                connection: Box::new(vfs.connection_config().clone()),
                root,
            },
            ProviderEndpointInner::WebDav(vfs, _) => Q::WebDav {
                connection: Box::new(vfs.connection_config().clone()),
                root,
            },
            ProviderEndpointInner::Smb(vfs, _) => Q::Smb {
                connection: Box::new(vfs.connection_config().clone()),
                root,
            },
            ProviderEndpointInner::TestRemoteLocal(_, _) => Q::Local { root },
        }
    }
    pub(crate) fn content_sync_endpoint_binding(
        &self,
        identity: &crate::RootIdentity,
    ) -> io::Result<crate::EndpointBinding> {
        let account = match &self.inner {
            ProviderEndpointInner::Local(_) => None,
            ProviderEndpointInner::Sftp(vfs, _) => Some(vfs.account_digest()),
            ProviderEndpointInner::Ftps(vfs, _) => Some(vfs.account_digest()),
            ProviderEndpointInner::WebDav(vfs, _) => Some(vfs.identity().account_digest),
            ProviderEndpointInner::Smb(vfs, _) => Some(vfs.identity().account_digest),
            ProviderEndpointInner::TestRemoteLocal(_, _) => None,
        };
        match account {
            Some(account) => crate::EndpointBinding::remote(identity, account),
            None => crate::EndpointBinding::local(identity),
        }
    }
    pub(crate) fn matches_queue_endpoint(
        &self,
        endpoint: &crate::BidirectionalQueueEndpoint,
    ) -> bool {
        use crate::BidirectionalQueueEndpoint as Q;
        if self.root().to_str() != Some(endpoint.root()) {
            return false;
        }
        match (&self.inner, endpoint) {
            (ProviderEndpointInner::Local(_), Q::Local { .. }) => true,
            (ProviderEndpointInner::Sftp(vfs, _), Q::Sftp { connection, .. }) => {
                vfs.connection_config() == connection.as_ref()
            }
            (ProviderEndpointInner::Ftps(vfs, _), Q::Ftps { connection, .. }) => {
                vfs.connection_config() == connection.as_ref()
            }
            (ProviderEndpointInner::WebDav(vfs, _), Q::WebDav { connection, .. }) => {
                vfs.connection_config() == connection.as_ref()
            }
            (ProviderEndpointInner::Smb(vfs, _), Q::Smb { connection, .. }) => {
                vfs.connection_config() == connection.as_ref()
            }
            _ => false,
        }
    }

    pub fn content_sync_root_identity(&self, cancel: &Cancel) -> io::Result<crate::RootIdentity> {
        self.content_sync_context(false, cancel, None)?
            .root_identity(self.root())
    }

    pub(crate) fn content_sync_local_context(
        &self,
        plan: &SyncPlan,
        execution: crate::real_mode::LocalSyncExecution,
        quarantine: bool,
        owner: Option<InteractiveFileOwner>,
    ) -> io::Result<Arc<dyn Vfs>> {
        let ProviderEndpointInner::Local(root) = &self.inner else {
            return Err(invalid(tr(
                "Lokale Inhaltssync-Sicht benötigt einen lokalen Endpunkt",
                "The local content sync view requires a local endpoint",
            )));
        };
        let internal = crate::real_mode::is_home_root(root)?;
        let anchor = if quarantine && !internal {
            root.parent().ok_or_else(|| {
                invalid(tr(
                    "Lokales Ziel ohne Eltern",
                    "The local destination has no parent",
                ))
            })?
        } else {
            root.as_path()
        };
        let mut local = LocalVfs::rooted(anchor)?
            .with_file_commit_root(&LocalVfs::rooted(root)?)
            .with_sync_execution(Some(execution))
            .with_sync_parents(root, plan)?;
        if internal {
            local = local.with_sync_protected_entry(root);
        }
        if let Some(owner) = owner {
            local =
                local.with_required_temp_recovery(&owner.staging.queue, &owner.staging.operation);
        }
        Ok(Arc::new(local))
    }

    pub(crate) fn content_sync_delete_context(
        &self,
        cancel: &Cancel,
        owner: Option<InteractiveFileOwner>,
    ) -> io::Result<Arc<dyn Vfs>> {
        match &self.inner {
            ProviderEndpointInner::WebDav(vfs, root) => vfs.ordinary_delete(root),
            ProviderEndpointInner::Local(root)
            | ProviderEndpointInner::TestRemoteLocal(_, root) => {
                crate::content_sync::local_delete_context(root)
            }
            _ => self.content_sync_context(true, cancel, owner),
        }
    }

    pub(crate) fn finish_content_sync_result(
        &self,
        result: io::Result<SyncStats>,
    ) -> io::Result<SyncStats> {
        match &self.inner {
            ProviderEndpointInner::Ftps(vfs, _) => vfs.finish_sync_result(result, |stats| stats),
            _ => result,
        }
    }

    pub(crate) fn interactive_permission_context(
        &self,
        cancel: &Cancel,
    ) -> io::Result<Arc<dyn Vfs>> {
        match &self.inner {
            ProviderEndpointInner::Sftp(vfs, root) => {
                vfs.content_sync_context(root, cancel, None, Compare::ContentHash)
            }
            ProviderEndpointInner::Ftps(vfs, root) => vfs.content_sync_mutations(root),
            _ => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                tr(
                    "Provider unterstützt keinen gewöhnlichen Unix-Rechteeditor",
                    "The provider does not support the standard Unix permissions editor",
                ),
            )),
        }
    }

    pub(crate) fn content_sync_context(
        &self,
        target: bool,
        cancel: &Cancel,
        owner: Option<InteractiveFileOwner>,
    ) -> io::Result<Arc<dyn Vfs>> {
        self.content_sync_context_with_compare(target, cancel, owner, Compare::ContentHash)
    }

    pub(crate) fn content_sync_context_with_compare(
        &self,
        target: bool,
        cancel: &Cancel,
        owner: Option<InteractiveFileOwner>,
        compare: Compare,
    ) -> io::Result<Arc<dyn Vfs>> {
        match &self.inner {
            ProviderEndpointInner::Sftp(vfs, root) => {
                vfs.content_sync_context(root, cancel, owner, compare)
            }
            ProviderEndpointInner::Ftps(vfs, root) if target => vfs.content_sync_mutations(root),
            ProviderEndpointInner::Ftps(vfs, root) => vfs.ordinary_mutations(root),
            ProviderEndpointInner::Smb(vfs, root) if target => {
                vfs.content_sync_mutations(root, cancel, owner)
            }
            ProviderEndpointInner::Smb(vfs, root) => vfs.content_sync_reader(root, cancel, owner),
            ProviderEndpointInner::WebDav(vfs, root) if target => {
                vfs.content_sync_upload(root, cancel, owner)
            }
            ProviderEndpointInner::Local(root) => {
                let mut local = LocalVfs::rooted(root)?;
                if crate::real_mode::is_home_root(root)? {
                    local = local.with_sync_protected_entry(root);
                }
                Ok(Arc::new(if let Some(owner) = owner {
                    local.with_preferred_temp_recovery(
                        &owner.staging.queue,
                        &owner.staging.operation,
                    )
                } else {
                    local
                }))
            }
            _ => Ok(self.file_context()?.0),
        }
    }

    /// Nur für interaktives Öffnen und additive lokale Downloads.
    /// Der SFTP-Adapter liefert ausdrücklich keine Planner-Root-/Listingbelege.
    pub fn interactive_file_read_context(
        &self,
        items: &[PathBuf],
        cancel: &Cancel,
    ) -> io::Result<(Arc<dyn Vfs>, PathBuf)> {
        if let ProviderEndpointInner::Sftp(vfs, root) = &self.inner {
            return Ok((vfs.interactive_files(root, items, cancel)?, root.clone()));
        }
        self.file_context()
    }

    /// Gemeinsame Auswahl der interaktiven Inhaltsklasse für GUI, CLI und Queue.
    /// Lokale additive Inhaltsauswahlen verwenden die eng gebundene WebDAV-Sicht.
    pub fn interactive_file_contexts(
        &self,
        target: &Self,
        items: &[PathBuf],
        move_source: bool,
        overwrite: bool,
        cancel: &Cancel,
    ) -> io::Result<InteractiveFileContexts> {
        self.interactive_file_contexts_owned(target, items, move_source, overwrite, cancel, None)
    }

    pub(crate) fn verify_ftp_uploads(&mut self) {
        if let ProviderEndpointInner::Ftps(vfs, _) = &mut self.inner {
            Arc::make_mut(vfs).verify_ordinary_uploads();
        }
    }

    pub(crate) fn interactive_file_contexts_owned(
        &self,
        target: &Self,
        items: &[PathBuf],
        move_source: bool,
        overwrite: bool,
        cancel: &Cancel,
        owner: Option<InteractiveFileOwner>,
    ) -> io::Result<InteractiveFileContexts> {
        self.validate_interactive_file_transfer(target, move_source, overwrite)?;
        // Die reine Leseseite benötigt keinen Probenindex. Benötigte FTPS-
        // Schreibseiten dagegen vor den Proben anderer Provider prüfen.
        if move_source {
            if let ProviderEndpointInner::Ftps(vfs, _) = &self.inner {
                vfs.require_mutation_owner()?;
            }
        }
        if let ProviderEndpointInner::Ftps(vfs, _) = &target.inner {
            vfs.require_mutation_owner()?;
        }
        crate::fileops::validate_file_operation_paths(items, target.root())?;
        if move_source {
            if let (
                ProviderEndpointInner::Sftp(source, root),
                ProviderEndpointInner::Sftp(destination, target_root),
            ) = (&self.inner, &target.inner)
            {
                if Arc::ptr_eq(source, destination) {
                    let move_owner = owner.as_ref().map(|owner| InteractiveFileOwner {
                        staging: owner.staging.clone(),
                        profiles: owner.profiles.clone(),
                    });
                    if let Some(context) = source.interactive_shared_move(
                        root,
                        target_root,
                        items,
                        cancel,
                        move_owner,
                    )? {
                        return Ok(InteractiveFileContexts {
                            source_vfs: context.clone(),
                            target_vfs: context,
                            target_capabilities: None,
                        });
                    }
                }
            }
        }
        if target.kind() == ProviderKind::Local && !move_source && !overwrite {
            if let ProviderEndpointInner::WebDav(vfs, root) = &self.inner {
                return Ok(InteractiveFileContexts {
                    source_vfs: vfs.interactive_files(root, items, cancel)?,
                    target_vfs: target.file_context()?.0,
                    target_capabilities: None,
                });
            }
        }
        let mut source_vfs = if self.kind() == ProviderKind::Sftp
            && target.kind() == ProviderKind::Local
            && !move_source
            && !overwrite
        {
            self.interactive_file_read_context(items, cancel)?.0
        } else if let ProviderEndpointInner::Sftp(vfs, root) = &self.inner {
            vfs.interactive_mutation_source(
                root,
                items,
                cancel,
                owner.as_ref().map(|owner| InteractiveFileOwner {
                    staging: owner.staging.clone(),
                    profiles: owner.profiles.clone(),
                }),
            )?
        } else if let ProviderEndpointInner::Smb(vfs, root) = &self.inner {
            if target.kind() == ProviderKind::Local && !move_source && !overwrite {
                vfs.interactive_files(root, items, cancel)?
            } else {
                vfs.ordinary_mutations(
                    root,
                    cancel,
                    owner.as_ref().map(|o| InteractiveFileOwner {
                        staging: o.staging.clone(),
                        profiles: o.profiles.clone(),
                    }),
                )?
            }
        } else if let ProviderEndpointInner::Ftps(vfs, root) = &self.inner {
            if target.kind() == ProviderKind::Local && !move_source && !overwrite {
                vfs.interactive_files(root, items, cancel)?
            } else {
                vfs.ordinary_mutations(root)?
            }
        } else {
            self.interactive_file_read_context(items, cancel)?.0
        };
        if self.kind() == ProviderKind::Local
            && matches!(target.kind(), ProviderKind::Ftps | ProviderKind::Smb)
            && !move_source
            && !overwrite
        {
            source_vfs = Arc::new(
                LocalVfs::rooted(self.root())?.with_verified_name_group_reads(items, cancel)?,
            );
        }
        if self.kind() == ProviderKind::Local && !move_source {
            if let ProviderEndpointInner::WebDav(vfs, root) = &target.inner {
                drop(source_vfs);
                let source_vfs: Arc<dyn Vfs> =
                    Arc::new(LocalVfs::rooted(self.root())?.with_verified_reads(items, cancel)?);
                let target_vfs = vfs.interactive_upload(root, cancel, owner)?;
                return Ok(InteractiveFileContexts {
                    source_vfs,
                    target_vfs,
                    target_capabilities: Some(crate::webdav::ordinary_upload_capabilities()),
                });
            }
        }
        Ok(InteractiveFileContexts {
            source_vfs,
            target_vfs: if let ProviderEndpointInner::Sftp(vfs, root) = &target.inner {
                vfs.interactive_mutations(root, cancel, owner)?
            } else if let ProviderEndpointInner::Smb(vfs, root) = &target.inner {
                vfs.ordinary_mutations(root, cancel, owner)?
            } else if let ProviderEndpointInner::Ftps(vfs, root) = &target.inner {
                vfs.ordinary_mutations(root)?
            } else if let ProviderEndpointInner::WebDav(vfs, root) = &target.inner {
                vfs.interactive_upload(root, cancel, owner)?
            } else {
                target.file_context()?.0
            },
            target_capabilities: (target.kind() == ProviderKind::WebDav)
                .then(crate::webdav::ordinary_upload_capabilities),
        })
    }

    pub fn validate_interactive_file_transfer(
        &self,
        target: &Self,
        move_source: bool,
        overwrite: bool,
    ) -> io::Result<()> {
        validate_interactive_file_transfer_request(
            self.kind(),
            target.kind(),
            move_source,
            overwrite,
        )
    }

    pub fn interactive_file_read_limitations(&self) -> Vec<String> {
        if self.kind() == ProviderKind::Sftp {
            vec![crate::sftp::sftp_content_read_limitation().into()]
        } else if self.kind() == ProviderKind::Ftps {
            vec![crate::ftps::ftp_content_read_limitation().into()]
        } else if self.kind() == ProviderKind::WebDav {
            vec![crate::webdav::webdav_content_read_limitation().into()]
        } else if self.kind() == ProviderKind::Smb {
            vec![crate::smb::smb_content_read_limitation().into()]
        } else {
            Vec::new()
        }
    }

    pub fn download_interactive_snapshot(
        &self,
        source: &Path,
        cache: &Path,
        cancel: &Cancel,
    ) -> io::Result<crate::RemoteSnapshot> {
        self.download_interactive_snapshot_with_options(
            source,
            cache,
            cancel,
            crate::SnapshotOptions::default(),
        )
    }

    pub fn download_interactive_snapshot_with_options(
        &self,
        source: &Path,
        cache: &Path,
        cancel: &Cancel,
        options: crate::SnapshotOptions,
    ) -> io::Result<crate::RemoteSnapshot> {
        let (vfs, _) = self.interactive_file_read_context(&[source.to_path_buf()], cancel)?;
        crate::download_remote_snapshot_with_options(vfs.as_ref(), source, cache, cancel, options)
    }

    pub fn verify_interactive_remote_original(
        &self,
        source: &Path,
        original: &crate::RemoteOriginalProof,
        cancel: &Cancel,
    ) -> io::Result<()> {
        let (vfs, _) = self.interactive_file_read_context(&[source.to_path_buf()], cancel)?;
        crate::verify_remote_original(vfs.as_ref(), source, original, cancel)
    }

    pub fn list_interactive(&self) -> io::Result<ProviderInteractiveListing> {
        if let ProviderEndpointInner::Sftp(vfs, root) = &self.inner {
            let listing = vfs.list_interactive_best_effort(root)?;
            return Ok(ProviderInteractiveListing {
                entries: listing.entries,
                omitted: listing.omitted,
                complete: false,
                security: Some(listing.security),
            });
        }
        let (vfs, root) = self.ordinary_file_context()?;
        let listing = vfs.list_complete(&root)?;
        if !listing.complete {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                tr(
                    "Provider-Listing ist nicht vollständig",
                    "The provider listing is incomplete",
                ),
            ));
        }
        Ok(ProviderInteractiveListing {
            entries: listing
                .entries
                .into_iter()
                .map(|listed| ProviderInteractiveEntry {
                    entry: listed.entry,
                    safely_decoded: listed.safely_decoded,
                    size_known: true,
                })
                .collect(),
            omitted: Vec::new(),
            complete: true,
            security: None,
        })
    }

    /// Verbindungsteilung benötigt dieselbe Profilroot-Abbildung; ein gemeinsamer
    /// physischer Servernamespace allein genügt bei FTPS dafür nicht.
    pub(crate) fn shares_connection_mapping(&self, other: &Self) -> bool {
        match (&self.inner, &other.inner) {
            (ProviderEndpointInner::Ftps(source, _), ProviderEndpointInner::Ftps(target, _)) => {
                source.shares_connection_mapping(target)
            }
            _ => true,
        }
    }

    /// Bindet die Namespace-Beziehung aus den Identitäten der beiden lebenden
    /// Sitzungen. Profil-IDs oder serialisierte Verbindungsdaten sind dafür kein
    /// Beweis: Zwei Profile können denselben Serverbaum zeigen und umgekehrt.
    ///
    /// Die Überlappungsprüfung ist Teil dieses lesenden Schritts und muss vor jeder
    /// Capability-Probe stattfinden, weil einzelne Providerproben mutieren können.
    pub fn shares_runtime_namespace(&self, other: &Self) -> io::Result<bool> {
        if let (ProviderEndpointInner::Sftp(source, _), ProviderEndpointInner::Sftp(target, _)) =
            (&self.inner, &other.inner)
        {
            if source.account_digest() != target.account_digest() {
                return Ok(false);
            }
        }
        // Verschiedene Providerklassen teilen keinen adressierbaren Namespace.
        // Dies behauptet keine atomare SFTP-Rootidentität und gibt weder Sync noch
        // Remote-Mutationen frei. Additive lokale Downloads ersetzen keine Quelle.
        if (self.kind() == ProviderKind::Sftp && other.kind() == ProviderKind::Local)
            || (self.kind() == ProviderKind::Local && other.kind() == ProviderKind::Sftp)
        {
            return Ok(false);
        }
        let (source_vfs, source_root) = self.ordinary_file_context()?;
        let (target_vfs, target_root) = other.ordinary_file_context()?;
        let source_identity = source_vfs.root_identity(&source_root)?;
        let target_identity = target_vfs.root_identity(&target_root)?;
        let (same_namespace, source_path, target_path) = root_namespace_relation(
            &source_identity,
            &source_root,
            &target_identity,
            &target_root,
        );
        reject_related_paths(same_namespace, &source_path, &target_path)?;
        Ok(same_namespace)
    }

    /// Gewöhnliche Ordneraddition mit eigener Ausführungsklasse. Der WebDAV-Weg
    /// übernimmt keine Sync-/Löschfähigkeiten und setzt solche auch nicht frei.
    pub fn create_interactive_directory(
        &self,
        name: &str,
        expected_class: crate::DirectoryCreateExecutionClass,
    ) -> io::Result<crate::DirectoryCreateReport> {
        let name = if self.kind() == ProviderKind::Local {
            crate::validate_directory_create_name(name)?
        } else {
            crate::validate_directory_create_request(self.root(), name)?
        };
        crate::validate_directory_create_class(self.kind(), expected_class)?;
        if let ProviderEndpointInner::WebDav(vfs, root) = &self.inner {
            return vfs.create_interactive_directory(root, &name);
        }
        if let ProviderEndpointInner::Sftp(vfs, root) = &self.inner {
            let context = vfs.interactive_mutations(root, &Cancel::new(), None)?;
            let path = crate::path::join_remote_path(root, &name);
            context.create_dir(&path)?;
            return Ok(crate::DirectoryCreateReport {
                path,
                execution_class: expected_class,
                limitations: vec![crate::sftp::sftp_write_limitation().into()],
            });
        }
        if !matches!(
            &self.inner,
            ProviderEndpointInner::Ftps(_, _) | ProviderEndpointInner::Smb(_, _)
        ) {
            self.probe_directory_create_capability()?;
        }
        let (vfs, parent) = self.ordinary_file_context()?;
        let path = crate::create_dir(vfs.as_ref(), &parent, &name, &None)?;
        self.finish_ftps_intents()?;
        Ok(crate::DirectoryCreateReport {
            path,
            execution_class: expected_class,
            limitations: crate::directory_create_contract(self.kind()).limitations,
        })
    }

    /// Prüft ausschließlich exklusives Verzeichnisanlegen. Diese schmale Fähigkeit
    /// hängt bewusst weder an Upload noch Replace, Quarantäne oder Mirror.
    pub fn probe_directory_create_capability(&self) -> io::Result<RemoteCapabilities> {
        match &self.inner {
            ProviderEndpointInner::Local(_) | ProviderEndpointInner::TestRemoteLocal(_, _) => {
                Ok(RemoteCapabilities {
                    exclusive_directory_create: true,
                    ..RemoteCapabilities::default()
                })
            }
            ProviderEndpointInner::Sftp(vfs, root) => {
                vfs.probe_directory_create_capability_at(root)
            }
            ProviderEndpointInner::Ftps(vfs, root) => {
                vfs.probe_directory_create_capability_at(root)
            }
            ProviderEndpointInner::WebDav(vfs, root) => {
                vfs.probe_directory_create_capability_at(root)
            }
            ProviderEndpointInner::Smb(vfs, root) => vfs.probe_directory_create_capability_at(root),
        }
    }

    /// Momentaufnahme der aktuell tatsächlich gebundenen Sync-Zielwirkungen. Der
    /// Aufrufer muss die nötigen Verhaltensproben zuvor ausgeführt haben.
    pub fn current_transfer_capabilities(&self) -> ProviderTransferCapabilities {
        match &self.inner {
            ProviderEndpointInner::Local(_) => ProviderTransferCapabilities::local(),
            ProviderEndpointInner::TestRemoteLocal(kind, _) => ProviderTransferCapabilities {
                target: *kind,
                add_only: true,
                update: matches!(kind, ProviderKind::Sftp | ProviderKind::Smb),
                mirror: *kind == ProviderKind::Smb,
                available_space_known: true,
                quarantine_verified: matches!(kind, ProviderKind::Sftp | ProviderKind::Smb),
                durable_directory_flush: *kind == ProviderKind::Smb,
            },
            ProviderEndpointInner::Sftp(vfs, _) => {
                ProviderTransferCapabilities::remote(self.kind(), vfs.capabilities())
            }
            ProviderEndpointInner::Ftps(vfs, _) => {
                ProviderTransferCapabilities::remote(self.kind(), vfs.capabilities())
            }
            ProviderEndpointInner::WebDav(vfs, _) => {
                ProviderTransferCapabilities::remote(self.kind(), vfs.capabilities())
            }
            ProviderEndpointInner::Smb(vfs, _) => {
                ProviderTransferCapabilities::remote(self.kind(), vfs.capabilities())
            }
        }
    }

    /// Bereitet ausschließlich die Wirkungen für den Restore eines vorhandenen
    /// Quarantäneeintrags vor: No-Replace-Rename plus atomare Manifestaktualisierung.
    /// Die Probe läuft unter der Single-Flight-Schranke des Aufrufers.
    pub fn probe_quarantine_restore_capability(&self) -> io::Result<()> {
        if !self.kind().quarantine_management_capabilities().restore {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                tr("Dieser Provider bindet Restore noch nicht atomar an den manifestierten Quarantänelauf", "This provider cannot yet atomically bind restore to the quarantine run recorded in the manifest"),
            ));
        }
        match &self.inner {
            ProviderEndpointInner::TestRemoteLocal(kind, _)
                if kind.supports_quarantine_management() =>
            {
                Ok(())
            }
            ProviderEndpointInner::Sftp(vfs, root) => {
                vfs.probe_add_only_capabilities_at(root)?;
                vfs.probe_rename_capability_at(root)?;
                require_quarantine_restore_contract(vfs.capabilities(), "SFTP")
            }
            ProviderEndpointInner::Smb(vfs, root) => {
                vfs.probe_add_only_capabilities_at(root)?;
                vfs.probe_rename_capability_at(root)?;
                require_quarantine_restore_contract(vfs.capabilities(), "SMB")
            }
            _ => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                tr(
                    "Dieser Provider besitzt keine verwaltbare Remote-Quarantäne",
                    "This provider has no manageable remote quarantine",
                ),
            )),
        }
    }

    /// Bereitet das endgültige Leeren eines vorhandenen Quarantänelaufs vor. Seit
    /// Lösch- und Uploadvertrag getrennt sind, genügt hier gezielt die Löschprobe;
    /// ein Datei-Upload ist für das Entfernen des manifestierten Laufs irrelevant.
    pub fn probe_quarantine_purge_capability(&self) -> io::Result<()> {
        if !self.kind().quarantine_management_capabilities().purge {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                tr("Dieser Provider bindet Purge noch nicht atomar an den manifestierten Quarantänelauf", "This provider cannot yet atomically bind purge to the quarantine run recorded in the manifest"),
            ));
        }
        match &self.inner {
            ProviderEndpointInner::TestRemoteLocal(kind, _)
                if kind.supports_quarantine_management() =>
            {
                Ok(())
            }
            ProviderEndpointInner::Sftp(vfs, root) => {
                require_quarantine_purge_contract(vfs.probe_delete_capability_at(root)?, "SFTP")
            }
            ProviderEndpointInner::Smb(vfs, root) => {
                require_quarantine_purge_contract(vfs.probe_delete_capability_at(root)?, "SMB")
            }
            _ => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                tr(
                    "Dieser Provider besitzt keine verwaltbare Remote-Quarantäne",
                    "This provider has no manageable remote quarantine",
                ),
            )),
        }
    }

    /// Meldet die gewöhnlichen Wirkungen ohne künstliche Schreibproben.
    /// Reale Berechtigungen und Bedingungen prüft erst die konkrete Operation.
    pub fn probe_file_capabilities(&self) -> io::Result<ProviderFileCapabilities> {
        self.file_capabilities(true, true)
    }

    /// Ein Kopierziel benötigt weder künstliche Quellentfernung noch
    /// Verzeichniscontainer. Die echte Tempdatei trägt seine erste Schreibwirkung.
    pub fn probe_file_target_capabilities(&self) -> io::Result<ProviderFileCapabilities> {
        self.file_capabilities(false, true)
    }

    /// Eine Move-Quelle benötigt keinen Datei-Commit- oder Renameversuch.
    pub fn probe_file_source_removal_capabilities(&self) -> io::Result<ProviderFileCapabilities> {
        self.probe_file_capabilities()
    }

    fn file_capabilities(
        &self,
        probe_source_removal: bool,
        _probe_content: bool,
    ) -> io::Result<ProviderFileCapabilities> {
        let provider = self.kind();
        if let ProviderEndpointInner::Ftps(vfs, _) = &self.inner {
            vfs.ordinary_preparation_ready()?;
        }
        let mut limitations = Vec::new();
        let mut blockers = Vec::new();
        let (copy_new, copy_new_best_effort, rename_noreplace, remove_source_best_effort) =
            match &self.inner {
                ProviderEndpointInner::Local(root)
                | ProviderEndpointInner::TestRemoteLocal(_, root) => {
                    let assured = LocalVfs::rooted(root)?.file_commit_class_at(root)?
                        == crate::vfs::FileCommitClass::Assured;
                    if !assured {
                        limitations.push(crate::vfs::local_file_commit_limitation().into());
                    }
                    if provider != ProviderKind::Local {
                        blockers.push(tr("Starkes Ersetzen benötigt ein identitätsgebundenes bedingtes Rename; die gewöhnliche Klasse verwendet stattdessen dauerhaftes Best Effort", "Assured replacement requires an identity-bound conditional rename. Ordinary operations can use permanent best-effort replacement.").into());
                    }
                    (assured, !assured, assured, true)
                }
                ProviderEndpointInner::Sftp(vfs, root) => {
                    vfs.interactive_mutations(root, &Cancel::new(), None)?;
                    limitations.push(crate::sftp::sftp_write_limitation().into());
                    (false, true, false, probe_source_removal)
                }
                ProviderEndpointInner::Ftps(_, _) => {
                    limitations.push(ordinary_remote_limitation(provider).into());
                    (false, true, false, probe_source_removal)
                }
                ProviderEndpointInner::Smb(_, _) => {
                    limitations.push(ordinary_remote_limitation(provider).into());
                    (true, false, true, probe_source_removal)
                }
                ProviderEndpointInner::WebDav(_, _) => {
                    return Ok(crate::webdav::ordinary_upload_capabilities())
                }
            };
        limitations.push(tr("Bestätigte vorhandene reguläre Dateien können als Best Effort ersetzt werden: Die Altversion wird ohne Quarantäne dauerhaft verworfen; Zielbestand unmittelbar vorher prüfen, genau eine Mutation und Ergebnisreadback.", "Confirmed existing regular files can be replaced on a best-effort basis. The old version is permanently discarded without quarantine. The destination listing is checked immediately before a single mutation, and the result is read back.").into());
        if remove_source_best_effort {
            limitations.push(tr("Move-Quellen werden als Best Effort nach vollständigem frischem Readback manifestgebunden Blatt für Blatt und Ordner nur leer entfernt; zwischen Readback und Einzelwirkung bleibt ein Austauschfenster.", "Move sources are removed on a best-effort basis after a fresh, complete readback. Each leaf is matched against the manifest and removed individually, and folders are removed only when empty. An item can still be replaced between readback and removal.").into());
        }
        Ok(ProviderFileCapabilities {
            provider,
            copy_new,
            copy_new_best_effort,
            replace: false,
            replace_best_effort: true,
            remove_source: false,
            remove_source_best_effort,
            rename_noreplace,
            limitations,
            blockers,
        })
    }

    /// Gewöhnliche Löschfreigabe ist rein lesend. Fehlende Quarantäne verhindert
    /// kein ausdrücklich dauerhaftes Löschen; strikte Restore-/Purgeverträge
    /// bleiben über ihre eigenen Methoden getrennt.
    pub fn probe_delete_capabilities(&self) -> io::Result<ProviderDeleteCapabilities> {
        let provider = self.kind();
        let (quarantine, permanent, limitations) = match &self.inner {
            ProviderEndpointInner::Local(_) => (false, false, Vec::new()),
            ProviderEndpointInner::TestRemoteLocal(kind, _) => (
                matches!(kind, ProviderKind::Sftp | ProviderKind::Smb),
                false,
                Vec::new(),
            ),
            ProviderEndpointInner::Sftp(vfs, root) => {
                vfs.interactive_mutations(root, &Cancel::new(), None)?;
                (
                    false,
                    true,
                    vec![
                        crate::sftp::sftp_write_limitation().into(),
                        crate::sftp::sftp_delete_limitation().into(),
                    ],
                )
            }
            _ => {
                (false, true, vec![ordinary_remote_limitation(provider).into(),
                    tr("Dauerhaftes Löschen ohne Wiederherstellung: vollständige Umfangsplanung, frische Einzelprüfung und Abwesenheitsreadback. Ein später Name-/Elternwechsel kann ein anderes Objekt treffen. WebDAV-Collection-DELETE bleibt wegen seiner nicht auf leere Ordner begrenzbaren rekursiven Wirkung technisch ausgespart; bestätigte Dateien bleiben einzeln entfernbar. Unklare Wirkungen werden nie automatisch wiederholt.", "Deletion is permanent, with no recovery. The full scope is planned, each item is checked again, and readback verifies that it is gone. A late name or parent change can affect another item. WebDAV collection DELETE is excluded because its recursive effect cannot be limited to empty folders. Confirmed files can still be removed individually. Operations with uncertain outcomes are never retried automatically.").into()])
            }
        };
        Ok(ProviderDeleteCapabilities {
            provider,
            quarantine,
            permanent,
            limitations,
            blockers: if quarantine || permanent {
                Vec::new()
            } else {
                vec![tr(
                    "Lokale Einträge verwenden den Systempapierkorb",
                    "Local items use the system trash",
                )
                .into()]
            },
        })
    }

    /// Gewöhnliches Rename prüft die tatsächliche Wirkung ohne künstliche Probe.
    pub fn probe_rename_capabilities(&self) -> io::Result<ProviderRenameCapabilities> {
        self.probe_rename_capabilities_inner(None)
    }

    /// Ermittelt die Garantie für den wirklichen Eintragstyp. Der Aufrufer
    /// übergibt den vorhandenen Namen; Typ und Fähigkeiten bestimmt der Core.
    pub fn probe_rename_capabilities_for_item(
        &self,
        path: &Path,
    ) -> io::Result<ProviderRenameCapabilities> {
        if self.kind() != ProviderKind::Ftps {
            return self.probe_rename_capabilities();
        }
        if path.parent() != Some(self.root()) {
            return Err(invalid(tr(
                "Rename-Quelle liegt nicht unmittelbar im gewählten Pane-Root",
                "The source to rename is not directly inside the selected pane root",
            )));
        }
        let entry = self.ordinary_file_context()?.0.stat(path)?;
        if entry.is_symlink || (!entry.is_file && !entry.is_dir) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                tr(
                    "FTPS-Rename benötigt eine normale Datei oder ein echtes Verzeichnis",
                    "FTPS rename requires a regular file or a real directory",
                ),
            ));
        }
        self.probe_rename_capabilities_for_types(entry.is_file, entry.is_dir)
    }

    pub(crate) fn probe_rename_capabilities_for_types(
        &self,
        files: bool,
        directories: bool,
    ) -> io::Result<ProviderRenameCapabilities> {
        if !files && !directories {
            return Err(invalid(tr(
                "Rename-Auswahl enthält keinen unterstützten Eintragstyp",
                "The rename selection contains an unsupported item type",
            )));
        }
        self.probe_rename_capabilities_inner(Some((files, directories)))
    }

    fn probe_rename_capabilities_inner(
        &self,
        _types: Option<(bool, bool)>,
    ) -> io::Result<ProviderRenameCapabilities> {
        let provider = self.kind();
        let mut assured = false;
        let mut best_effort = false;
        let mut limitations = Vec::new();
        let mut blockers = Vec::new();
        match &self.inner {
            ProviderEndpointInner::Local(root)
            | ProviderEndpointInner::TestRemoteLocal(_, root) => {
                assured = LocalVfs::rooted(root)?.file_commit_class_at(root)?
                    == crate::vfs::FileCommitClass::Assured;
                if !assured {
                    blockers.push(tr("Dieses lokale Volume unterstützt kein exklusives Rename; Kopieren bleibt als bestätigtes Best Effort verfügbar", "This local volume does not support exclusive rename. Copying is still available with best-effort confirmation.").into());
                }
            }
            ProviderEndpointInner::Sftp(vfs, root) => {
                vfs.interactive_mutations(root, &Cancel::new(), None)?;
                best_effort = true;
                limitations.push(crate::sftp::sftp_write_limitation().into());
            }
            ProviderEndpointInner::Ftps(_, _) => {
                best_effort = true;
                limitations.push(tr("FTP/FTPS prüft Quelle, Eltern und freien Zielnamen frisch und führt genau ein RNFR/RNTO aus. Zwischen Zielprüfung und Rename bleibt ein Kollisionsfenster; ein gleichzeitiger Name- oder Elternwechsel kann ein anderes Objekt treffen. Keine Tempdatei und kein Inhaltsdownload. Bei Antwortverlust bleibt der Ausgang unklar; kein automatischer Wiederholversuch.", "FTP/FTPS checks the source, parent folders, and availability of the destination name again, then sends one RNFR/RNTO sequence. A collision remains possible between the destination check and rename. A concurrent name or parent change can affect another item. The operation uses no temporary file or content download. If the reply is lost, the outcome remains uncertain and there is no automatic retry.").into());
            }
            ProviderEndpointInner::WebDav(vfs, root) => {
                match vfs.probe_rename_capability_at(root) {
                    Ok(_) => assured = true,
                    Err(error) => blockers.push(Self::probe_blocker_or_error(
                        error,
                        tr("WebDAV-Rename-Probe", "WebDAV rename probe"),
                    )?),
                }
            }
            ProviderEndpointInner::Smb(_, _) => {
                assured = true;
                limitations.push(tr("SMB schützt vorhandene Ziele mit serverseitigem No-Replace. Root, Elternpfade und Quellbelege werden frisch geprüft; das anfängliche Öffnen der Quelle bleibt pfadbasiert. Der anschließende Readback prüft alten und neuen Namen sowie den Ergebnistyp. Bei unklarem Ausgang beide Namen prüfen; kein automatischer Wiederholversuch.", "SMB protects existing destinations with server-side rename without replacement. The root, parent paths, and source records are checked again, but the initial open still uses the source path. Readback checks both names and the resulting item type. If the outcome is uncertain, check both names. There is no automatic retry.").into());
            }
        }
        // Beide Klassen sichern nur das ZIEL. Die Quelle ist in beiden über ihren
        // Pfad gebunden, deshalb hängt diese Einschränkung an jeder verfügbaren
        // Klasse — sonst hieße „abgesichert" fälschlich „ohne jede Einschränkung".
        // Sie steht bewusst hinten: Oberflächen, die nur den ersten Eintrag zeigen,
        // zeigen weiterhin die klassenspezifische Einschränkung.
        if assured || best_effort {
            limitations.push(crate::remote_rename::source_path_binding_limitation().to_string());
        }
        Ok(ProviderRenameCapabilities {
            provider,
            assured,
            best_effort,
            limitations,
            blockers,
        })
    }

    pub(crate) fn remote_batch_source(
        &self,
        path: &Path,
        cancel: &Cancel,
    ) -> io::Result<(crate::Entry, [u8; 32])> {
        match &self.inner {
            ProviderEndpointInner::Sftp(vfs, root) => vfs.batch_rename_source(root, path, cancel),
            ProviderEndpointInner::WebDav(vfs, root) if path.parent() == Some(root) => {
                vfs.batch_rename_source(path, cancel)
            }
            ProviderEndpointInner::Ftps(vfs, root) if path.parent() == Some(root) => {
                vfs.batch_rename_source(path, cancel)
            }
            ProviderEndpointInner::Smb(vfs, root) if path.parent() == Some(root) => {
                vfs.batch_rename_source(path)
            }
            _ => Err(invalid(tr(
                "Remote-Stapel benötigt einen unterstützten Endpunkt",
                "The remote batch operation requires a supported endpoint",
            ))),
        }
    }
    pub(crate) fn remote_batch_parents(
        &self,
        cancel: &Cancel,
    ) -> io::Result<Option<crate::sftp_batch_rename::ParentProof>> {
        match &self.inner {
            ProviderEndpointInner::Sftp(vfs, root) => {
                vfs.batch_rename_parents(root, cancel).map(Some)
            }
            ProviderEndpointInner::Smb(_, _) => Ok(None),
            ProviderEndpointInner::WebDav(vfs, root) => {
                vfs.batch_rename_parents(root, cancel).map(Some)
            }
            ProviderEndpointInner::Ftps(vfs, root) => {
                vfs.batch_rename_parents(root, cancel).map(Some)
            }
            _ => Err(invalid(tr(
                "Remote-Stapel benötigt einen unterstützten Endpunkt",
                "The remote batch operation requires a supported endpoint",
            ))),
        }
    }
    pub(crate) fn remote_batch_context(&self, cancel: &Cancel) -> io::Result<Arc<dyn Vfs>> {
        match &self.inner {
            ProviderEndpointInner::Sftp(vfs, root) => vfs.interactive_mutations(root, cancel, None),
            ProviderEndpointInner::Smb(vfs, root) => vfs.ordinary_mutations(root, cancel, None),
            ProviderEndpointInner::WebDav(vfs, _) => Ok(vfs.clone()),
            ProviderEndpointInner::Ftps(vfs, root) => {
                vfs.require_mutation_owner()?;
                vfs.ordinary_mutations(root)
            }
            _ => Err(invalid(tr(
                "Remote-Stapel benötigt einen unterstützten Endpunkt",
                "The remote batch operation requires a supported endpoint",
            ))),
        }
    }
    pub(crate) fn execute_webdav_batch_rename(
        &self,
        old: &Path,
        new_name: &str,
        identity: &crate::RootIdentity,
        parents: &crate::remote_batch_rename::ParentProof,
        source: [u8; 32],
    ) -> io::Result<(RenameReport, crate::remote_batch_rename::RemoteBatchRefresh)> {
        crate::validate_ordinary_rename_request(
            self.kind(),
            self.root(),
            old,
            new_name,
            Some(crate::RenameExecutionClass::BestEffort),
        )?;
        let ProviderEndpointInner::WebDav(vfs, _) = &self.inner else {
            return Err(invalid(tr(
                "WebDAV-Stapel braucht WebDAV",
                "This batch operation requires a WebDAV endpoint",
            )));
        };
        vfs.execute_batch_rename(old, new_name, identity, parents, source)
    }
    pub(crate) fn execute_smb_batch_spelling(
        &self,
        old: &Path,
        new_name: &str,
        identity: &crate::RootIdentity,
        source: [u8; 32],
    ) -> io::Result<()> {
        let ProviderEndpointInner::Smb(vfs, root) = &self.inner else {
            return Err(invalid(tr(
                "SMB-Schreibweisenstapel benötigt SMB",
                "The SMB name spelling batch requires an SMB endpoint",
            )));
        };
        crate::validate_ordinary_rename_request(ProviderKind::Smb, root, old, new_name, None)?;
        vfs.batch_spelling_rename(root, old, &root.join(new_name), identity, source)
    }

    pub(crate) fn execute_remote_batch_rename(
        &self,
        context: &dyn Vfs,
        old: &Path,
        new_name: &str,
        class: crate::RenameExecutionClass,
        limitations: Vec<String>,
    ) -> io::Result<RenameReport> {
        crate::validate_ordinary_rename_request(
            self.kind(),
            self.root(),
            old,
            new_name,
            if matches!(self.kind(), ProviderKind::Smb | ProviderKind::Ftps) {
                None
            } else {
                Some(class)
            },
        )?;
        // Dieselbe Einzelmutation wie F2; der Stapel hält die geprüfte Sitzung,
        // statt sie zwischen den Zeilen still neu zu binden.
        let report = crate::remote_rename::rename_with_class(
            context,
            old,
            new_name,
            &None,
            class,
            limitations,
            None,
        )?;
        self.finish_ftps_intents()?;
        Ok(report)
    }
    /// Gewöhnliche Umbenennung mit zuvor angezeigter Klasse. WebDAV verwendet
    /// seine eigene gebundene Einzelwirkung ohne künstliche Schreib-/Löschprobe.
    pub fn execute_ordinary_rename(
        &self,
        old_abs: &Path,
        new_name: &str,
        sandbox: &Option<PathBuf>,
        expected_class: Option<crate::RenameExecutionClass>,
    ) -> io::Result<RenameReport> {
        let name = crate::validate_ordinary_rename_request(
            self.kind(),
            self.root(),
            old_abs,
            new_name,
            expected_class,
        )?;
        match &self.inner {
            ProviderEndpointInner::WebDav(vfs, _) => vfs.execute_ordinary_rename(old_abs, &name),
            _ => self.execute_interactive_rename(old_abs, &name, sandbox),
        }
    }

    /// Führt eine interaktive Umbenennung in der stärksten frisch geprüften
    /// Ausführungsklasse aus: frisches Elternlisting, sichtbare Kollision, genau
    /// eine Mutation, Listing-Readback und nach Verbindungsverlust ausschließlich
    /// eine identitätsgeprüfte Zustandsklärung ohne Wiederholung der Mutation.
    pub fn execute_interactive_rename(
        &self,
        old_abs: &Path,
        new_name: &str,
        sandbox: &Option<PathBuf>,
    ) -> io::Result<RenameReport> {
        let new_name =
            crate::fileops::validate_interactive_rename_request(self.root(), old_abs, new_name)?;
        let capabilities = self.probe_rename_capabilities_for_item(old_abs)?;
        let class = capabilities.execution_class().ok_or_else(|| {
            crate::error::coded_error(
                io::ErrorKind::Unsupported,
                crate::error::ErrorCode::Unsupported,
                capabilities.blockers.join("; "),
            )
        })?;
        let (vfs, _) = self.ordinary_file_context()?;
        let limitations = capabilities.limitations.clone();
        let report = match &self.inner {
            ProviderEndpointInner::Ftps(ftps, _) => {
                let reclaim = || ftps.reconnect();
                crate::remote_rename::rename_with_class(
                    vfs.as_ref(),
                    old_abs,
                    &new_name,
                    sandbox,
                    class,
                    limitations,
                    Some(&reclaim),
                )
            }
            ProviderEndpointInner::Sftp(sftp, _) => {
                let reclaim = || sftp.reconnect();
                crate::remote_rename::rename_with_class(
                    vfs.as_ref(),
                    old_abs,
                    &new_name,
                    sandbox,
                    class,
                    limitations,
                    Some(&reclaim),
                )
            }
            ProviderEndpointInner::WebDav(webdav, _) => {
                let reclaim = || webdav.reconnect();
                crate::remote_rename::rename_with_class(
                    vfs.as_ref(),
                    old_abs,
                    &new_name,
                    sandbox,
                    class,
                    limitations,
                    Some(&reclaim),
                )
            }
            ProviderEndpointInner::Smb(smb, _) => {
                let reclaim = || smb.reconnect();
                crate::remote_rename::rename_with_class(
                    vfs.as_ref(),
                    old_abs,
                    &new_name,
                    sandbox,
                    class,
                    limitations,
                    Some(&reclaim),
                )
            }
            ProviderEndpointInner::Local(_) | ProviderEndpointInner::TestRemoteLocal(_, _) => {
                crate::remote_rename::rename_with_class(
                    vfs.as_ref(),
                    old_abs,
                    &new_name,
                    sandbox,
                    class,
                    limitations,
                    None,
                )
            }
        }?;
        self.finish_ftps_intents()?;
        Ok(report)
    }

    /// Vollständige Inhaltssicht der expliziten Best-Effort-Klasse; die dauerhafte
    /// Paarbindung verwendet weiterhin die echte Konto- und Rootidentität.
    pub(crate) fn content_sync_snapshot_context(
        &self,
        cancel: &Cancel,
    ) -> io::Result<(Arc<dyn Vfs>, PathBuf, crate::EndpointBinding)> {
        let root = self.root().to_path_buf();
        match &self.inner {
            ProviderEndpointInner::Local(_) | ProviderEndpointInner::TestRemoteLocal(_, _) => {
                validate_real_target(&root)?
            }
            _ => validate_remote_root(&root, tr("Remote-Inhaltssync", "Remote content sync"))?,
        }
        let vfs = self.content_sync_context(false, cancel, None)?;
        let identity = vfs.root_identity(&root)?;
        validate_bound_sync_target(&identity, &root)?;
        let account = match &self.inner {
            ProviderEndpointInner::Local(_) | ProviderEndpointInner::TestRemoteLocal(_, _) => None,
            ProviderEndpointInner::Sftp(vfs, _) => Some(vfs.account_digest()),
            ProviderEndpointInner::Ftps(vfs, _) => Some(vfs.account_digest()),
            ProviderEndpointInner::WebDav(vfs, _) => Some(vfs.identity().account_digest),
            ProviderEndpointInner::Smb(vfs, _) => Some(vfs.identity().account_digest),
        };
        let binding = match account {
            Some(account) => crate::EndpointBinding::remote(&identity, account)?,
            None => crate::EndpointBinding::local(&identity)?,
        };
        Ok((vfs, root, binding))
    }

    /// Liefert eine gehaltene Lesesicht samt dauerhafter Paarbindung. Beide Seiten
    /// eines bidirektionalen Paars sind spätere Ziele; gefährliche Root-Wurzeln werden
    /// deshalb bereits in der reinen Planstufe wie Realmodus-Ziele abgelehnt.
    pub(crate) fn bidirectional_snapshot_context(
        &self,
    ) -> io::Result<(Arc<dyn Vfs>, PathBuf, crate::EndpointBinding)> {
        let root = self.root().to_path_buf();
        let (vfs, account_digest): (Arc<dyn Vfs>, Option<[u8; 32]>) = match &self.inner {
            ProviderEndpointInner::Local(root)
            | ProviderEndpointInner::TestRemoteLocal(_, root) => {
                validate_real_target(root)?;
                let parent = root.parent().ok_or_else(|| {
                    invalid(tr(
                        "Lokaler Endpunkt besitzt keinen Elternordner",
                        "The local endpoint has no parent folder",
                    ))
                })?;
                let vfs = LocalVfs::rooted(parent)?;
                let vfs = if crate::real_mode::is_home_root(root)? {
                    vfs.with_sync_protected_entry(root)
                } else {
                    vfs
                };
                (Arc::new(vfs), None)
            }
            ProviderEndpointInner::Sftp(vfs, root) => {
                validate_remote_target(root)?;
                (vfs.clone(), Some(vfs.account_digest()))
            }
            ProviderEndpointInner::Ftps(vfs, root) => {
                validate_remote_target(root)?;
                (vfs.clone(), Some(vfs.account_digest()))
            }
            ProviderEndpointInner::WebDav(vfs, root) => {
                validate_remote_target(root)?;
                (vfs.clone(), Some(vfs.identity().account_digest))
            }
            ProviderEndpointInner::Smb(vfs, root) => {
                validate_remote_target(root)?;
                (vfs.clone(), Some(vfs.identity().account_digest))
            }
        };
        let identity = vfs.root_identity(&root)?;
        validate_bound_sync_target(&identity, &root)?;
        let binding = match account_digest {
            Some(account) => crate::EndpointBinding::remote(&identity, account)?,
            None => crate::EndpointBinding::local(&identity)?,
        };
        Ok((vfs, root, binding))
    }

    fn materialize(self, target: bool) -> io::Result<MaterializedEndpoint> {
        match self.inner {
            ProviderEndpointInner::Local(root)
            | ProviderEndpointInner::TestRemoteLocal(_, root) => {
                let parent = root
                    .parent()
                    .ok_or_else(|| {
                        invalid(tr(
                            "Lokaler Endpunkt besitzt keinen Elternordner",
                            "The local endpoint has no parent folder",
                        ))
                    })?
                    .to_path_buf();
                if target {
                    validate_real_target(&root)?;
                }
                let internal_quarantine = crate::real_mode::is_home_root(&root)?;
                let anchor = if target { &parent } else { &root };
                let vfs = LocalVfs::rooted(anchor)?;
                let vfs = if internal_quarantine {
                    vfs.with_sync_protected_entry(&root)
                } else {
                    vfs
                };
                let target_parent = if target && internal_quarantine {
                    root.clone()
                } else {
                    parent
                };
                Ok(MaterializedEndpoint {
                    vfs: RunVfs::Local(Box::new(vfs)),
                    root,
                    target_parent,
                })
            }
            ProviderEndpointInner::Sftp(vfs, root) => {
                materialize_remote(RunVfs::Sftp(vfs), root, target)
            }
            ProviderEndpointInner::Ftps(vfs, root) => {
                materialize_remote(RunVfs::Ftps(vfs), root, target)
            }
            ProviderEndpointInner::WebDav(vfs, root) => {
                materialize_remote(RunVfs::WebDav(vfs), root, target)
            }
            ProviderEndpointInner::Smb(vfs, root) => {
                materialize_remote(RunVfs::Smb(vfs), root, target)
            }
        }
    }
}

struct MaterializedEndpoint {
    vfs: RunVfs,
    root: PathBuf,
    target_parent: PathBuf,
}

fn materialize_remote(
    vfs: RunVfs,
    root: PathBuf,
    target: bool,
) -> io::Result<MaterializedEndpoint> {
    if target {
        validate_remote_target(&root)?;
    }
    let parent = match root.parent() {
        Some(parent) => parent.to_path_buf(),
        None if !target => root.clone(),
        None => {
            return Err(invalid(tr(
                "Remote-Ziel besitzt keinen Eltern-Namespace",
                "The remote destination has no parent namespace",
            )))
        }
    };
    Ok(MaterializedEndpoint {
        vfs,
        root,
        target_parent: parent,
    })
}

/// Zur Laufzeit geprüfte Fähigkeiten genau einer Zielrichtung.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct ProviderTransferCapabilities {
    pub target: ProviderKind,
    pub add_only: bool,
    pub update: bool,
    pub mirror: bool,
    pub available_space_known: bool,
    pub quarantine_verified: bool,
    pub durable_directory_flush: bool,
}

impl ProviderTransferCapabilities {
    fn local() -> Self {
        Self {
            target: ProviderKind::Local,
            add_only: true,
            update: true,
            mirror: true,
            available_space_known: true,
            quarantine_verified: true,
            durable_directory_flush: true,
        }
    }

    fn remote(target: ProviderKind, value: crate::RemoteCapabilities) -> Self {
        Self {
            target,
            add_only: value.permits_add_only(),
            update: value.permits_update(),
            mirror: value.permits_mirror(),
            available_space_known: value.available_space,
            quarantine_verified: value.quarantine,
            durable_directory_flush: value.durable_directory_flush,
        }
    }

    fn permits(self, mode: SyncMode) -> bool {
        match mode {
            SyncMode::AddOnly => self.add_only,
            SyncMode::Update => self.update,
            SyncMode::Mirror => self.mirror,
        }
    }
}

pub struct PreparedSftpRealRun {
    source_vfs: RunVfs,
    target_vfs: RunVfs,
    source_root: PathBuf,
    target_root: PathBuf,
    quarantine_root: PathBuf,
    quarantine_run: PathBuf,
    preview: RealRunPreview,
    prepared_at: SystemTime,
    expires_at: SystemTime,
    capabilities: ProviderTransferCapabilities,
    staging: Option<crate::real_mode::RunStagingBinding>,
}

pub struct SftpRealRun {
    source_vfs: RunVfs,
    target_vfs: RunVfs,
    source_root: PathBuf,
    target_root: PathBuf,
    plan: SyncPlan,
    safety: Safety,
    audit: RealAuditContext,
}

pub type PreparedProviderRealRun = PreparedSftpRealRun;
pub type ProviderRealRun = SftpRealRun;

/// Kompatibilität für bereits geschlossen an eine FTPS-Queue gebundene Endpunkte.
/// Kontextfreie Starts stoppen vor Proben; neue Aufrufer verwenden die explizite
/// Fensterqueue-Factory. Der strikte Permit-/Quarantänevertrag bleibt unverändert.
pub fn prepare_provider_transfer(
    source: ProviderEndpoint,
    target: ProviderEndpoint,
    options: SyncOptions,
) -> io::Result<PreparedProviderRealRun> {
    options.validate()?;
    // Ein schon geschlossen gebundener FTPS-Owner hält seinen echten privaten
    // Queuekontext; alle anderen öffentlichen Starts benötigen die explizite Factory.
    let owner=match (&target.inner,&source.inner) {
        (ProviderEndpointInner::Ftps(vfs,_),_)=>Some(vfs.staging_owner_context()?),
        (_,ProviderEndpointInner::Ftps(vfs,_))=>Some(vfs.staging_owner_context()?),
        _=>None,
    }.ok_or_else(||coded_error(io::ErrorKind::Unsupported,ErrorCode::Unsupported,tr("Provider-Sync benötigt den privaten Fensterqueue-Kontext; prepare_provider_transfer_for_queue verwenden", "Provider sync requires the private window queue context. Use prepare_provider_transfer_for_queue.")))?;
    for endpoint in [&source, &target] {
        if let ProviderEndpointInner::Ftps(vfs, _) = &endpoint.inner {
            if vfs.staging_owner_context()?.queue.parent() != owner.queue.parent() {
                return Err(plan_drift(tr(
                    "Provider-Endpunkte gehören zu verschiedenen privaten Queuekontexten",
                    "The provider endpoints belong to different private queue contexts",
                )));
            }
        }
    }
    let registry = crate::staging_guard::KnownStagingRegistry::for_owner(&owner)?;
    prepare_provider_transfer_bound(source, target, options, registry, owner)
}

pub fn prepare_provider_transfer_for_queue(
    queue: &crate::OperationQueue,
    source: ProviderEndpoint,
    target: ProviderEndpoint,
    options: SyncOptions,
) -> io::Result<PreparedProviderRealRun> {
    prepare_provider_transfer_owned(queue, None, source, target, options)
}
pub(crate) fn prepare_provider_transfer_owned(
    queue: &crate::OperationQueue,
    operation: Option<&str>,
    source: ProviderEndpoint,
    target: ProviderEndpoint,
    options: SyncOptions,
) -> io::Result<PreparedProviderRealRun> {
    options.validate()?;
    let registry = crate::staging_guard::KnownStagingRegistry::for_queue(queue)?;
    let source = source.with_queue_owner(queue, operation, &[])?;
    let target = target.with_queue_owner(queue, operation, &[])?;
    let owner = match &target.inner {
        ProviderEndpointInner::Ftps(vfs, _) => vfs.staging_owner_context()?,
        _ => queue.ftps_owner(operation)?.0,
    };
    prepare_provider_transfer_bound(source, target, options, registry, owner)
}
fn prepare_provider_transfer_bound(
    source: ProviderEndpoint,
    target: ProviderEndpoint,
    options: SyncOptions,
    registry: crate::staging_guard::KnownStagingRegistry,
    owner: crate::local_staging::StagingOwner,
) -> io::Result<PreparedProviderRealRun> {
    let cancel = Cancel::new();
    let (sv, sr, sb) = source.content_sync_snapshot_context(&cancel)?;
    let (tv, tr, tb) = target.content_sync_snapshot_context(&cancel)?;
    let staging = crate::real_mode::RunStagingBinding::new(
        registry,
        [
            crate::staging_guard::StagingEndpoint {
                vfs: sv,
                root: sr,
                binding: sb,
            },
            crate::staging_guard::StagingEndpoint {
                vfs: tv,
                root: tr,
                binding: tb,
            },
        ],
        owner.clone(),
    )?;
    let source = source.materialize(false)?;
    let mut target = target.materialize(true)?;
    if let RunVfs::Local(local) = target.vfs {
        target.vfs = RunVfs::Local(Box::new(
            local.with_staging_owner(&owner.queue, &owner.operation),
        ));
    }
    prepare_remote_run_guarded(
        source.vfs,
        source.root,
        target.vfs,
        target.root,
        target.target_parent,
        options,
        Some(staging),
    )
}

/// Providerneutrale Variante für bidirektionale Gewinnerprojektionen. Der echte
/// Zielendpunkt wird erst hier materialisiert, damit dessen konkrete Remote-Proben,
/// Quarantäne und Sitzungsgeneration im normalen Realmodusvertrag bleiben.
pub(crate) fn prepare_projected_provider_transfer_guarded(
    source: Arc<dyn Vfs>,
    projection_root: PathBuf,
    target: ProviderEndpoint,
    options: SyncOptions,
    staging: Option<crate::real_mode::RunStagingBinding>,
) -> io::Result<PreparedProviderRealRun> {
    if let Some(binding) = &staging {
        binding.check(false, false)?;
    }
    let mut target = target.materialize(true)?;
    if let (Some(binding), RunVfs::Local(local)) = (&staging, &mut target.vfs) {
        let owner = binding.owner();
        **local = local
            .clone()
            .with_staging_owner(&owner.queue, &owner.operation);
    }
    prepare_remote_run_guarded(
        RunVfs::Projected(source),
        projection_root,
        target.vfs,
        target.root,
        target.target_parent,
        options,
        staging,
    )
}

/// Upload von einem gehaltenen lokalen Quellroot in einen virtuellen SFTP-Zielroot.
/// Die SFTP-Verbindung muss an dessen sicheren Eltern-Namespace gebunden sein.
pub fn prepare_sftp_upload(
    local_source: &Path,
    sftp: Arc<SftpVfs>,
    remote_target: &Path,
    options: SyncOptions,
) -> io::Result<PreparedSftpRealRun> {
    prepare_provider_transfer(
        ProviderEndpoint::local(local_source)?,
        ProviderEndpoint::sftp(sftp, remote_target)?,
        options,
    )
}

/// Download von einem virtuellen SFTP-Quellroot in einen gehaltenen lokalen Zielroot.
pub fn prepare_sftp_download(
    sftp: Arc<SftpVfs>,
    remote_source: &Path,
    local_target: &Path,
    options: SyncOptions,
) -> io::Result<PreparedSftpRealRun> {
    prepare_provider_transfer(
        ProviderEndpoint::sftp(sftp, remote_source)?,
        ProviderEndpoint::local(local_target)?,
        options,
    )
}

/// Upload in einen expliziten FTPS-Root. Server ohne erfolgreich geprüfte
/// STOU-/No-Replace-Semantik bleiben bereits in der Vorbereitung schreibgeschützt.
pub fn prepare_ftps_upload(
    local_source: &Path,
    ftps: Arc<FtpsVfs>,
    remote_target: &Path,
    options: SyncOptions,
) -> io::Result<PreparedSftpRealRun> {
    prepare_provider_transfer(
        ProviderEndpoint::local(local_source)?,
        ProviderEndpoint::ftps(ftps, remote_target)?,
        options,
    )
}

/// Download aus einem gebundenen FTPS-Root. Alle Zielmutationen laufen lokal über
/// denselben Quarantäne-, Permit- und Auditvertrag wie SFTP-Downloads.
pub fn prepare_ftps_download(
    ftps: Arc<FtpsVfs>,
    remote_source: &Path,
    local_target: &Path,
    options: SyncOptions,
) -> io::Result<PreparedSftpRealRun> {
    prepare_provider_transfer(
        ProviderEndpoint::ftps(ftps, remote_source)?,
        ProviderEndpoint::local(local_target)?,
        options,
    )
}

/// Upload in eine WebDAV-Collection. Das Ziel bleibt bis zum erfolgreichen
/// If-None-Match-/ETag-/MOVE-Gegenlauf auf AddOnly begrenzt.
pub fn prepare_webdav_upload(
    local_source: &Path,
    webdav: Arc<WebDavVfs>,
    remote_target: &Path,
    options: SyncOptions,
) -> io::Result<PreparedSftpRealRun> {
    prepare_provider_transfer(
        ProviderEndpoint::local(local_source)?,
        ProviderEndpoint::webdav(webdav, remote_target)?,
        options,
    )
}

/// Download aus einer gebundenen WebDAV-Collection in einen lokalen Root.
pub fn prepare_webdav_download(
    webdav: Arc<WebDavVfs>,
    remote_source: &Path,
    local_target: &Path,
    options: SyncOptions,
) -> io::Result<PreparedSftpRealRun> {
    prepare_provider_transfer(
        ProviderEndpoint::webdav(webdav, remote_source)?,
        ProviderEndpoint::local(local_target)?,
        options,
    )
}

/// Upload in eine verschlüsselte, identitätsgebundene SMB3-Freigabe.
pub fn prepare_smb_upload(
    local_source: &Path,
    smb: Arc<SmbVfs>,
    remote_target: &Path,
    options: SyncOptions,
) -> io::Result<PreparedSftpRealRun> {
    prepare_provider_transfer(
        ProviderEndpoint::local(local_source)?,
        ProviderEndpoint::smb(smb, remote_target)?,
        options,
    )
}

/// Download aus einer verschlüsselten SMB3-Freigabe in einen lokalen Root.
pub fn prepare_smb_download(
    smb: Arc<SmbVfs>,
    remote_source: &Path,
    local_target: &Path,
    options: SyncOptions,
) -> io::Result<PreparedSftpRealRun> {
    prepare_provider_transfer(
        ProviderEndpoint::smb(smb, remote_source)?,
        ProviderEndpoint::local(local_target)?,
        options,
    )
}

fn bind_nonoverlapping_roots_before_probe<T>(
    source_vfs: &RunVfs,
    source_root: &Path,
    target_vfs: &RunVfs,
    target_root: &Path,
    probe: impl FnOnce() -> io::Result<T>,
) -> io::Result<(crate::RootIdentity, crate::RootIdentity, T)> {
    // Der rote Gegenbeleg bindet diese Reihenfolge: Eine Capability-Probe kann
    // mutieren und darf daher erst nach der vollständig geprüften Root-Beziehung
    // laufen.
    let source_identity = source_vfs.as_vfs().root_identity(source_root)?;
    let target_identity = target_vfs.as_vfs().root_identity(target_root)?;
    validate_bound_sync_target(&target_identity, target_root)?;
    if !source_vfs.is_projected() {
        reject_overlapping_roots(&source_identity, source_root, &target_identity, target_root)?;
    }
    let probe_result = probe()?;
    Ok((source_identity, target_identity, probe_result))
}

fn probe_target_add_only_for_mode<T>(
    mode: SyncMode,
    uses_local_restore_probe: bool,
    target_vfs: &dyn Vfs,
    probe: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    if mode != SyncMode::AddOnly
        && !uses_local_restore_probe
        && !target_vfs.supports_bound_restore_probe()
    {
        return Err(coded_error(
            io::ErrorKind::Unsupported,
            ErrorCode::Unsupported,
            tr("Remote-Update und -Mirror benötigen proofgebundene Datei- und Ordneranlage, bedingtes Rename sowie bedingte Entfernung für die Restore-Probe; dieser Provider implementiert den vollständigen Vertrag nicht", "Remote Update and Mirror require creation of files and folders with identity verification, conditional rename, and conditional removal for the restore probe. This provider does not implement all of those operations."),
        ));
    }
    // Erst nach dem vollständigen Supportgate darf eine Capability-Probe eigene
    // Namen anlegen. Ein Provider ohne bedingten Cleanup erhält so gar keine
    // Gelegenheit, bei einem Fehler Probeobjekte zurückzulassen.
    probe()
}

#[cfg(test)]
fn prepare_remote_run(
    source_vfs: RunVfs,
    source_root: PathBuf,
    target_vfs: RunVfs,
    target_root: PathBuf,
    target_parent: PathBuf,
    options: SyncOptions,
) -> io::Result<PreparedSftpRealRun> {
    prepare_remote_run_guarded(
        source_vfs,
        source_root,
        target_vfs,
        target_root,
        target_parent,
        options,
        None,
    )
}
fn prepare_remote_run_guarded(
    source_vfs: RunVfs,
    source_root: PathBuf,
    target_vfs: RunVfs,
    target_root: PathBuf,
    target_parent: PathBuf,
    options: SyncOptions,
    staging: Option<crate::real_mode::RunStagingBinding>,
) -> io::Result<PreparedSftpRealRun> {
    // Optionssyntax ist reine Eingabevalidierung und muss vor jedem Listing sowie
    // erst recht vor mutierenden Capability-Proben scheitern können.
    options.validate()?;
    if options.mode != SyncMode::AddOnly
        && options.compare != Compare::ContentHash
        && !matches!(
            (&source_vfs, &target_vfs),
            (RunVfs::Local(_), RunVfs::Local(_))
        )
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            tr(
                "Der strikte Remote-Sync verlangt ContentHash für Update und Mirror",
                "Strict remote sync requires content hashing for Update and Mirror",
            ),
        ));
    }
    if source_vfs.is_webdav() && options.compare != Compare::ContentHash {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            tr(
                "WebDAV-Quellen verlangen ContentHash zusätzlich zur ETag-Bindung",
                "WebDAV sources require content hashing in addition to ETag binding",
            ),
        ));
    }
    let internal_quarantine =
        target_vfs.uses_local_restore_probe() && crate::real_mode::is_home_root(&target_root)?;
    if let Some(binding) = &staging {
        binding.check(false, false)?;
    }
    ensure_directory(source_vfs.as_vfs(), &source_root, tr("Quelle", "Source"))?;
    ensure_directory(target_vfs.as_vfs(), &target_root, tr("Ziel", "Destination"))?;

    let (source_identity, target_identity, mut remote_capabilities) =
        bind_nonoverlapping_roots_before_probe(
            &source_vfs,
            &source_root,
            &target_vfs,
            &target_root,
            || {
                probe_target_add_only_for_mode(
                    options.mode,
                    target_vfs.uses_local_restore_probe(),
                    target_vfs.as_vfs(),
                    || target_vfs.probe_target_add_only(&target_root),
                )
            },
        )?;
    let target_generation = if let Some(capabilities) = remote_capabilities {
        if !capabilities.permits_add_only() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                tr(
                    "Remote-Ziel erfüllt den geprüften AddOnly-Vertrag nicht",
                    "The remote destination does not meet the verified Add Only requirements",
                ),
            ));
        }
        target_vfs.remote_generation()
    } else {
        None
    };

    if staging.is_some() {
        if let Some(ftps) = target_vfs.ftps() {
            ftps.finish_operation_intents()?;
        }
    }
    if let Some(binding) = &staging {
        binding.check(false, false)?;
    }
    let source_listing =
        build_listing_proof(source_vfs.as_vfs(), &source_root, source_identity.clone());
    let target_listing =
        build_listing_proof(target_vfs.as_vfs(), &target_root, target_identity.clone());
    require_complete(tr("Quelle", "Source"), &source_listing)?;
    require_complete(tr("Ziel", "Destination"), &target_listing)?;

    let plan = sync::plan(
        source_vfs.as_vfs(),
        &source_root,
        target_vfs.as_vfs(),
        &target_root,
        &options,
    )?;
    // Eine bidirektionale Dateiersetzung nutzt absichtlich die Mirror-Plansemantik,
    // damit eine explizite Gewinnerentscheidung nicht wieder von mtime abhängt. Wenn
    // dieser konkrete Plan nichts entfernt, benötigt das Ziel dennoch nur den
    // geprüften Update-Vertrag. Der normale Mirror mit Entfernungen bleibt unverändert
    // an starke Verzeichnis-Dauerhaftigkeit gebunden.
    let required_target_mode = if options.mode == SyncMode::Mirror && plan.delete_count == 0 {
        SyncMode::Update
    } else {
        options.mode
    };
    let mut validation_options = options.clone();
    validation_options.mode = required_target_mode;
    if let Some(binding) = &staging {
        binding.check(false, false)?;
    }
    validate_real_plan(&plan, &validation_options)?;
    if required_target_mode == SyncMode::Mirror
        && remote_capabilities.is_some_and(|value| !value.durable_directory_flush)
    {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            tr(
                "Remote-Mirror bleibt ohne starke Verzeichnis-Dauerhaftigkeit gesperrt",
                "Remote Mirror requires strong directory durability",
            ),
        ));
    }

    if options.mode != SyncMode::AddOnly {
        // SFTP/SMB entfernen die künstliche Restore-Datei über ihr eigenes,
        // sitzungsgebundenes Lösch-Gate. Der vorausgehende Upload-Beweis darf diese
        // unabhängige Wirkung nicht mehr nebenbei freischalten.
        target_vfs.probe_target_entry_delete(&target_root)?;
    }
    let (quarantine_root, quarantine_run, quarantine_identity, restore_probe_ok) =
        if options.mode == SyncMode::AddOnly && remote_capabilities.is_some() {
            // AddOnly verändert nie einen bestehenden Zieleintrag. Ein Provider ohne
            // Löschoperation braucht dafür weder Quarantäneordner noch Restore-Probe.
            // Der Zielroot selbst bindet als unveränderter Permit-Anker den Dummy-Lauf.
            (
                target_root.clone(),
                reserve_quarantine_run_name(target_vfs.as_vfs(), &target_root)?,
                target_identity.clone(),
                false,
            )
        } else {
            // Projektionen benutzen den Zielpfad als virtuelle Quelle. Die
            // echten Gegenstellen werden vor der Projektion geprüft.
            if !source_vfs.is_projected() {
                check_quarantine_source(
                    &source_identity,
                    &source_root,
                    &target_identity,
                    &target_root,
                    internal_quarantine,
                )?;
            }
            let quarantine_root = target_parent.join(crate::sync::exclude::QUARANTINE_DIR_NAME);
            if target_vfs.uses_local_restore_probe() {
                // Der lokale Realmodus besitzt seinen eigenen descriptor-relativen
                // Restorevertrag. Die hier eingeführte Providergrenze gilt für
                // Remote-Artefakte, deren Protokollnamen parallel austauschbar sind.
                ensure_quarantine_root(target_vfs.as_vfs(), &target_parent, &quarantine_root)?;
                if internal_quarantine {
                    crate::real_mode::protect_internal_quarantine(
                        target_vfs.as_vfs(),
                        &quarantine_root,
                    )?;
                }
                run_local_restore_probe(target_vfs.as_vfs(), &target_root, &quarantine_root)?;
            } else {
                let bound_quarantine = ensure_probe_quarantine_root(
                    target_vfs.as_vfs(),
                    &target_parent,
                    &quarantine_root,
                )?;
                run_bound_restore_probe(target_vfs.as_vfs(), &target_root, &bound_quarantine)?;
            }
            let quarantine_run =
                reserve_quarantine_run_name(target_vfs.as_vfs(), &quarantine_root)?;
            let quarantine_identity = target_vfs.as_vfs().root_identity(&quarantine_root)?;
            ensure_same_mount(&target_identity, &quarantine_identity)?;
            (quarantine_root, quarantine_run, quarantine_identity, true)
        };
    if options.mode != SyncMode::AddOnly {
        if let (Some(sftp), Some(generation)) = (target_vfs.sftp(), target_generation) {
            let capabilities = sftp.mark_quarantine_verified(generation)?;
            remote_capabilities = Some(capabilities);
        }
        if let (Some(smb), Some(generation)) = (target_vfs.smb(), target_generation) {
            let capabilities = smb.mark_quarantine_verified(generation)?;
            remote_capabilities = Some(capabilities);
        }
        if let (Some(ftps), Some(generation)) = (target_vfs.ftps(), target_generation) {
            let capabilities = ftps.mark_quarantine_verified(generation)?;
            remote_capabilities = Some(capabilities);
        }
        if let (Some(webdav), Some(generation)) = (target_vfs.webdav(), target_generation) {
            let capabilities = webdav.mark_quarantine_verified(generation)?;
            remote_capabilities = Some(capabilities);
        }
    }
    let capabilities = remote_capabilities
        .map_or_else(ProviderTransferCapabilities::local, |value| {
            ProviderTransferCapabilities::remote(target_vfs.kind(), value)
        });
    if !capabilities.permits(required_target_mode) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            if is_en() {
                format!(
                    "Destination direction {:?} does not meet the verified {:?} requirements",
                    capabilities.target, required_target_mode
                )
            } else {
                format!(
                    "Zielrichtung {:?} erfüllt den geprüften {:?}-Vertrag nicht",
                    capabilities.target, required_target_mode
                )
            },
        ));
    }
    let mut impact = impact_for_plan(&plan);
    match target_vfs.as_vfs().available_bytes(&target_root) {
        Ok(available) => {
            impact.available_bytes = available;
            impact.available_bytes_known = true;
        }
        Err(error)
            if remote_capabilities.is_some()
                && options.mode == SyncMode::AddOnly
                && !capabilities.available_space_known
                && error.kind() == io::ErrorKind::Unsupported => {}
        Err(error) => return Err(error),
    }
    if impact.available_bytes_known && impact.available_bytes < impact.required_available_bytes {
        return Err(io::Error::new(
            io::ErrorKind::StorageFull,
            if is_en() {
                format!(
                    "Not enough free space: {} bytes required, {} bytes available",
                    impact.required_available_bytes, impact.available_bytes
                )
            } else {
                format!(
                    "Zu wenig freier Platz: {} Bytes benötigt, {} Bytes verfügbar",
                    impact.required_available_bytes, impact.available_bytes
                )
            },
        ));
    }

    let prepared_at = SystemTime::now();
    let expires_at = prepared_at + REAL_PERMIT_LIFETIME;
    let base_plan_digest = binding_digest(
        &plan,
        &options,
        &source_identity,
        &target_identity,
        &quarantine_identity,
        &source_listing,
        &target_listing,
    )?;
    let target_capabilities_digest = target_vfs.as_vfs().safety_capabilities_digest()?;
    if staging.is_some() {
        if let Some(ftps) = target_vfs.ftps() {
            ftps.finish_operation_intents()?;
        }
    }
    if let Some(binding) = &staging {
        binding.check(false, false)?;
    }
    let mut plan_digest = bind_capabilities_digest(base_plan_digest, target_capabilities_digest);
    if let Some(binding) = &staging {
        plan_digest = binding.bind_digest(plan_digest)?;
    }
    let confirmation_phrase = confirmation_phrase(&target_root)?;
    let mut scope_warnings =
        crate::real_mode::sync_impact_warnings(&source_root, &target_root, &plan);
    if matches!(&target_identity, crate::real_mode::RootIdentity::Local(_)) {
        scope_warnings.extend(crate::real_mode::target_scope_warnings(&target_root)?);
    }
    if internal_quarantine {
        scope_warnings.push(if is_en() {
            format!(
                "The backup area {} is excluded from sync on both sides.",
                quarantine_root.display()
            )
        } else {
            format!(
            "Sicherungsbereich {} bleibt auf beiden Seiten ausdrücklich vom Sync ausgeschlossen.",
            quarantine_root.display()
        )
        });
    }
    let preview = RealRunPreview {
        source_identity,
        target_identity,
        quarantine_identity,
        source_listing,
        target_listing,
        plan,
        options: options.clone(),
        impact,
        plan_digest,
        confirmation_phrase,
        scope_warnings,
        prepared_at_unix_ms: unix_millis(prepared_at)?,
        expires_at_unix_ms: unix_millis(expires_at)?,
        restore_probe_ok,
        backup_confirmation_required: options.mode != SyncMode::AddOnly,
        provider_capabilities: Some(capabilities),
        local_execution: None,
    };
    Ok(PreparedSftpRealRun {
        source_vfs,
        target_vfs,
        source_root,
        target_root,
        quarantine_root,
        quarantine_run,
        preview,
        prepared_at,
        expires_at,
        capabilities,
        staging,
    })
}

impl PreparedSftpRealRun {
    pub(crate) fn limit_confirmation_deadline(&mut self, deadline: SystemTime) -> io::Result<()> {
        self.expires_at = self.expires_at.min(deadline);
        self.preview.expires_at_unix_ms = unix_millis(self.expires_at)?;
        Ok(())
    }

    pub fn preview(&self) -> &RealRunPreview {
        &self.preview
    }

    pub fn capabilities(&self) -> ProviderTransferCapabilities {
        self.capabilities
    }

    pub fn confirm_effects(self, effects_confirmed: bool) -> io::Result<SftpRealRun> {
        if !effects_confirmed {
            return Err(confirmation_mismatch(tr(
                "Remote-Sync-Wirkung wurde nicht bestätigt",
                "The effects of remote sync were not confirmed",
            )));
        }
        let phrase = self.preview.confirmation_phrase.clone();
        self.confirm(&phrase, true)
    }

    pub fn confirm(self, phrase: &str, backup_confirmed: bool) -> io::Result<SftpRealRun> {
        if phrase != self.preview.confirmation_phrase {
            return Err(confirmation_mismatch(tr(
                "Remote-Realmodus-Bestätigung stimmt nicht exakt überein",
                "The remote sync confirmation phrase does not match exactly",
            )));
        }
        if self.preview.backup_confirmation_required && !backup_confirmed {
            return Err(confirmation_mismatch(tr(
                "Remote-Update/Mirror benötigt ein bestätigtes unabhängiges Backup",
                "Remote Update and Mirror require confirmation of an independent backup",
            )));
        }
        let now = SystemTime::now();
        if now > self.expires_at {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                tr(
                    "Remote-Realmodus-Vorprüfung ist älter als zehn Minuten",
                    "The remote sync preparation is more than ten minutes old",
                ),
            ));
        }
        if !self.source_vfs.as_vfs().anchor_is_current()?
            || !self.target_vfs.as_vfs().anchor_is_current()?
        {
            return Err(plan_drift(tr(
                "Lokale Wurzel änderte sich seit der Remote-Vorschau",
                "The local root changed after the remote preview",
            )));
        }
        if self.target_vfs.current_transfer_capabilities() != self.capabilities {
            return Err(plan_drift(tr(
                "Geprüfte Ziel-Fähigkeiten änderten sich seit der Vorschau",
                "The verified destination capabilities changed after the preview",
            )));
        }
        if let Some(binding) = &self.staging {
            binding.check(false, false)?;
        }
        let source_identity = self.source_vfs.as_vfs().root_identity(&self.source_root)?;
        let target_identity = self.target_vfs.as_vfs().root_identity(&self.target_root)?;
        let quarantine_identity = self
            .target_vfs
            .as_vfs()
            .root_identity(&self.quarantine_root)?;
        if source_identity != self.preview.source_identity
            || target_identity != self.preview.target_identity
            || quarantine_identity != self.preview.quarantine_identity
        {
            return Err(plan_drift(tr(
                "Provider-, Root- oder Sitzungsidentität änderte sich seit der Vorschau",
                "The provider, root, or session identity changed after the preview",
            )));
        }
        let source_listing = build_listing_proof(
            self.source_vfs.as_vfs(),
            &self.source_root,
            source_identity.clone(),
        );
        let target_listing = build_listing_proof(
            self.target_vfs.as_vfs(),
            &self.target_root,
            target_identity.clone(),
        );
        require_complete(tr("Quelle", "Source"), &source_listing)?;
        require_complete(tr("Ziel", "Destination"), &target_listing)?;
        if source_listing != self.preview.source_listing
            || target_listing != self.preview.target_listing
        {
            return Err(plan_drift(tr(
                "Quelle oder Ziel änderte sich seit dem vollständigen Remote-Listing",
                "The source or destination changed after the complete remote listing",
            )));
        }
        let fresh_plan = sync::plan(
            self.source_vfs.as_vfs(),
            &self.source_root,
            self.target_vfs.as_vfs(),
            &self.target_root,
            &self.preview.options,
        )?;
        if fresh_plan != self.preview.plan {
            return Err(plan_drift(tr(
                "Remote-Plan änderte sich seit der Vorschau",
                "The remote sync plan changed after the preview",
            )));
        }
        let insufficient_space = if self.preview.impact.available_bytes_known {
            self.target_vfs
                .as_vfs()
                .available_bytes(&self.target_root)?
                < self.preview.impact.required_available_bytes
        } else {
            false
        };
        if insufficient_space {
            return Err(io::Error::new(
                io::ErrorKind::StorageFull,
                tr(
                    "Freier Platz reicht vor der Remote-Permit-Ausgabe nicht mehr aus",
                    "There is no longer enough free space to issue the remote permit",
                ),
            ));
        }

        if let Some(binding) = &self.staging {
            binding.check(false, false)?;
        }
        let mut permit = create_real_permit(RealPermitRequest {
            plan_digest: self.preview.plan_digest,
            target_capabilities_digest: self.target_vfs.as_vfs().safety_capabilities_digest()?,
            source_identity,
            target_identity,
            quarantine_identity,
            source_listing,
            target_listing,
            options: self.preview.options.clone(),
            source_root: self.source_root.clone(),
            target_root: self.target_root.clone(),
            quarantine_root: self.quarantine_root.clone(),
            issued_at: now.max(self.prepared_at),
            expires_at: self.expires_at,
        })?;
        if let Some(binding) = self.staging {
            permit.bind_staging_context(binding);
        }
        let audit = create_real_audit_context(
            self.preview.plan_digest,
            &self.preview.source_identity,
            &self.preview.target_identity,
            self.preview.impact.clone(),
            &self.quarantine_run,
            self.preview.restore_probe_ok,
        )?;
        let plan = self.preview.plan;
        let safety = Safety::real(permit, self.quarantine_run);
        Ok(SftpRealRun {
            source_vfs: self.source_vfs,
            target_vfs: self.target_vfs,
            source_root: self.source_root,
            target_root: self.target_root,
            plan,
            safety,
            audit,
        })
    }
}

impl SftpRealRun {
    pub fn plan(&self) -> &SyncPlan {
        &self.plan
    }

    pub fn execute(
        self,
        cancel: &Cancel,
        on_progress: &mut dyn FnMut(&Progress),
    ) -> io::Result<SyncStats> {
        let result = sync::execute(
            sync::ExecuteRequest {
                src: self.source_vfs.as_vfs(),
                src_root: &self.source_root,
                dst: self.target_vfs.as_vfs(),
                dst_root: &self.target_root,
                plan: &self.plan,
                safety: &self.safety,
            },
            cancel,
            on_progress,
        );
        let result = match self.target_vfs.ftps() {
            Some(ftps) => ftps.finish_sync_result(result, |stats| stats),
            None => result,
        };
        let stats = result?;
        if let Some(permit) = self.safety.real_permit() {
            permit.check_staging(true, true)?;
        }
        Ok(stats)
    }

    pub fn execute_with_audit(
        self,
        audit_path: &Path,
        cancel: &Cancel,
        on_progress: &mut dyn FnMut(&Progress),
    ) -> io::Result<SyncStats> {
        let success = self.execute_with_audit_detailed(audit_path, cancel, on_progress)?;
        success.validate_staging_completion()?;
        success.append_completion_audit()
    }

    pub(crate) fn execute_with_audit_detailed(
        self,
        audit_path: &Path,
        cancel: &Cancel,
        on_progress: &mut dyn FnMut(&Progress),
    ) -> io::Result<RealAuditExecutionSuccess> {
        let result = execute_real_with_audit_detailed(
            RealAuditRun {
                source_vfs: self.source_vfs.as_vfs(),
                source_root: &self.source_root,
                target_vfs: self.target_vfs.as_vfs(),
                target_root: &self.target_root,
                plan: &self.plan,
                safety: &self.safety,
                audit: &self.audit,
                audit_path,
            },
            cancel,
            on_progress,
        );
        match self.target_vfs.ftps() {
            Some(ftps) => ftps.finish_sync_result(result, |success| success.stats()),
            None => result,
        }
    }
}

fn ensure_directory(vfs: &dyn Vfs, root: &Path, role: &str) -> io::Result<()> {
    let entry = vfs.stat(root)?;
    if entry.is_dir && !entry.is_symlink {
        Ok(())
    } else {
        Err(invalid(if is_en() {
            format!("{role} is not a real directory")
        } else {
            format!("{role} ist kein echtes Verzeichnis")
        }))
    }
}

/// Das Profilpräfix kann den reservierten Ordner bereits oberhalb des
/// virtuellen Roots enthalten. Vor einer Schreibprobe den gebundenen Pfad prüfen.
pub(crate) fn validate_bound_sync_target(
    identity: &crate::RootIdentity,
    root: &Path,
) -> io::Result<()> {
    let (_, _, full) = root_namespace_relation(identity, root, identity, root);
    crate::sync::exclude::validate_not_quarantine_target(&full)
}

pub(crate) fn check_quarantine_source(
    source_identity: &crate::RootIdentity,
    source_root: &Path,
    target_identity: &crate::RootIdentity,
    target_root: &Path,
    internal: bool,
) -> io::Result<()> {
    let (shared, source, target) =
        root_namespace_relation(source_identity, source_root, target_identity, target_root);
    if !shared {
        return Ok(());
    }
    // Erst das Profil auflösen, dann den Geschwisterpfad bilden. Eine noch
    // fehlende Quarantäne hat selbst keine bindbare Verzeichnisidentität.
    let parent = if internal {
        target.as_path()
    } else {
        target.parent().ok_or_else(|| {
            invalid(tr(
                "Ziel ohne Elternordner",
                "The destination has no parent folder",
            ))
        })?
    };
    // Für den Profilpfad gilt derselbe Vergleich wie bei den Sync-Wurzeln.
    // Nur der reservierte Name ist in jeder ASCII-Schreibweise geschützt.
    let inside_backup = source
        .strip_prefix(parent)
        .ok()
        .and_then(|relative| relative.iter().next())
        .is_some_and(crate::sync::exclude::is_quarantine_os_name);
    if parent.starts_with(&source) || inside_backup {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Der Quarantänebereich überlappt die Quelle",
                "The quarantine area overlaps with the source",
            ),
        ));
    }
    Ok(())
}

pub(crate) fn reject_overlapping_roots(
    source_identity: &crate::RootIdentity,
    source_root: &Path,
    target_identity: &crate::RootIdentity,
    target_root: &Path,
) -> io::Result<()> {
    let (same_namespace, source_path, target_path) =
        root_namespace_relation(source_identity, source_root, target_identity, target_root);
    reject_related_paths(same_namespace, &source_path, &target_path)
}

pub(crate) fn root_namespace_relation(
    source_identity: &crate::RootIdentity,
    source_root: &Path,
    target_identity: &crate::RootIdentity,
    target_root: &Path,
) -> (bool, PathBuf, PathBuf) {
    fn canonical_remote_path(canonical_root: &str, virtual_root: &str) -> PathBuf {
        let mut full = PathBuf::from(canonical_root);
        for component in Path::new(virtual_root).components() {
            if let std::path::Component::Normal(name) = component {
                full = crate::path::join_remote_path(&full, &name.to_string_lossy());
            }
        }
        full
    }

    match (source_identity, target_identity) {
        (crate::RootIdentity::Local(_), crate::RootIdentity::Local(_)) => (
            // Alle lokalen Pfade teilen denselben Host-Namespace. Eine Mountgrenze
            // ändert die Rename-Fähigkeit, aber nicht die lexikalische Beziehung:
            // `/daten` enthält weiterhin `/daten/eingehangen`.
            true,
            source_root.to_path_buf(),
            target_root.to_path_buf(),
        ),
        (crate::RootIdentity::Sftp(source), crate::RootIdentity::Sftp(target)) => {
            let same_server = source.server.host == target.server.host
                && source.server.port == target.server.port
                && source.server.host_key == target.server.host_key
                && source.server.sftp_version == target.server.sftp_version
                && source.server.extensions_digest == target.server.extensions_digest;
            (
                same_server,
                canonical_remote_path(&source.server.canonical_root, &source.virtual_root),
                canonical_remote_path(&target.server.canonical_root, &target.virtual_root),
            )
        }
        (crate::RootIdentity::Ftps(source), crate::RootIdentity::Ftps(target)) => {
            let same_server = source.server.host == target.server.host
                && source.server.port == target.server.port
                && source.server.transport_security == target.server.transport_security
                && source.server.certificate == target.server.certificate
                && source.server.features_digest == target.server.features_digest
                && source.server.welcome_digest == target.server.welcome_digest;
            (
                same_server,
                canonical_remote_path(&source.server.canonical_root, &source.virtual_root),
                canonical_remote_path(&target.server.canonical_root, &target.virtual_root),
            )
        }
        (crate::RootIdentity::WebDav(source), crate::RootIdentity::WebDav(target)) => {
            let same_server = source.server.origin == target.server.origin
                && source.server.certificate == target.server.certificate
                && source.server.account_digest == target.server.account_digest
                && source.server.dav_header_digest == target.server.dav_header_digest
                && source.server.server_header_digest == target.server.server_header_digest;
            (
                same_server,
                canonical_remote_path(&source.server.canonical_root, &source.virtual_root),
                canonical_remote_path(&target.server.canonical_root, &target.virtual_root),
            )
        }
        (crate::RootIdentity::Smb(source), crate::RootIdentity::Smb(target)) => {
            let same_server = source.server.host == target.server.host
                && source.server.port == target.server.port
                && source.server.server_guid == target.server.server_guid
                && source.server.share == target.server.share
                && source.server.account_digest == target.server.account_digest
                && source.server.dialect == target.server.dialect
                && source.server.signing_active == target.server.signing_active
                && source.server.encryption_active == target.server.encryption_active
                && source.server.signing_algorithm == target.server.signing_algorithm
                && source.server.encryption_cipher == target.server.encryption_cipher;
            (
                same_server,
                canonical_remote_path(&source.server.canonical_root, &source.virtual_root),
                canonical_remote_path(&target.server.canonical_root, &target.virtual_root),
            )
        }
        _ => (false, source_root.to_path_buf(), target_root.to_path_buf()),
    }
}

fn reject_related_paths(
    same_namespace: bool,
    source_path: &Path,
    target_path: &Path,
) -> io::Result<()> {
    if same_namespace
        && (source_path.starts_with(target_path) || target_path.starts_with(source_path))
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            tr(
                "Provider-Quelle und -Ziel sind gleich oder ineinander verschachtelt",
                "The provider source and destination are identical or one contains the other",
            ),
        ));
    }
    Ok(())
}

fn validate_remote_target(path: &Path) -> io::Result<()> {
    validate_remote_root(path, tr("Remote-Ziel", "Remote destination"))?;
    if path == Path::new("/") {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            tr(
                "Gebundener Remote-Serverroot darf nicht selbst Ziel sein",
                "The bound remote server root cannot itself be the destination",
            ),
        ));
    }
    Ok(())
}

fn validate_remote_root(path: &Path, role: &str) -> io::Result<()> {
    if !crate::path::is_remote_absolute(path)
        || path.components().any(|part| part.as_os_str() == "..")
    {
        return Err(invalid(if is_en() {
            format!("{role} is not a safe absolute path")
        } else {
            format!("{role} ist kein sicherer absoluter Pfad")
        }));
    }
    Ok(())
}

fn require_complete(role: &str, proof: &crate::real_mode::ListingProof) -> io::Result<()> {
    if proof.complete {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            if is_en() {
                format!("The listing for {role} is incomplete")
            } else {
                format!("{role}-Listing ist unvollständig")
            },
        ))
    }
}

fn unix_millis(time: SystemTime) -> io::Result<u128> {
    time.duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .map_err(io::Error::other)
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    thread_local! {static TEST_PROVIDER_REGISTRIES:std::cell::RefCell<Vec<tempfile::TempDir>>=const {std::cell::RefCell::new(Vec::new())};}
    fn prepare_provider_transfer(
        source: ProviderEndpoint,
        target: ProviderEndpoint,
        options: SyncOptions,
    ) -> io::Result<PreparedProviderRealRun> {
        let root = tempfile::Builder::new()
            .permissions(
                <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o700),
            )
            .tempdir()?;
        let queue = crate::OperationQueue::open(root.path().join("operations-queue.json"))?;
        let result = super::prepare_provider_transfer_for_queue(&queue, source, target, options);
        TEST_PROVIDER_REGISTRIES.with(|roots| roots.borrow_mut().push(root));
        result
    }

    use crate::vfs::{CompleteDirectoryListing, MutationFailure, ProofListEntry};
    use crate::{Entry, RemoteCapabilities};
    use std::io::{Read, Write};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    #[test]
    fn smb_additive_lokale_auswahl_bindet_namensgruppen_und_auslassungsdrift() {
        smb_assert_local_name_group(["a", "A"]);
    }

    #[test]
    fn smb_additive_lokale_unicodegruppe_bindet_auslassungsdrift() {
        smb_assert_local_name_group(["é", "e\u{301}"]);
    }

    fn smb_assert_local_name_group(group: [&str; 2]) {
        let area = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(area.path()).unwrap();
        let source_root = root.join("source");
        let target_root = root.join("target");
        std::fs::create_dir(&source_root).unwrap();
        std::fs::create_dir(&target_root).unwrap();
        for name in [group[0], group[1], "good"] {
            std::fs::write(source_root.join(name), name).unwrap();
        }
        let source = ProviderEndpoint::local(&source_root).unwrap();
        let target = ProviderEndpoint::test_remote_local(ProviderKind::Smb, &target_root).unwrap();
        let items = [
            source_root.join(group[0]),
            source_root.join(group[1]),
            source_root.join("good"),
        ];
        let contexts = source
            .interactive_file_contexts(&target, &items, false, false, &Cancel::new())
            .unwrap();
        let tree = contexts
            .source_vfs
            .interactive_source_tree()
            .unwrap()
            .unwrap();
        assert_eq!((tree.files, tree.omitted.len()), (1, 2));
        let stats = crate::fileops::copy_items(
            crate::fileops::FileOperationRequest {
                src: contexts.source_vfs.as_ref(),
                dst: contexts.target_vfs.as_ref(),
                items: &items,
                dst_dir: &target_root,
                policy: crate::fileops::OverwritePolicy::Skip,
                sandbox: &None,
            },
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!((stats.files, stats.skipped), (1, 2));
        assert_eq!(std::fs::read(target_root.join("good")).unwrap(), b"good");
        assert_eq!(std::fs::read_dir(&target_root).unwrap().count(), 1);
        std::fs::write(source_root.join(group[0]), b"changed omitted member").unwrap();
        let error = contexts.source_vfs.interactive_source_tree().unwrap_err();
        assert_eq!(crate::error_code(&error), crate::ErrorCode::PlanDrift);
        let current = source
            .interactive_file_contexts(&target, &items, false, false, &Cancel::new())
            .unwrap();
        assert_ne!(
            current
                .source_vfs
                .interactive_source_tree()
                .unwrap()
                .unwrap(),
            tree
        );
        for (move_source, overwrite) in [(true, false), (false, true)] {
            let contexts = source
                .interactive_file_contexts(&target, &items, move_source, overwrite, &Cancel::new())
                .unwrap();
            assert!(contexts
                .source_vfs
                .interactive_source_tree()
                .unwrap()
                .is_none());
        }
    }

    #[test]
    fn smb_additive_lokale_kopie_ohne_gruppe_behaelt_bisherige_quellklasse() {
        let area = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(area.path()).unwrap();
        let source_root = root.join("source");
        let target_root = root.join("target");
        std::fs::create_dir(&source_root).unwrap();
        std::fs::create_dir(&target_root).unwrap();
        std::fs::write(source_root.join("good"), b"good").unwrap();
        let source = ProviderEndpoint::local(&source_root).unwrap();
        let target = ProviderEndpoint::test_remote_local(ProviderKind::Smb, &target_root).unwrap();
        let contexts = source
            .interactive_file_contexts(
                &target,
                &[source_root.join("good")],
                false,
                false,
                &Cancel::new(),
            )
            .unwrap();
        assert!(contexts
            .source_vfs
            .interactive_source_tree()
            .unwrap()
            .is_none());
    }

    #[test]
    fn ftps_wirkungsgrenze_laesst_regulaere_dateivorbereitung_verfuegbar() {
        for kind in [crate::FileQueueKind::Copy, crate::FileQueueKind::Move] {
            for merge in [false, true] {
                let area = tempfile::tempdir().unwrap();
                let root = std::fs::canonicalize(area.path()).unwrap();
                let source_root = root.join("source");
                let target_root = root.join("target");
                std::fs::create_dir_all(source_root.join("tree")).unwrap();
                std::fs::create_dir(&target_root).unwrap();
                std::fs::write(source_root.join("tree/a.txt"), b"source a").unwrap();
                std::fs::write(source_root.join("tree/b.txt"), b"source b").unwrap();
                if merge {
                    std::fs::create_dir(target_root.join("tree")).unwrap();
                    std::fs::write(target_root.join("tree/a.txt"), b"old target").unwrap();
                }
                let source = ProviderEndpoint::local(&source_root).unwrap();
                let target =
                    ProviderEndpoint::test_remote_local(ProviderKind::Ftps, &target_root).unwrap();
                let items = [source_root.join("tree")];
                // Dieselbe Produktionsgrenze wird hier mit kleinem tatsächlichem
                // Baum erreicht. Transportgarantien prüft der echte FTP-Gegenserver;
                // dieser Fall prüft ausschließlich den unveränderten Core-Routenweg.
                let result = source.probe_interactive_file_target_with_effect_limit(
                    ProviderFileTargetProbe {
                        target: &target,
                        items: &items,
                        kind,
                        overwrite: false,
                        skip_conflicts: true,
                        inspect_conflicts: false,
                        expected_conflicts: None,
                        shared_session: false,
                        targets_missing: !merge,
                        capabilities_override: None,
                    },
                    2,
                );
                assert!(result.is_ok(), "Die begrenzte Optimierung darf den regulären Dateiweg nicht sperren: {kind:?}, merge={merge}: {:?}", result.err());
                let prepared = result.unwrap();
                assert!(!prepared.skip_only && !prepared.rename_only);
                assert_eq!(
                    prepared.source_removal_required,
                    kind == crate::FileQueueKind::Move
                );
                assert!(prepared.capabilities.unwrap().copy_new);
                assert_eq!(
                    std::fs::read(source_root.join("tree/a.txt")).unwrap(),
                    b"source a"
                );
                assert_eq!(
                    std::fs::read(source_root.join("tree/b.txt")).unwrap(),
                    b"source b"
                );
                if merge {
                    assert_eq!(
                        std::fs::read(target_root.join("tree/a.txt")).unwrap(),
                        b"old target"
                    );
                }
                assert!(!target_root.join("tree/b.txt").exists());
            }
        }
    }

    struct RestoreProbeRaceVfs {
        inner: LocalVfs,
        collision_on_call: AtomicUsize,
        unclear_on_call: AtomicUsize,
        collision_path: Mutex<Option<PathBuf>>,
        namespace: Mutex<()>,
        conditional_renames: AtomicUsize,
        conditional_removes: AtomicUsize,
        conditional_replaces: AtomicUsize,
        sync_calls: AtomicUsize,
        fail_sync_on_call: AtomicUsize,
        attacked_path: Mutex<Option<PathBuf>>,
        displaced_path: Mutex<Option<PathBuf>>,
        restore_target_root_attack: Mutex<Option<PathBuf>>,
        restore_target_root_displaced: Mutex<Option<PathBuf>>,
    }

    impl RestoreProbeRaceVfs {
        fn new() -> Self {
            Self {
                inner: LocalVfs::new(),
                collision_on_call: AtomicUsize::new(usize::MAX),
                unclear_on_call: AtomicUsize::new(usize::MAX),
                collision_path: Mutex::new(None),
                namespace: Mutex::new(()),
                conditional_renames: AtomicUsize::new(0),
                conditional_removes: AtomicUsize::new(0),
                conditional_replaces: AtomicUsize::new(0),
                sync_calls: AtomicUsize::new(0),
                fail_sync_on_call: AtomicUsize::new(0),
                attacked_path: Mutex::new(None),
                displaced_path: Mutex::new(None),
                restore_target_root_attack: Mutex::new(None),
                restore_target_root_displaced: Mutex::new(None),
            }
        }

        fn fail_sync_on_call(&self, call: usize) {
            self.fail_sync_on_call.store(call, Ordering::SeqCst);
        }

        fn attack_target_root_before_restore(&self, target: &Path) {
            *self.restore_target_root_attack.lock().unwrap() = Some(target.to_path_buf());
        }

        fn swap_target_root_before_restore(&self, to: &Path) {
            if self.conditional_renames.load(Ordering::SeqCst) != 2 {
                return;
            }
            let Some(target) = self.restore_target_root_attack.lock().unwrap().take() else {
                return;
            };
            if to.parent() != Some(target.as_path()) {
                *self.restore_target_root_attack.lock().unwrap() = Some(target);
                return;
            }
            let displaced = target.with_extension("eigener-zielroot");
            std::fs::rename(&target, &displaced).unwrap();
            std::fs::create_dir(&target).unwrap();
            std::fs::write(target.join("fremd.txt"), b"fremder-zielroot").unwrap();
            *self.restore_target_root_displaced.lock().unwrap() = Some(displaced);
        }

        fn proof(path: &Path, metadata: &std::fs::Metadata) -> ProofListEntry {
            ProofListEntry {
                entry: Entry {
                    name: path.file_name().unwrap().to_string_lossy().into_owned(),
                    is_dir: metadata.is_dir(),
                    is_file: metadata.is_file(),
                    is_symlink: metadata.file_type().is_symlink(),
                    size: metadata.len(),
                    mtime: Some(metadata.mtime()),
                    created: None,
                    owner: None,
                    group: None,
                    extension: None,
                    mode: Some(metadata.mode() & 0o7777),
                    device: Some(metadata.dev()),
                    inode: Some(metadata.ino()),
                    inode_high: None,
                    hard_links: None,
                },
                raw_name: path.file_name().unwrap().as_bytes().to_vec(),
                safely_decoded: true,
                provider_token: Some(metadata.ino().to_le_bytes().to_vec()),
            }
        }

        fn matches(path: &Path, expected: &ProofListEntry) -> bool {
            std::fs::symlink_metadata(path).is_ok_and(|metadata| {
                expected.entry.device == Some(metadata.dev())
                    && expected.entry.inode == Some(metadata.ino())
                    && expected.provider_token == Some(metadata.ino().to_le_bytes().to_vec())
            })
        }

        fn swap_before_remove(&self, path: &Path) {
            let displaced = path.with_extension("eigene-probe");
            let is_dir = std::fs::symlink_metadata(path).unwrap().is_dir();
            std::fs::rename(path, &displaced).unwrap();
            if is_dir {
                std::fs::create_dir(path).unwrap();
                std::fs::write(path.join("fremd.txt"), b"fremder-inhalt").unwrap();
            } else {
                std::fs::write(path, b"fremder-inhalt").unwrap();
            }
            *self.attacked_path.lock().unwrap() = Some(path.to_path_buf());
            *self.displaced_path.lock().unwrap() = Some(displaced);
        }
    }

    impl Vfs for RestoreProbeRaceVfs {
        fn is_local(&self) -> bool {
            true
        }
        fn list(&self, path: &Path) -> io::Result<Vec<Entry>> {
            self.inner.list(path)
        }
        fn list_complete(&self, path: &Path) -> io::Result<CompleteDirectoryListing> {
            let _namespace = self.namespace.lock().unwrap();
            let mut listing = self.inner.list_complete(path)?;
            for entry in &mut listing.entries {
                let metadata = std::fs::symlink_metadata(path.join(&entry.entry.name))?;
                entry.provider_token = Some(metadata.ino().to_le_bytes().to_vec());
            }
            Ok(listing)
        }
        fn stat(&self, path: &Path) -> io::Result<Entry> {
            self.inner.stat(path)
        }
        fn exists(&self, path: &Path) -> bool {
            self.inner.exists(path)
        }
        fn create_dir_all(&self, path: &Path) -> io::Result<()> {
            self.inner.create_dir_all(path)
        }
        fn create_dir(&self, path: &Path) -> io::Result<()> {
            self.inner.create_dir(path)
        }
        fn create_dir_with_removal_proof(
            &self,
            path: &Path,
        ) -> Result<Option<ProofListEntry>, MutationFailure> {
            let _namespace = self.namespace.lock().unwrap();
            std::fs::create_dir(path).map_err(MutationFailure::Unchanged)?;
            let metadata = std::fs::symlink_metadata(path).map_err(MutationFailure::Unchanged)?;
            Ok(Some(Self::proof(path, &metadata)))
        }
        fn open_read(&self, path: &Path) -> io::Result<Box<dyn Read + Send>> {
            self.inner.open_read(path)
        }
        fn open_write(&self, path: &Path) -> io::Result<Box<dyn Write + Send>> {
            self.inner.open_write(path)
        }
        fn open_write_new(&self, path: &Path) -> io::Result<Box<dyn Write + Send>> {
            if self.collision_on_call.load(Ordering::SeqCst) == 0 {
                std::fs::write(path, b"FREMD").unwrap();
                *self.collision_path.lock().unwrap() = Some(path.to_path_buf());
            }
            self.inner.open_write_new(path)
        }
        fn open_write_new_with_removal_proof(
            &self,
            path: &Path,
        ) -> Result<(Box<dyn Write + Send>, Option<ProofListEntry>), MutationFailure> {
            let _namespace = self.namespace.lock().unwrap();
            if self.collision_on_call.load(Ordering::SeqCst) == 0 {
                std::fs::write(path, b"FREMD").unwrap();
                *self.collision_path.lock().unwrap() = Some(path.to_path_buf());
            }
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true).mode(0o600);
            let file = options.open(path).map_err(MutationFailure::Unchanged)?;
            let proof = Self::proof(path, &file.metadata().map_err(MutationFailure::Unchanged)?);
            if self.unclear_on_call.load(Ordering::SeqCst) == 0 {
                return Err(MutationFailure::OutcomeUnclear(io::Error::other(
                    "erzwungener Fehler nach tatsächlicher Probenanlage",
                )));
            }
            Ok((Box::new(file), Some(proof)))
        }
        fn sync_file(&self, path: &Path) -> io::Result<()> {
            self.inner.sync_file(path)
        }
        fn sync_dir(&self, path: &Path) -> io::Result<()> {
            let call = self.sync_calls.fetch_add(1, Ordering::SeqCst) + 1;
            if self.fail_sync_on_call.load(Ordering::SeqCst) == call {
                return Err(io::Error::other(format!(
                    "erzwungener Probe-Parent-Syncfehler bei Aufruf {call}"
                )));
            }
            std::fs::File::open(path)?.sync_all()
        }
        fn set_mtime(&self, path: &Path, mtime: i64) -> io::Result<()> {
            self.inner.set_mtime(path, mtime)
        }
        fn set_mode(&self, path: &Path, mode: u32) -> io::Result<()> {
            self.inner.set_mode(path, mode)
        }
        fn remove_file(&self, path: &Path) -> io::Result<()> {
            let _namespace = self.namespace.lock().unwrap();
            if self.collision_on_call.load(Ordering::SeqCst) == usize::MAX
                && self.conditional_renames.load(Ordering::SeqCst) >= 3
            {
                self.swap_before_remove(path);
            }
            self.inner.remove_file(path)
        }
        fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
            self.inner.remove_dir_all(path)
        }
        fn remove_dir(&self, path: &Path) -> io::Result<()> {
            self.inner.remove_dir(path)
        }
        fn remove_if_matches(&self, path: &Path, expected: &ProofListEntry) -> io::Result<()> {
            let _namespace = self.namespace.lock().unwrap();
            self.conditional_removes.fetch_add(1, Ordering::SeqCst);
            self.swap_before_remove(path);
            if !Self::matches(path, expected) {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "Probename wurde unmittelbar vor der bedingten Entfernung ausgetauscht",
                ));
            }
            self.inner.remove_file(path)
        }
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            self.inner.rename(from, to)
        }
        fn rename_noreplace(&self, from: &Path, to: &Path) -> io::Result<()> {
            let call = self.conditional_renames.fetch_add(1, Ordering::SeqCst) + 1;
            if self.collision_on_call.load(Ordering::SeqCst) == call {
                std::fs::write(to, b"FREMD").unwrap();
                *self.collision_path.lock().unwrap() = Some(to.to_path_buf());
            }
            self.inner.rename_noreplace(from, to)
        }
        fn rename_noreplace_with_removal_proof(
            &self,
            from: &Path,
            to: &Path,
        ) -> Result<Option<ProofListEntry>, MutationFailure> {
            self.rename_noreplace(from, to)
                .map_err(MutationFailure::Unchanged)?;
            if self.unclear_on_call.load(Ordering::SeqCst)
                == self.conditional_renames.load(Ordering::SeqCst)
            {
                return Err(MutationFailure::OutcomeUnclear(io::Error::other(
                    "erzwungener Antwortverlust nach tatsächlichem Probenrename",
                )));
            }
            Ok(None)
        }
        fn rename_noreplace_if_matches(
            &self,
            from: &Path,
            to: &Path,
            expected: &ProofListEntry,
        ) -> io::Result<()> {
            let _namespace = self.namespace.lock().unwrap();
            if !Self::matches(from, expected) {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "Probeidentität änderte sich vor dem bedingten Rename",
                ));
            }
            self.conditional_renames.fetch_add(1, Ordering::SeqCst);
            self.inner.rename_noreplace(from, to)
        }
        fn supports_rename_noreplace_if_matches(&self) -> bool {
            true
        }
        fn rename_noreplace_if_matches_in_bound_parent(
            &self,
            from: &Path,
            to: &Path,
            expected: &ProofListEntry,
            bound_parent: &Path,
            expected_parent: &ProofListEntry,
        ) -> io::Result<()> {
            let _namespace = self.namespace.lock().unwrap();
            self.swap_target_root_before_restore(to);
            if (from.parent() != Some(bound_parent) && to.parent() != Some(bound_parent))
                || !Self::matches(from, expected)
                || !Self::matches(bound_parent, expected_parent)
            {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "Probe oder gebundener Elternordner änderten sich vor dem atomaren Rename",
                ));
            }
            self.conditional_renames.fetch_add(1, Ordering::SeqCst);
            self.inner.rename_noreplace(from, to)
        }
        fn supports_rename_noreplace_if_matches_in_bound_parent(&self) -> bool {
            true
        }
        fn rename_noreplace_if_matches_in_bound_parents(
            &self,
            request: BoundParentsRenameRequest<'_>,
        ) -> io::Result<()> {
            let BoundParentsRenameRequest {
                from,
                to,
                expected,
                from_parent,
                expected_from_parent,
                to_parent,
                expected_to_parent,
                required_content,
            } = request;
            let _namespace = self.namespace.lock().unwrap();
            self.swap_target_root_before_restore(to);
            if from.parent() != Some(from_parent)
                || to.parent() != Some(to_parent)
                || !Self::matches(from, expected)
                || self.inner.root_identity(from_parent)? != *expected_from_parent
                || self.inner.root_identity(to_parent)? != *expected_to_parent
                || match required_content {
                    Some(required) => match hash_vfs_file(&self.inner, required.path) {
                        Ok(actual) => *actual.as_bytes() != required.digest,
                        Err(_) => true,
                    },
                    None => false,
                }
            {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "Probe oder einer ihrer gebundenen Elternordner änderten sich vor dem atomaren Rename",
                ));
            }
            self.conditional_renames.fetch_add(1, Ordering::SeqCst);
            self.inner.rename_noreplace(from, to)
        }
        fn supports_rename_noreplace_if_matches_in_bound_parents(&self) -> bool {
            true
        }
        fn replace_file_if_content_matches(
            &self,
            request: ConditionalContentReplaceRequest<'_>,
        ) -> Result<(), MutationFailure> {
            let _namespace = self.namespace.lock().unwrap();
            self.conditional_replaces.fetch_add(1, Ordering::SeqCst);
            let current = std::fs::read(request.path).map_err(MutationFailure::Unchanged)?;
            if *blake3::hash(&current).as_bytes() != request.expected_digest {
                return Err(MutationFailure::Unchanged(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Manifestdigest änderte sich vor dem Testaustausch",
                )));
            }
            std::fs::write(request.path, request.replacement)
                .map_err(MutationFailure::OutcomeUnclear)?;
            std::fs::File::open(request.path)
                .and_then(|file| file.sync_all())
                .and_then(|()| {
                    std::fs::File::open(
                        request
                            .path
                            .parent()
                            .ok_or_else(|| invalid("Manifestpfad ohne Elternordner"))?,
                    )?
                    .sync_all()
                })
                .map_err(MutationFailure::OutcomeUnclear)
        }
        fn supports_replace_file_if_content_matches(&self) -> bool {
            true
        }
        fn supports_open_write_new_with_removal_proof(&self) -> bool {
            true
        }
        fn supports_create_dir_with_removal_proof(&self) -> bool {
            true
        }
        fn supports_remove_if_matches(&self) -> bool {
            true
        }
        fn root_identity(&self, path: &Path) -> io::Result<crate::RootIdentity> {
            self.inner.root_identity(path)
        }
    }

    fn ignore_progress(_: &Progress) {}

    #[test]
    fn lokale_restore_probe_erhaelt_kollisionen_an_allen_vier_namenuebergaengen() {
        let mut lost = Vec::new();
        for step in 0..=3 {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().canonicalize().unwrap();
            let target = root.join("ziel");
            let quarantine = root.join("quarantaene");
            std::fs::create_dir(&target).unwrap();
            std::fs::create_dir(&quarantine).unwrap();
            let vfs = RestoreProbeRaceVfs::new();
            vfs.collision_on_call.store(step, Ordering::SeqCst);

            let error = run_local_restore_probe(&vfs, &target, &quarantine).unwrap_err();

            assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
            let foreign = vfs.collision_path.lock().unwrap().clone().unwrap();
            if std::fs::read(&foreign).ok().as_deref() != Some(b"FREMD".as_slice()) {
                lost.push(step);
                continue;
            }
            assert_eq!(
                std::fs::read_dir(&target).unwrap().count()
                    + std::fs::read_dir(&quarantine).unwrap().count(),
                1,
                "Neben der fremden Kollision darf keine eigene Probe bleiben"
            );
        }
        assert!(
            lost.is_empty(),
            "Fremde Kollisionsdateien gingen an diesen Übergängen verloren: {lost:?}"
        );
    }

    #[test]
    fn lokale_restore_probe_erhaelt_unklare_wirkung_mit_beiden_pruefpfaden() {
        for step in 0..=3 {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().canonicalize().unwrap();
            let target = root.join("ziel");
            let quarantine = root.join("quarantaene");
            std::fs::create_dir(&target).unwrap();
            std::fs::create_dir(&quarantine).unwrap();
            let vfs = RestoreProbeRaceVfs::new();
            vfs.unclear_on_call.store(step, Ordering::SeqCst);

            let error = run_local_restore_probe(&vfs, &target, &quarantine).unwrap_err();

            assert_eq!(crate::error_code(&error), ErrorCode::OutcomeUnclear);
            let paths = crate::error::recovery_paths(&error);
            assert_eq!(paths.len(), if step == 0 { 1 } else { 2 });
            assert_eq!(
                paths
                    .iter()
                    .filter(|path| Path::new(path).is_file())
                    .count(),
                1
            );
            assert_eq!(
                std::fs::read_dir(&target).unwrap().count()
                    + std::fs::read_dir(&quarantine).unwrap().count(),
                1
            );
        }
    }

    #[test]
    fn restore_probe_entfernt_keinen_ausgetauschten_probenamen() {
        let temp = tempfile::tempdir().unwrap();
        let test_root = std::fs::canonicalize(temp.path()).unwrap();
        let target = test_root.join("ziel");
        let quarantine = test_root.join("quarantaene");
        std::fs::create_dir(&target).unwrap();
        std::fs::create_dir(&quarantine).unwrap();
        let vfs = RestoreProbeRaceVfs::new();

        let bound = ensure_probe_quarantine_root(&vfs, &test_root, &quarantine).unwrap();
        let result = run_bound_restore_probe(&vfs, &target, &bound);

        let error = result.expect_err("Der ausgetauschte Probename darf kein Erfolg sein");
        assert_eq!(
            crate::error_code(&error),
            crate::ErrorCode::OutcomeUnclear,
            "unerwarteter Restore-Probenfehler: {error}"
        );
        let attacked = vfs.attacked_path.lock().unwrap().clone().unwrap();
        let displaced = vfs.displaced_path.lock().unwrap().clone().unwrap();
        assert_eq!(std::fs::read(&attacked).unwrap(), b"fremder-inhalt");
        assert!(std::fs::read(displaced).unwrap().len() >= 32);
        assert!(error.to_string().contains(&attacked.display().to_string()));
        assert_eq!(vfs.conditional_replaces.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn restore_probe_bindet_den_zielroot_bis_zum_rueckrename() {
        let temp = tempfile::tempdir().unwrap();
        let test_root = std::fs::canonicalize(temp.path()).unwrap();
        let target = test_root.join("ziel");
        let quarantine = test_root.join("quarantaene");
        std::fs::create_dir(&target).unwrap();
        std::fs::create_dir(&quarantine).unwrap();
        let vfs = RestoreProbeRaceVfs::new();
        vfs.attack_target_root_before_restore(&target);

        let bound = ensure_probe_quarantine_root(&vfs, &test_root, &quarantine).unwrap();
        let error = run_bound_restore_probe(&vfs, &target, &bound)
            .expect_err("Der ausgetauschte Zielroot muss das Rückrename stoppen");

        assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
        assert_eq!(
            std::fs::read(target.join("fremd.txt")).unwrap(),
            b"fremder-zielroot"
        );
        assert_eq!(
            std::fs::read_dir(&target).unwrap().count(),
            1,
            "Das Rückrename darf im fremd eingesetzten Zielroot keinen weiteren Namen anlegen"
        );
        let displaced = vfs
            .restore_target_root_displaced
            .lock()
            .unwrap()
            .clone()
            .expect("eigener Zielroot bleibt als Recoverybestand erhalten");
        assert!(displaced.is_dir());
    }

    #[test]
    fn probeordner_cleanup_entfernt_keinen_ausgetauschten_ordner() {
        let temp = tempfile::tempdir().unwrap();
        let test_root = std::fs::canonicalize(temp.path()).unwrap();
        let parent = test_root.join("ziel");
        let base = parent.join(".doppeldecker-quarantine");
        std::fs::create_dir(&parent).unwrap();
        let vfs = RestoreProbeRaceVfs::new();
        let bound = ensure_probe_quarantine_root(&vfs, &parent, &base).unwrap();
        let proof = &bound.identity;

        let error = cleanup_probe_quarantine_root(&vfs, &parent, &base, Some(proof))
            .expect_err("Der ausgetauschte Probeordner darf kein Erfolg sein");

        let error = ProviderEndpoint::probe_blocker_or_error(error, "Quarantäne")
            .expect_err("Unklarer Cleanup darf kein gewöhnlicher Fähigkeitsblocker sein");
        assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
        assert_eq!(
            std::fs::read(base.join("fremd.txt")).unwrap(),
            b"fremder-inhalt"
        );
        let displaced = vfs.displaced_path.lock().unwrap().clone().unwrap();
        assert!(displaced.is_dir(), "der eigene Probeordner bleibt erhalten");
        assert!(error.to_string().contains(&base.display().to_string()));
        assert!(
            crate::error::recovery_paths(&error).contains(&base.to_string_lossy().into_owned()),
            "Der echte Cleanupfehler verliert den strukturierten Prüfpfad"
        );
    }

    #[test]
    fn bestehende_probe_quarantaene_verwirft_symlink_vor_kindmutation() {
        let temp = tempfile::tempdir().unwrap();
        let test_root = std::fs::canonicalize(temp.path()).unwrap();
        let parent = test_root.join("ziel");
        let outside = test_root.join("fremder-ordner");
        let base = parent.join(".doppeldecker-quarantine");
        std::fs::create_dir(&parent).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("fremd.txt"), b"unveraendert").unwrap();
        std::os::unix::fs::symlink(&outside, &base).unwrap();

        let error = ensure_probe_quarantine_root(&LocalVfs::new(), &parent, &base)
            .expect_err("ein bestehender Symlink ist keine gebundene Quarantänebasis");

        assert_eq!(
            crate::error_code(&error),
            crate::ErrorCode::InvalidData,
            "unerwarteter Basisfehler: {error}"
        );
        assert_eq!(
            std::fs::read(outside.join("fremd.txt")).unwrap(),
            b"unveraendert"
        );
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1);
    }

    #[test]
    fn probe_quarantaene_syncfehler_behaelt_den_anlageproof_fuer_cleanup() {
        let temp = tempfile::tempdir().unwrap();
        let test_root = std::fs::canonicalize(temp.path()).unwrap();
        let parent = test_root.join("ziel");
        let base = parent.join(".doppeldecker-quarantine");
        std::fs::create_dir(&parent).unwrap();
        let vfs = RestoreProbeRaceVfs::new();
        vfs.fail_sync_on_call(1);

        let error = ensure_probe_quarantine_root(&vfs, &parent, &base).unwrap_err();

        let error = ProviderEndpoint::probe_blocker_or_error(error, "Quarantäne")
            .expect_err("Unklarer Cleanup darf kein gewöhnlicher Fähigkeitsblocker sein");
        assert_eq!(crate::error_code(&error), crate::ErrorCode::OutcomeUnclear);
        assert_eq!(vfs.conditional_removes.load(Ordering::SeqCst), 1);
        assert_eq!(
            std::fs::read(base.join("fremd.txt")).unwrap(),
            b"fremder-inhalt"
        );
        let displaced = vfs.displaced_path.lock().unwrap().clone().unwrap();
        assert!(
            displaced.is_dir(),
            "der gebundene eigene Probeordner bleibt erhalten"
        );
        let message = error.to_string();
        assert!(message.contains("Probe-Parent-Syncfehler"));
        assert!(message
            .contains("Probename wurde unmittelbar vor der bedingten Entfernung ausgetauscht"));
        assert!(message.contains(&base.display().to_string()));
        assert!(
            crate::error::recovery_paths(&error).contains(&base.to_string_lossy().into_owned()),
            "Probe- und Cleanupfehler nennen den Prüfpfad nur im Text"
        );
    }

    #[test]
    fn restore_probe_freigabe_verlangt_alle_identitaets_und_manifestprimitiven() {
        assert!(RestoreProbeRaceVfs::new().supports_bound_restore_probe());
        assert!(
            !LocalVfs::new().supports_bound_restore_probe(),
            "ein normales descriptor-relatives Rename oder Unlink ist noch kein bedingter Restorevertrag"
        );
    }

    #[test]
    fn update_gate_stoppt_vor_der_ersten_mutierenden_capability_probe() {
        let temp = tempfile::tempdir().unwrap();
        let residue = temp.path().join("darf-nie-entstehen");
        let probe_called = std::cell::Cell::new(false);

        let error =
            probe_target_add_only_for_mode(SyncMode::Update, false, &LocalVfs::new(), || {
                probe_called.set(true);
                // Simuliert gerade den gefährlichen Providerfall: Die Probe hat
                // schon angelegt und verliert anschließend ihren Cleanup.
                std::fs::write(&residue, b"Probe-Rest")?;
                Err::<(), _>(io::Error::other("erzwungener Cleanupfehler"))
            })
            .unwrap_err();

        assert_eq!(crate::error_code(&error), crate::ErrorCode::Unsupported);
        assert!(
            !probe_called.get(),
            "das Restore-Gate muss vor der Probe liegen"
        );
        assert!(
            !residue.exists(),
            "eine abgelehnte Probe darf keinen Rest erzeugen"
        );
    }

    #[test]
    fn interaktives_rename_validiert_root_und_namen_vor_der_capability() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let old = root.join("alt.txt");
        std::fs::write(&old, b"inhalt").unwrap();
        let endpoint = ProviderEndpoint::test_remote_local(ProviderKind::Smb, &root).unwrap();

        let error = endpoint
            .execute_interactive_rename(&old, "../ausbruch", &None)
            .unwrap_err();

        assert_eq!(crate::error_code(&error), crate::ErrorCode::InvalidInput);
        assert_eq!(std::fs::read(&old).unwrap(), b"inhalt");
        assert!(!root.parent().unwrap().join("ausbruch").exists());
    }

    #[test]
    fn generische_lokalrichtung_nutzt_denselben_realmodusvertrag() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let target = temp.path().join("target");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(source.join("datei"), b"inhalt").unwrap();

        let prepared = prepare_provider_transfer(
            ProviderEndpoint::local(&source).unwrap(),
            ProviderEndpoint::local(&target).unwrap(),
            SyncOptions {
                compare: Compare::ContentHash,
                ..SyncOptions::default()
            },
        )
        .unwrap();
        assert_eq!(
            prepared.capabilities(),
            ProviderTransferCapabilities::local()
        );
        let phrase = prepared.preview().confirmation_phrase.clone();
        let run = prepared.confirm(&phrase, false).unwrap();
        run.execute(&Cancel::new(), &mut ignore_progress).unwrap();
        assert_eq!(std::fs::read(target.join("datei")).unwrap(), b"inhalt");
    }

    #[test]
    fn ungueltiger_ausschluss_stoppt_vor_jedem_providerzugriff() {
        let missing = PathBuf::from("/doppeldecker-test-darf-nicht-geoeffnet-werden");
        let error = match prepare_remote_run(
            RunVfs::Local(Box::default()),
            missing.join("quelle"),
            RunVfs::Local(Box::default()),
            missing.join("ziel"),
            missing,
            SyncOptions {
                exclude: vec!["/absolut-ist-ungueltig".into()],
                ..SyncOptions::default()
            },
        ) {
            Ok(_) => panic!("Ungültige Optionen dürfen keine Vorbereitung liefern"),
            Err(error) => error,
        };
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(error.to_string().contains("Ausschlussmuster"));
    }

    #[test]
    fn generische_matrix_blockt_gleiche_und_verschachtelte_roots() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let nested = source.join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        let result = prepare_provider_transfer(
            ProviderEndpoint::local(&source).unwrap(),
            ProviderEndpoint::local(&nested).unwrap(),
            SyncOptions::default(),
        );
        assert!(matches!(result, Err(error) if error.kind() == io::ErrorKind::PermissionDenied));
    }

    #[test]
    fn zielmatrix_leitet_modi_nur_aus_geprueften_faehigkeiten_ab() {
        let add_only = RemoteCapabilities {
            complete_listing: true,
            exclusive_create: true,
            verified_file_commit: true,
            ..RemoteCapabilities::default()
        };
        let matrix = ProviderTransferCapabilities::remote(ProviderKind::WebDav, add_only);
        assert!(matrix.add_only);
        assert!(!matrix.update);
        assert!(!matrix.mirror);

        let mirror = RemoteCapabilities {
            complete_listing: true,
            exclusive_create: true,
            atomic_noreplace_rename: true,
            atomic_replace_rename: true,
            durable_file_flush: true,
            durable_directory_flush: true,
            entry_delete: true,
            quarantine: true,
            available_space: true,
            ..RemoteCapabilities::default()
        };
        let matrix = ProviderTransferCapabilities::remote(ProviderKind::Smb, mirror);
        assert!(matrix.add_only && matrix.update && matrix.mirror);
        let add_only_digest = crate::remote::capabilities_digest(add_only).unwrap();
        let mirror_digest = crate::remote::capabilities_digest(mirror).unwrap();
        assert_ne!(
            bind_capabilities_digest([7; 32], Some(add_only_digest)),
            bind_capabilities_digest([7; 32], Some(mirror_digest))
        );
    }

    #[test]
    fn datei_capability_trennt_starke_von_begrenzter_quellentfernung() {
        let temp = tempfile::tempdir().unwrap();
        let endpoint = ProviderEndpoint::local(temp.path()).unwrap();
        let capabilities = endpoint.probe_file_capabilities().unwrap();

        // Ein lokaler Einzel-Remove ist descriptor-relativ begrenzt, bindet die
        // Identität zwischen Readback und Wirkung aber nicht atomar. Die Vorschau
        // darf daraus deshalb niemals die starke Providerzusage erfinden.
        assert!(!capabilities.remove_source);
        assert!(capabilities.remove_source_best_effort);
        assert!(!capabilities.replace);
        assert!(capabilities.replace_best_effort);
        assert!(capabilities
            .limitations
            .iter()
            .any(|note| note.contains("Move-Quellen werden als Best Effort")));
    }

    #[test]
    fn datei_capability_meldet_kein_starkes_replace_ohne_bedingtes_rename() {
        let temp = tempfile::tempdir().unwrap();
        let endpoint = ProviderEndpoint::test_remote_local(ProviderKind::Smb, temp.path()).unwrap();

        let capabilities = endpoint.probe_file_capabilities().unwrap();

        assert!(capabilities.copy_new);
        assert!(capabilities.rename_noreplace);
        assert!(
            !capabilities.replace,
            "Quarantäne und No-Replace-Rename allein belegen noch kein identitätsgebundenes Park-Rename"
        );
        assert!(capabilities
            .blockers
            .iter()
            .any(|blocker| blocker.contains("identitätsgebundenes bedingtes Rename")));
    }

    #[test]
    fn quarantineverwaltung_folgt_dem_providervertrag() {
        let sftp_management = ProviderKind::Sftp.quarantine_management_capabilities();
        assert!(!sftp_management.listing);
        assert!(!sftp_management.restore);
        assert!(!sftp_management.purge);
        assert!(!ProviderKind::Sftp.supports_quarantine_management());
        let smb_management = ProviderKind::Smb.quarantine_management_capabilities();
        assert!(smb_management.listing);
        assert!(!smb_management.restore);
        assert!(!smb_management.purge);
        assert!(ProviderKind::Smb.supports_quarantine_management());
        assert!(!ProviderKind::Local.supports_quarantine_management());
        assert!(!ProviderKind::Ftps.supports_quarantine_management());
        assert!(!ProviderKind::WebDav.supports_quarantine_management());

        let temp = tempfile::tempdir().unwrap();
        let sftp = ProviderEndpoint::test_remote_local(ProviderKind::Sftp, temp.path()).unwrap();
        assert_eq!(
            sftp.probe_quarantine_restore_capability()
                .unwrap_err()
                .kind(),
            io::ErrorKind::Unsupported
        );
        assert_eq!(
            sftp.probe_quarantine_purge_capability().unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );

        let ftps = ProviderEndpoint::test_remote_local(ProviderKind::Ftps, temp.path()).unwrap();
        assert_eq!(
            ftps.probe_quarantine_restore_capability()
                .unwrap_err()
                .kind(),
            io::ErrorKind::Unsupported
        );
        assert_eq!(
            ftps.probe_quarantine_purge_capability().unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );

        let smb = ProviderEndpoint::test_remote_local(ProviderKind::Smb, temp.path()).unwrap();
        assert_eq!(
            smb.probe_quarantine_restore_capability()
                .unwrap_err()
                .kind(),
            io::ErrorKind::Unsupported
        );
        assert_eq!(
            smb.probe_quarantine_purge_capability().unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
    }

    /// „Abgesichert" darf nicht als „ohne jede Einschränkung" gelesen werden: Die
    /// Klasse schützt das Ziel, die Quelle bleibt in beiden Klassen pfadgebunden.
    /// Fähigkeitsbericht und Ergebnisbericht müssen das ausweisen — hier am
    /// lokalen Endpunkt, der die Klasse `Assured` ohne Probe erhält.
    #[test]
    fn root_ueberlappung_stoppt_vor_jeder_mutierenden_capability_probe() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("quelle");
        let target = source.join("unterziel");
        std::fs::create_dir_all(&target).unwrap();
        let source_vfs = RunVfs::Local(Box::default());
        let target_vfs = RunVfs::Local(Box::default());
        let probed = std::cell::Cell::new(false);

        let error = bind_nonoverlapping_roots_before_probe(
            &source_vfs,
            &source,
            &target_vfs,
            &target,
            || {
                probed.set(true);
                Ok(())
            },
        )
        .unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(
            !probed.get(),
            "Die mutierende Probe lief vor der Root-Schranke"
        );
    }

    #[test]
    fn remote_namespace_vergleicht_kanonische_gesamtpfade_statt_profilroots() {
        let server = |canonical_root: &str| crate::remote::SftpServerIdentity {
            host: "sftp.example.test".into(),
            port: 22,
            host_key: crate::remote::SftpHostKeyPin {
                algorithm: "ssh-ed25519".into(),
                sha256: [7; 32],
            },
            canonical_root: canonical_root.into(),
            sftp_version: 3,
            extensions_digest: [8; 32],
        };
        let identity = |canonical_root: &str| {
            crate::RootIdentity::Sftp(crate::remote::SftpRootIdentity {
                server: server(canonical_root),
                virtual_root: "/".into(),
                session_generation: 1,
            })
        };

        let root = Path::new("/");
        let backup = identity("/data/.Doppeldecker-Quarantine/run");
        assert!(validate_bound_sync_target(&backup, root).is_err());
        // Zwei Verzeichnisse, deren Namen sich nur in der Schreibung
        // unterscheiden, können auf dem Server unabhängig voneinander sein.
        check_quarantine_source(
            &identity("/Data"),
            root,
            &identity("/data/target"),
            root,
            false,
        )
        .unwrap();
        let mut other = identity("/data/target");
        assert!(check_quarantine_source(&backup, root, &other, root, false).is_err());
        if let crate::RootIdentity::Sftp(ref mut target) = other {
            target.server.host = "other.example.test".into();
        }
        check_quarantine_source(&backup, root, &other, root, false).unwrap();

        let nested = reject_overlapping_roots(
            &identity("/data"),
            Path::new("/"),
            &identity("/data/sub"),
            Path::new("/"),
        )
        .unwrap_err();
        assert_eq!(nested.kind(), io::ErrorKind::PermissionDenied);

        reject_overlapping_roots(
            &identity("/data/links"),
            Path::new("/"),
            &identity("/data/rechts"),
            Path::new("/"),
        )
        .unwrap();
    }

    #[test]
    fn lokale_pfade_bleiben_ueber_mountgrenzen_ein_host_namespace() {
        let local = |device, mount_id, fsid: u8| {
            crate::RootIdentity::Local(crate::vfs::LocalRootIdentity {
                device,
                inode: device + 100,
                inode_high: None,
                is_directory: true,
                mount: crate::vfs::LocalMountIdentity {
                    mount_id,
                    unique_mount_id: true,
                    fsid: vec![fsid],
                    volume_id: None,
                    fs_type: "test".into(),
                    mount_flags: 0,
                },
                display_path: PathBuf::from("/nur-anzeige"),
            })
        };

        let error = reject_overlapping_roots(
            &local(1, 11, 1),
            Path::new("/host/daten"),
            &local(2, 22, 2),
            Path::new("/host/daten/eingehangen"),
        )
        .unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn getrennte_laufzeit_endpunkte_binden_namespace_und_ueberlappung() {
        let temp = tempfile::tempdir().unwrap();
        let links = temp.path().join("links");
        let rechts = temp.path().join("rechts");
        let nested = links.join("unterziel");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::create_dir(&rechts).unwrap();

        let source = ProviderEndpoint::test_remote_local(ProviderKind::Sftp, &links).unwrap();
        let sibling = ProviderEndpoint::test_remote_local(ProviderKind::Sftp, &rechts).unwrap();
        assert!(source.shares_runtime_namespace(&sibling).unwrap());

        let nested = ProviderEndpoint::test_remote_local(ProviderKind::Sftp, &nested).unwrap();
        let error = source.shares_runtime_namespace(&nested).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn abgesichertes_umbenennen_weist_die_pfadbindung_der_quelle_aus() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        std::fs::write(root.join("alt.txt"), b"inhalt").unwrap();
        let endpoint = ProviderEndpoint::local(&root).unwrap();

        let capabilities = endpoint.probe_rename_capabilities().unwrap();
        assert!(capabilities.assured);
        assert_eq!(
            capabilities.limitations,
            vec![crate::remote_rename::source_path_binding_limitation().to_string()]
        );
        assert!(capabilities.blockers.is_empty());

        let report = endpoint
            .execute_interactive_rename(&root.join("alt.txt"), "neu.txt", &None)
            .unwrap();
        assert_eq!(report.outcome, crate::RenameOutcome::Renamed);
        assert_eq!(report.class, crate::RenameExecutionClass::Assured);
        assert_eq!(
            report.limitations,
            vec![crate::remote_rename::source_path_binding_limitation().to_string()]
        );
        assert_eq!(std::fs::read(root.join("neu.txt")).unwrap(), b"inhalt");
    }
}
