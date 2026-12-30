//! Lesende Konfliktvorschau, Zielnamenplanung und Datei- bzw. Ordnerbelege.

use crate::i18n::{is_en, tr};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use crate::atomic_file::hash_vfs_file;
use crate::error::{coded_error, error_code, ErrorCode};
use crate::remote_rename::names_may_collide;
use crate::vfs::{Entry, FileCommitClass, ProofListEntry, Vfs};

use super::{
    copy_source_listing, file_name, path_to_utf8, require_complete_safe_listing,
    require_complete_source_listing, scan_totals, undecodable_name_error, unique_named_proof,
    validate_file_name, validate_file_operation_paths,
};

/// Bildet den Zielpfad, unter dem ein ausgewählter Eintrag im Zielordner landet.
fn target_path_in(dst_dir: &Path, source: &Path) -> io::Result<PathBuf> {
    let name = file_name(source).ok_or_else(undecodable_name_error)?;
    if crate::path::is_remote_absolute(dst_dir) && !dst_dir.is_absolute() {
        Ok(crate::path::join_remote_path(dst_dir, &name))
    } else {
        #[cfg(windows)]
        crate::path::validate_windows_file_name(&name)?;
        Ok(dst_dir.join(name))
    }
}

#[cfg(test)]
#[test]
fn sftp_basename_is_preserved_in_transfer_targets() {
    let source = Path::new(r"/pane/A\B");
    let remote = target_path_in(Path::new("/target"), source).unwrap();
    assert_eq!(remote.to_str(), Some(r"/target/A\B"));
    #[cfg(windows)]
    assert!(target_path_in(Path::new(r"C:\target"), source).is_err());
}

/// Nur additive Copy-Quellen dürfen den ausdrücklich schwächeren Baumvertrag
/// nutzen. Zielbelege, Ersetzungen, Move-Abbau und Planner bleiben strikt.
fn copy_source_children(
    vfs: &dyn Vfs,
    path: &Path,
    action: &str,
) -> io::Result<Vec<ProofListEntry>> {
    Ok(copy_source_listing(vfs, path, action, false)?.entries)
}

/// Ermittelt providerneutral alle tatsächlich zu ersetzenden Blätter und
/// Typkonflikte. Zwei vorhandene Ordner sind kein Konflikt: sie werden rekursiv
/// zusammengeführt, während nur kollidierende Kinder in der Liste erscheinen.
pub fn find_recursive_conflicts(
    src: &dyn Vfs,
    dst: &dyn Vfs,
    dst_dir: &Path,
    items: &[PathBuf],
) -> io::Result<Vec<String>> {
    let source_tree = src.interactive_source_tree()?;
    let mut conflicts = Vec::new();
    for source in items {
        if source_tree.as_ref().is_some_and(|tree| {
            tree.omitted
                .iter()
                .any(|omission| Path::new(&omission.path) == source)
        }) {
            continue;
        }
        let target = target_path_in(dst_dir, source)?;
        collect_conflicts(src, source, dst, &target, &mut conflicts)?;
    }
    conflicts.sort();
    conflicts.dedup();
    Ok(conflicts)
}

/// Vom Backend vergebener neuer Top-Level-Name. Bei einem Ordnerkonflikt wird
/// der vollständige ausgewählte Quellbaum daneben erhalten, nicht nur ein Blatt.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FileKeepBothTarget {
    pub source: String,
    pub target: String,
    pub source_proof: FileConflictProof,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct FileConflictView {
    #[serde(skip)]
    pub source_proof: FileConflictProof,
    #[serde(skip)]
    pub target_proof: FileConflictProof,
    pub relative_name: String,
    pub source: crate::conflict_view::ConflictEntryView,
    pub target: crate::conflict_view::ConflictEntryView,
}

fn conflict_entry_view(
    endpoint: &Path,
    proof: &FileConflictProof,
) -> crate::conflict_view::ConflictEntryView {
    crate::conflict_view::ConflictEntryView {
        endpoint: endpoint.to_string_lossy().into_owned(),
        exists: true,
        kind: Some(
            if proof.is_symlink {
                "symlink"
            } else if proof.is_dir {
                "directory"
            } else if proof.is_file {
                "file"
            } else {
                "special"
            }
            .into(),
        ),
        size: (proof.is_file && !proof.is_symlink).then_some(proof.size),
        mtime: proof.mtime,
    }
}

/// Die Darstellung verwendet strikte Zielbelege und die wirkungsspezifische
/// Quellbindung. Eine schwache Inhaltsquelle wird dadurch nicht zum Planner-VFS.
pub fn file_conflict_views(
    src: &dyn Vfs,
    dst: &dyn Vfs,
    destination: &Path,
    items: &[PathBuf],
    conflicts: &[String],
) -> io::Result<Vec<FileConflictView>> {
    file_conflict_views_inner(src, dst, destination, items, conflicts, false)
}

/// Private Metadatenanzeige für FTPS-Skip. Sie erteilt weder Ersetzung noch Alias-
/// oder Quellentfernung und benötigt deshalb keinen Inhalt ausgelassener Dateien.
pub fn file_conflict_metadata_views(
    src: &dyn Vfs,
    dst: &dyn Vfs,
    destination: &Path,
    items: &[PathBuf],
    conflicts: &[String],
) -> io::Result<Vec<FileConflictView>> {
    file_conflict_views_inner(src, dst, destination, items, conflicts, true)
}

fn file_conflict_views_inner(
    src: &dyn Vfs,
    dst: &dyn Vfs,
    destination: &Path,
    items: &[PathBuf],
    conflicts: &[String],
    metadata_only: bool,
) -> io::Result<Vec<FileConflictView>> {
    let targets = capture_file_proofs(dst, conflicts, !metadata_only)?;
    let mut views = Vec::new();
    for proof in targets {
        let relative = Path::new(&proof.path)
            .strip_prefix(destination)
            .map_err(io::Error::other)?;
        let source = items
            .iter()
            .find_map(|item| {
                let root = dst.child_path(destination, &file_name(item)?);
                let tail = Path::new(&proof.path).strip_prefix(&root).ok()?;
                if tail.as_os_str().is_empty() {
                    return Some(item.clone());
                }
                Some(src.child_path(item, &crate::path::relative_path_string(tail).ok()?))
            })
            .ok_or_else(|| {
                invalid_transfer(tr(
                    "Konflikt liegt außerhalb der Auswahl",
                    "The conflict is outside the selection",
                ))
            })?;
        let source_proof = if metadata_only {
            capture_file_metadata_proofs(src, &[path_to_utf8(&source)?])?
        } else {
            capture_file_source_proofs(src, &[path_to_utf8(&source)?])?
        }
        .remove(0);
        let source_root = source
            .ancestors()
            .nth(relative.components().count())
            .unwrap_or(&source);
        let parts = relative
            .components()
            .map(|part| part.as_os_str().as_encoded_bytes().to_vec())
            .collect::<Vec<_>>();
        views.push(FileConflictView {
            source_proof: source_proof.clone(),
            target_proof: proof.clone(),
            relative_name: crate::conflict_view::display_relative_name(&parts),
            source: conflict_entry_view(source_root, &source_proof),
            target: conflict_entry_view(destination, &proof),
        });
    }
    Ok(views)
}

pub(super) fn invalid_transfer(message: &str) -> io::Error {
    coded_error(
        io::ErrorKind::InvalidInput,
        ErrorCode::InvalidInput,
        message,
    )
}

/// Prüft auch persistierte Aliasdaten, bevor ein Executor VFS oder Secrets nutzt.
pub fn validate_keep_both_targets(
    items: &[PathBuf],
    destination: &Path,
    targets: &[FileKeepBothTarget],
) -> io::Result<()> {
    let mut names = Vec::new();
    for target in targets {
        let source = Path::new(&target.source);
        let path = Path::new(&target.target);
        let name = path
            .file_name()
            .and_then(|value| value.to_str())
            .ok_or_else(|| {
                invalid_transfer(tr(
                    "Konfliktkopie benötigt einen sicheren Namen",
                    "A conflict copy requires a safe name",
                ))
            })?;
        validate_file_name(name)?;
        if !items.iter().any(|item| item == source)
            || path.parent() != Some(destination)
            || target.source_proof.path != target.source
            || names
                .iter()
                .any(|other: &&str| names_may_collide(other, name))
            || items.iter().any(|item| {
                item.file_name()
                    .and_then(|value| value.to_str())
                    .is_some_and(|old| names_may_collide(old, name))
            })
            || targets
                .iter()
                .filter(|other| other.source == target.source)
                .count()
                != 1
        {
            return Err(invalid_transfer(
                tr("Konfliktkopie verlässt den Zielordner oder kollidiert mit der Auswahl", "The conflict copy would leave the destination folder or collide with the selection"),
            ));
        }
        names.push(name);
    }
    Ok(())
}

/// Vor jeder Wirkung alle vergebenen Namen und Quellbelege frisch prüfen. Eine
/// späte Kollision verlangt neue Planung; sie wird niemals zum Merge/Overwrite.
pub fn verify_keep_both_targets(
    src: &dyn Vfs,
    dst: &dyn Vfs,
    items: &[PathBuf],
    destination: &Path,
    targets: &[FileKeepBothTarget],
) -> io::Result<()> {
    validate_keep_both_targets(items, destination, targets)?;
    if targets.is_empty() {
        return Ok(());
    }
    if dst.file_commit_class_at(destination)? != FileCommitClass::Assured {
        return Err(coded_error(
            io::ErrorKind::Unsupported,
            ErrorCode::Unsupported,
            tr(
                "Beide behalten benötigt hier einen atomaren kollisionsfreien Commit",
                "Keep Both requires an atomic commit that cannot replace an existing item here",
            ),
        ));
    }
    let listing = dst.list_complete(destination)?;
    require_complete_safe_listing(
        &listing,
        tr("Konfliktkopie-Ziel", "Conflict copy destination"),
    )?;
    let sources = capture_file_source_proofs(
        src,
        &targets
            .iter()
            .map(|target| target.source.clone())
            .collect::<Vec<_>>(),
    )?;
    for target in targets {
        let name = Path::new(&target.target)
            .file_name()
            .and_then(|value| value.to_str())
            .ok_or_else(|| {
                invalid_transfer(tr("Konfliktname fehlt", "Conflict name is missing"))
            })?;
        if listing
            .entries
            .iter()
            .any(|entry| names_may_collide(&entry.entry.name, name))
            || !sources.contains(&target.source_proof)
        {
            return Err(coded_error(
                io::ErrorKind::Interrupted,
                ErrorCode::PlanDrift,
                if is_en() {
                    format!("The confirmed conflict copy name is now in use or the source has changed: {}. Please create a new plan.", target.target)
                } else {
                    format!("Der bestätigte Konfliktkopie-Name ist inzwischen belegt oder die Quelle geändert: {}. Bitte neu planen.", target.target)
                },
            ));
        }
    }
    Ok(())
}

pub fn prepare_keep_both_targets(
    src: &dyn Vfs,
    dst: &dyn Vfs,
    destination: &Path,
    items: &[PathBuf],
    conflicts: &[String],
) -> io::Result<Vec<FileKeepBothTarget>> {
    if conflicts.is_empty() || dst.file_commit_class_at(destination)? != FileCommitClass::Assured {
        return Ok(Vec::new());
    }
    let listing = dst.list_complete(destination)?;
    require_complete_safe_listing(
        &listing,
        tr("Konfliktkopie-Namensvergabe", "Conflict copy naming"),
    )?;
    let mut names = listing
        .entries
        .iter()
        .map(|entry| entry.entry.name.clone())
        .collect::<Vec<_>>();
    names.extend(
        items
            .iter()
            .filter_map(|item| item.file_name()?.to_str().map(str::to_owned)),
    );
    let mut targets = Vec::new();
    for source in items {
        let original_target = target_path_in(destination, source)?;
        if !conflicts
            .iter()
            .any(|path| Path::new(path).starts_with(&original_target))
        {
            continue;
        }
        let source_text = path_to_utf8(source)?;
        let proof = capture_file_source_proofs(src, std::slice::from_ref(&source_text))?.remove(0);
        if proof.is_symlink || (!proof.is_dir && !proof.is_file) {
            return Ok(Vec::new());
        }
        if proof.is_dir {
            // Eine Konfliktkopie verspricht den vollständigen Baum. Die normale
            // additive Auslassungsbilanz darf diese Variante nicht freischalten.
            match scan_totals(src, std::slice::from_ref(source), false) {
                Ok(_) => {}
                Err(error) if error_code(&error) == ErrorCode::InvalidData => return Ok(Vec::new()),
                Err(error) => return Err(error),
            }
        }
        let original = crate::BinaryRelativePath(vec![source
            .file_name()
            .ok_or_else(|| invalid_transfer(tr("Quellname fehlt", "Source name is missing")))?
            .as_encoded_bytes()
            .to_vec()]);
        let mut generated = None;
        for _ in 0..32 {
            let candidate = crate::bidirectional::generate_file_copy_path(&original)?;
            let name = String::from_utf8(candidate.0[0].clone()).map_err(io::Error::other)?;
            if names
                .iter()
                .all(|existing| !names_may_collide(existing, &name))
            {
                names.push(name.clone());
                generated = Some(name);
                break;
            }
        }
        let name = generated.ok_or_else(|| {
            invalid_transfer(tr(
                "Kein freier Konfliktname gefunden",
                "No available conflict copy name was found",
            ))
        })?;
        targets.push(FileKeepBothTarget {
            source: source_text,
            target: path_to_utf8(&dst.child_path(destination, &name))?,
            source_proof: proof,
        });
    }
    verify_keep_both_targets(src, dst, items, destination, &targets)?;
    Ok(targets)
}

/// Vergibt ausschließlich lokale Duplikatnamen neben den ausgewählten Originalen.
/// Die zurückgegebenen Quellbelege und Aliasziele müssen unverändert in die Copy-Queue.
pub fn prepare_local_duplicate_targets(
    vfs: &dyn Vfs,
    parent: &Path,
    items: &[PathBuf],
) -> io::Result<Vec<FileKeepBothTarget>> {
    if !vfs.is_local() {
        return Err(coded_error(
            io::ErrorKind::Unsupported,
            ErrorCode::Unsupported,
            tr(
                "Duplizieren ist derzeit nur für lokale Dateien und Ordner umgesetzt",
                "Duplicate currently supports local files and folders only",
            ),
        ));
    }
    validate_local_duplicate_selection(items, parent)?;
    let originals = items
        .iter()
        .map(|path| path_to_utf8(path))
        .collect::<io::Result<Vec<_>>>()?;
    // Auch leere Ordner brauchen einen neuen Namen; eine rekursive Liste von
    // Blattkonflikten würde sie hier übersehen.
    let targets = prepare_keep_both_targets(vfs, vfs, parent, items, &originals)?;
    if targets.len() != items.len() {
        return Err(coded_error(io::ErrorKind::Unsupported, ErrorCode::Unsupported,
            tr("Die Auswahl kann nicht vollständig dupliziert werden: Sie enthält nicht unterstützte Quellen oder unsichere Namen, oder das Ziel bietet keinen atomaren kollisionsfreien Neunamencommit", "The entire selection cannot be duplicated. It includes unsupported sources or unsafe names, or the destination lacks an atomic way to commit under a new name without replacing an existing item.")));
    }
    Ok(targets)
}

pub(super) fn validate_local_duplicate_selection(
    items: &[PathBuf],
    parent: &Path,
) -> io::Result<()> {
    validate_file_operation_paths(items, parent)?;
    if items.is_empty() || items.iter().any(|item| item.parent() != Some(parent)) {
        return Err(invalid_transfer(tr("Duplizieren benötigt eine nichtleere Auswahl direkter Kinder desselben lokalen Ordners", "To duplicate items, select one or more direct children of the same local folder")));
    }
    Ok(())
}

pub(super) fn transfer_target(
    destination: &Path,
    source: &Path,
    targets: &[FileKeepBothTarget],
) -> io::Result<PathBuf> {
    Ok(
        match targets
            .iter()
            .find(|target| Path::new(&target.source) == source)
        {
            Some(target) => PathBuf::from(&target.target),
            None => target_path_in(destination, source)?,
        },
    )
}

/// Persistierbarer Beleg genau eines sichtbar bestätigten Konfliktziels. Pfad und
/// Metadaten allein reichen nicht: Provider-Token binden eine serverseitige Version,
/// der BLAKE3-Hash schützt auch Protokolle ohne solches Token gegen einen typ- und
/// größengleichen Austausch.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FileConflictProof {
    pub path: String,
    pub raw_name: Vec<u8>,
    pub provider_token: Option<Vec<u8>>,
    pub is_dir: bool,
    pub is_file: bool,
    pub is_symlink: bool,
    pub size: u64,
    pub mtime: Option<i64>,
    pub mode: Option<u32>,
    pub device: Option<u64>,
    pub inode: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inode_high: Option<u64>,
    pub content_hash: Option<[u8; 32]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_inheritance: Option<crate::metadata::LocalParentInheritance>,
}

impl FileConflictProof {
    pub(crate) fn from_listed(
        path: &Path,
        listed: &ProofListEntry,
        content_hash: Option<[u8; 32]>,
    ) -> io::Result<Self> {
        Self::from_entry(
            path,
            &listed.entry,
            &listed.raw_name,
            listed.provider_token.clone(),
            content_hash,
        )
    }

    fn from_entry(
        path: &Path,
        entry: &Entry,
        raw_name: &[u8],
        provider_token: Option<Vec<u8>>,
        content_hash: Option<[u8; 32]>,
    ) -> io::Result<Self> {
        Ok(Self {
            path: path_to_utf8(path)?,
            raw_name: raw_name.to_vec(),
            provider_token,
            is_dir: entry.is_dir,
            is_file: entry.is_file,
            is_symlink: entry.is_symlink,
            size: entry.size,
            mtime: entry.mtime,
            mode: entry.mode,
            device: entry.device,
            inode: entry.inode,
            inode_high: entry.inode_high,
            content_hash,
            parent_inheritance: None,
        })
    }

    pub(super) fn matches_listed(&self, listed: &ProofListEntry) -> bool {
        self.raw_name == listed.raw_name
            && self.provider_token == listed.provider_token
            && self.is_dir == listed.entry.is_dir
            && self.is_file == listed.entry.is_file
            && self.is_symlink == listed.entry.is_symlink
            && self.size == listed.entry.size
            && self.mtime == listed.entry.mtime
            && self.mode == listed.entry.mode
            && self.device == listed.entry.device
            && self.inode == listed.entry.inode
            && self.inode_high == listed.entry.inode_high
    }
}

/// Bindet die aktuelle Identität aller bestätigten Konfliktpfade. Jedes Elternlisting
/// muss vollständig und sicher dekodierbar sein; reguläre Dateien werden zusätzlich
/// vollständig gehasht, bevor die Bestätigung in die Queue gelangt.
pub fn capture_file_conflict_proofs(
    dst: &dyn Vfs,
    conflicts: &[String],
) -> io::Result<Vec<FileConflictProof>> {
    capture_file_proofs(dst, conflicts, true)
}

/// Ausschließlich Metadaten; diese privaten Vorschauwerte sind keine Inhaltsbelege.
pub fn capture_file_metadata_proofs(
    vfs: &dyn Vfs,
    paths: &[String],
) -> io::Result<Vec<FileConflictProof>> {
    capture_file_proofs(vfs, paths, false)
}

fn capture_file_proofs(
    dst: &dyn Vfs,
    conflicts: &[String],
    read_content: bool,
) -> io::Result<Vec<FileConflictProof>> {
    let mut paths_by_parent = BTreeMap::<&Path, Vec<(&Path, String)>>::new();
    for conflict in conflicts {
        let path = Path::new(conflict);
        let parent = crate::path::file_parent(path).ok_or_else(|| {
            coded_error(
                io::ErrorKind::InvalidInput,
                ErrorCode::InvalidInput,
                tr(
                    "Konfliktpfad besitzt keinen Elternordner",
                    "Conflict path has no parent folder",
                ),
            )
        })?;
        let name = file_name(path).ok_or_else(|| {
            coded_error(
                io::ErrorKind::InvalidInput,
                ErrorCode::InvalidInput,
                tr(
                    "Konfliktname ist nicht sicher dekodierbar",
                    "Conflict name cannot be decoded safely",
                ),
            )
        })?;
        paths_by_parent
            .entry(parent)
            .or_default()
            .push((path, name));
    }

    let mut proofs = Vec::with_capacity(conflicts.len());
    for (parent, paths) in paths_by_parent {
        let listing = dst.list_complete(parent)?;
        require_complete_safe_listing(&listing, tr("Konfliktbindung", "Conflict verification"))?;
        let parent_inheritance = match dst.local_parent_inheritance(parent) {
            Ok(proof) => proof,
            Err(error) if error.kind() == io::ErrorKind::Unsupported => None,
            Err(error) => return Err(error),
        };
        for (path, name) in paths {
            let listed = unique_named_proof(&listing, &name, None)?;
            let content_hash = if read_content && listed.entry.is_file && !listed.entry.is_symlink {
                Some(*hash_vfs_file(dst, path)?.as_bytes())
            } else {
                None
            };
            let mut proof = FileConflictProof::from_listed(path, listed, content_hash)?;
            proof.parent_inheritance = parent_inheritance.clone();
            proofs.push(proof);
        }
    }
    proofs.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(proofs)
}

/// Bindet nur Quellversionen. Eine begrenzte Inhaltsklasse liefert reguläre
/// Inhalte oder einen beobachteten Additionsbaum samt Kinderhashes, ausdrücklich
/// kein striktes Elternlisting und kein erfundenes Servertoken.
/// Native Ordner binden sichere Kinderinhalte und den vollständigen Rohbestand
/// zusätzlich zum strikten Elternbeleg. Unsichere Kinder werden niemals geöffnet.
/// Zielkonflikte und Ersetzungen verwenden weiterhin den strikten Listingvertrag.
pub fn capture_file_source_proofs(
    src: &dyn Vfs,
    paths: &[String],
) -> io::Result<Vec<FileConflictProof>> {
    let mut proofs = Vec::with_capacity(paths.len());
    for path in paths {
        let path = Path::new(path);
        if let Some(entry) = src.interactive_regular_file_source(path)? {
            if !entry.is_file
                || entry.is_dir
                || entry.is_symlink
                || Some(entry.name.as_str()) != file_name(path).as_deref()
            {
                return Err(invalid_transfer(
                    tr("Interaktiver Quellbeleg ist keine eindeutig benannte reguläre Datei", "The source record for this operation does not identify a regular file with an unambiguous name"),
                ));
            }
            let hash = *hash_vfs_file(src, path)?.as_bytes();
            // Der Inhaltsreader prüft EOF und Handle; der letzte Stat erhält auch
            // einen Generationstausch unmittelbar nach dem Readback als Fehler.
            let final_entry = src.interactive_regular_file_source(path)?.ok_or_else(|| {
                invalid_transfer(tr(
                    "Interaktiver Quellbeleg ging verloren",
                    "The source record for this operation was lost",
                ))
            })?;
            let proof = FileConflictProof::from_entry(
                path,
                &entry,
                entry.name.as_bytes(),
                None,
                Some(hash),
            )?;
            if FileConflictProof::from_entry(
                path,
                &final_entry,
                final_entry.name.as_bytes(),
                None,
                Some(hash),
            )? != proof
            {
                return Err(coded_error(
                    io::ErrorKind::Interrupted,
                    ErrorCode::PlanDrift,
                    tr(
                        "Interaktive Quelle änderte sich bei der Konfliktbindung",
                        "The source changed while the conflict was being verified",
                    ),
                ));
            }
            proofs.push(proof);
        } else if src.interactive_copy_children(path)?.is_some() {
            proofs.push(capture_interactive_directory_proof(src, path)?);
        } else {
            let mut current = capture_file_conflict_proofs(src, &[path_to_utf8(path)?])?;
            for proof in &mut current {
                if proof.is_dir && !proof.is_symlink {
                    let hash = capture_native_directory_content_hash(src, path)?;
                    let final_proof =
                        capture_file_metadata_proofs(src, std::slice::from_ref(&proof.path))?
                            .remove(0);
                    if final_proof != *proof {
                        return Err(coded_error(
                            io::ErrorKind::Interrupted,
                            ErrorCode::PlanDrift,
                            tr(
                                "Quellordner änderte sich während seiner Inhaltsbindung",
                                "The source folder changed while its contents were being verified",
                            ),
                        ));
                    }
                    proof.content_hash = Some(hash);
                }
            }
            proofs.extend(current);
        }
    }
    proofs.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(proofs)
}

// Der strikte Elternbeleg des ausgewählten Ordners bleibt separat erhalten.
// Kinder werden je Verzeichnis gemeinsam gebunden; ein eigenes Elternlisting
// je Datei würde große lokale Ordner quadratisch statt linear durchlaufen.
fn capture_native_directory_content_hash(src: &dyn Vfs, path: &Path) -> io::Result<[u8; 32]> {
    let mut listing = src.list_complete(path)?;
    require_complete_source_listing(
        &listing,
        tr(
            "Quellordner-Inhaltsbindung",
            "Source folder content verification",
        ),
        true,
    )?;
    listing.entries.sort_by(|a, b| a.raw_name.cmp(&b.raw_name));
    let mut children = Vec::with_capacity(listing.entries.len());
    for child in listing.entries.iter().filter(|child| child.safely_decoded) {
        let child_path = src.child_path(path, &child.entry.name);
        let hash = if child.entry.is_symlink {
            None
        } else if child.entry.is_dir {
            Some(capture_native_directory_content_hash(src, &child_path)?)
        } else if child.entry.is_file {
            Some(*hash_vfs_file(src, &child_path)?.as_bytes())
        } else {
            None
        };
        children.push(FileConflictProof::from_listed(&child_path, child, hash)?);
    }
    let mut final_listing = src.list_complete(path)?;
    require_complete_source_listing(
        &final_listing,
        tr(
            "Quellordner nach Inhaltsbindung",
            "Source folder after content verification",
        ),
        true,
    )?;
    final_listing
        .entries
        .sort_by(|a, b| a.raw_name.cmp(&b.raw_name));
    let before = listing
        .entries
        .iter()
        .map(|item| {
            (
                &item.raw_name,
                &item.entry,
                &item.provider_token,
                item.safely_decoded,
            )
        })
        .collect::<Vec<_>>();
    let after = final_listing
        .entries
        .iter()
        .map(|item| {
            (
                &item.raw_name,
                &item.entry,
                &item.provider_token,
                item.safely_decoded,
            )
        })
        .collect::<Vec<_>>();
    if serde_json::to_vec(&before).map_err(io::Error::other)?
        != serde_json::to_vec(&after).map_err(io::Error::other)?
    {
        return Err(coded_error(
            io::ErrorKind::Interrupted,
            ErrorCode::PlanDrift,
            tr(
                "Quellordnerbestand änderte sich während seiner Inhaltsbindung",
                "The source folder listing changed while its contents were being verified",
            ),
        ));
    }
    let encoded = if listing.entries.iter().any(|child| !child.safely_decoded) {
        // Die ausgelassenen Bytes und Metadaten bleiben Teil der Versionsbindung.
        // Eine Umbenennung darf nicht unbemerkt aus einer Auslassung eine neue
        // kopierbare Datei machen. Bestehende vollständige Belege bleiben stabil.
        serde_json::to_vec(&("native-source-tree-omissions-v1", children, before))
    } else {
        serde_json::to_vec(&("native-source-tree-v1", children))
    }
    .map_err(io::Error::other)?;
    Ok(*blake3::hash(&encoded).as_bytes())
}

fn capture_interactive_directory_proof(
    src: &dyn Vfs,
    path: &Path,
) -> io::Result<FileConflictProof> {
    let entry = src.stat(path)?;
    if !entry.is_dir || entry.is_symlink {
        return Err(invalid_transfer(tr(
            "Interaktiver Baumbeleg benötigt einen echten Ordner",
            "Recording the source tree requires a real folder",
        )));
    }
    let children = copy_source_children(
        src,
        path,
        tr(
            "Interaktive Quellversion",
            "Source version for this operation",
        ),
    )?;
    let paths = children
        .iter()
        .map(|child| path_to_utf8(&src.child_path(path, &child.entry.name)))
        .collect::<io::Result<Vec<_>>>()?;
    let children = capture_file_source_proofs(src, &paths)?;
    let namespace = src.interactive_source_tree()?.map(|tree| tree.digest);
    // Der beobachtete Namespace-Digest ist kein vom Server ausgestelltes Token.
    // Er gehört zusammen mit allen Kinderinhalten in den Quellversionshash.
    let hash =
        *blake3::hash(&serde_json::to_vec(&(namespace, &children)).map_err(io::Error::other)?)
            .as_bytes();
    let proof =
        FileConflictProof::from_entry(path, &entry, entry.name.as_bytes(), None, Some(hash))?;
    let final_entry = src.stat(path)?;
    copy_source_children(
        src,
        path,
        tr(
            "Interaktive Quellversion nach Inhaltsbindung",
            "Source version after content verification",
        ),
    )?;
    if FileConflictProof::from_entry(
        path,
        &final_entry,
        final_entry.name.as_bytes(),
        None,
        Some(hash),
    )? != proof
    {
        return Err(coded_error(
            io::ErrorKind::Interrupted,
            ErrorCode::PlanDrift,
            tr(
                "Interaktiver Ordner änderte sich während seiner Inhaltsbindung",
                "The folder changed while its contents were being verified",
            ),
        ));
    }
    Ok(proof)
}

pub fn verify_file_source_proofs(src: &dyn Vfs, expected: &[FileConflictProof]) -> io::Result<()> {
    let paths = expected
        .iter()
        .map(|proof| proof.path.clone())
        .collect::<Vec<_>>();
    let current = capture_file_source_proofs(src, &paths)?;
    compare_file_proofs(&current, expected)
}

/// Prüft eine angezeigte Konfliktversion erneut. Ein weggefallener Eintrag ist
/// Drift; Verbindungs- und andere Lesefehler bleiben als solche erhalten.
pub fn verify_file_conflict_proofs(
    vfs: &dyn Vfs,
    expected: &[FileConflictProof],
) -> io::Result<()> {
    let paths = expected
        .iter()
        .map(|proof| proof.path.clone())
        .collect::<Vec<_>>();
    let current = capture_file_conflict_proofs(vfs, &paths).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            coded_error(io::ErrorKind::Interrupted, ErrorCode::PlanDrift,
                if is_en() { format!("A displayed conflict item no longer exists ({error}). Please create a new plan.") } else { format!("Ein angezeigter Konflikteintrag ist nicht mehr vorhanden ({error}); bitte neu planen") })
        } else { error }
    })?;
    compare_file_proofs(&current, expected)
}

/// Nur für eine ausdrücklich passive/Skip-Wirkung. Erwartete Inhaltsbelege
/// werden hier nicht still geschwächt; der Aufrufer muss die Metadatenwahl binden.
pub fn verify_file_metadata_proofs(
    vfs: &dyn Vfs,
    expected: &[FileConflictProof],
) -> io::Result<()> {
    if expected.iter().any(|proof| proof.content_hash.is_some()) {
        return Err(invalid_transfer(tr(
            "Metadatenprüfung akzeptiert keinen Inhaltsbeleg",
            "A content record cannot be used for a metadata check",
        )));
    }
    let paths = expected
        .iter()
        .map(|proof| proof.path.clone())
        .collect::<Vec<_>>();
    let current =
        capture_file_metadata_proofs(vfs, &paths).map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                coded_error(io::ErrorKind::Interrupted, ErrorCode::PlanDrift,
                tr("Ein angezeigter Metadateneintrag ist nicht mehr vorhanden; bitte neu vorbereiten", "A displayed metadata item no longer exists. Please prepare the operation again."))
            } else {
                error
            }
        })?;
    compare_file_proofs(&current, expected)
}

fn compare_file_proofs(
    current: &[FileConflictProof],
    expected: &[FileConflictProof],
) -> io::Result<()> {
    let current = current
        .iter()
        .map(|proof| (proof.path.as_str(), proof))
        .collect::<std::collections::BTreeMap<_, _>>();
    if expected
        .iter()
        .any(|proof| current.get(proof.path.as_str()).copied() != Some(proof))
    {
        return Err(coded_error(
            io::ErrorKind::Interrupted,
            ErrorCode::PlanDrift,
            tr("Quelle oder Ziel änderte sich seit dem Konfliktdialog; bitte neu planen", "The source or destination changed after the conflict dialog. Please create a new plan."),
        ));
    }
    Ok(())
}

/// Prüft die enge Wirkungsklasse für Provider ohne Quarantäne: Zusammenführen von
/// Ordnern bleibt erlaubt. Eine reguläre Quelldatei darf eine reguläre Zieldatei
/// oder den bestätigten Symlink als Verzeichniseintrag ersetzen; der Link wird dabei
/// nie geöffnet. Ordner bleiben von der unwiederherstellbaren Einzelwirkung ausgenommen.
pub fn validate_best_effort_file_replacements(
    src: &dyn Vfs,
    dst: &dyn Vfs,
    dst_dir: &Path,
    items: &[PathBuf],
) -> io::Result<()> {
    for source in items {
        let target = target_path_in(dst_dir, source)?;
        validate_best_effort_replacement(src, source, dst, &target)?;
    }
    Ok(())
}

fn validate_best_effort_replacement(
    src: &dyn Vfs,
    source: &Path,
    dst: &dyn Vfs,
    target: &Path,
) -> io::Result<()> {
    let source_entry = src.stat(source)?;
    if source_entry.is_symlink || (!source_entry.is_file && !source_entry.is_dir) {
        return Ok(());
    }
    let target_entry = match dst.stat(target) {
        Ok(entry) => entry,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if source_entry.is_dir && target_entry.is_dir && !target_entry.is_symlink {
        let listing = copy_source_listing(
            src,
            source,
            tr(
                "Best-Effort-Ersetzungsprüfung",
                "Best-effort replacement check",
            ),
            true,
        )?;
        for child in listing.entries {
            validate_best_effort_replacement(
                src,
                &src.child_path(source, &child.entry.name),
                dst,
                &dst.child_path(target, &child.entry.name),
            )?;
        }
        return Ok(());
    }
    if source_entry.is_file && (target_entry.is_file || target_entry.is_symlink) {
        return Ok(());
    }
    Err(coded_error(
        io::ErrorKind::Unsupported,
        ErrorCode::Unsupported,
        if is_en() {
            format!(
            "Best-effort replacement without quarantine for the conflict at “{}” requires a regular source file and either a regular destination file or a confirmed destination symlink",
            target.display()
        )
        } else {
            format!(
            "Best-Effort-Ersetzen ohne Quarantäne ist am Konflikt „{}“ ausschließlich für eine reguläre Quelldatei und eine reguläre Zieldatei oder einen bestätigten Ziel-Symlink erlaubt",
            target.display()
        )
        },
    ))
}

fn collect_conflicts(
    src: &dyn Vfs,
    source: &Path,
    dst: &dyn Vfs,
    target: &Path,
    conflicts: &mut Vec<String>,
) -> io::Result<()> {
    let source_entry = src.stat(source)?;
    if source_entry.is_symlink || (!source_entry.is_file && !source_entry.is_dir) {
        return Ok(());
    }
    let target_entry = match dst.stat(target) {
        Ok(entry) => entry,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if source_entry.is_dir && target_entry.is_dir && !target_entry.is_symlink {
        let listing = copy_source_listing(
            src,
            source,
            tr("Rekursive Konfliktprüfung", "Recursive conflict check"),
            true,
        )?;
        for child in listing.entries {
            collect_conflicts(
                src,
                &src.child_path(source, &child.entry.name),
                dst,
                &dst.child_path(target, &child.entry.name),
                conflicts,
            )?;
        }
    } else {
        conflicts.push(path_to_utf8(target)?);
    }
    Ok(())
}
