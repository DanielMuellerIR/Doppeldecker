//! Die interaktive Vorschau bindet die gewählte Datei genau einmal. Eine
//! vollständige Serverkopie darf erst nach der Größenentscheidung entstehen.
use crate::i18n::tr;
use crate::preview_file::{stage_local, LocalPreview};
use crate::vfs::PreviewRanges;
use crate::{Cancel, Entry, ProviderEndpoint, ProviderKind, Vfs};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

enum Backend {
    Local(Arc<LocalPreview>),
    Server {
        vfs: Arc<dyn Vfs>,
        observed: Box<Entry>,
        version: Option<Vec<u8>>,
    },
}

pub struct PreviewSource {
    backend: Backend,
    root: PathBuf,
    path: PathBuf,
    pub size: u64,
    pub limitations: Vec<String>,
}

pub enum StagedPreview {
    Ready(PreviewCopy),
    Confirm(String),
}

/// Eine lokale Arbeitskopie oder ein manifestierter Serverdownload mit Lease.
pub struct PreviewCopy(PreviewCopyStorage);

enum PreviewCopyStorage {
    Local {
        path: PathBuf,
        _work: tempfile::TempDir,
    },
    Remote(Box<crate::remote_snapshot::PreviewSnapshot>),
}

impl PreviewCopy {
    pub fn path(&self) -> &Path {
        match &self.0 {
            PreviewCopyStorage::Local { path, .. } => path,
            PreviewCopyStorage::Remote(snapshot) => &snapshot.path,
        }
    }

    pub fn directory(&self) -> &Path {
        self.path()
            .parent()
            .expect("Arbeitskopie liegt in einem eigenen Ordner")
    }
}

fn changed() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        tr(
            "Die Quelldatei hat sich geändert. Bitte die Vorschau neu laden.",
            "The source file changed. Reload the preview.",
        ),
    )
}

/// Nur den hier exklusiv angelegten Ordner privat machen. Insbesondere unter
/// Windows kann die geerbte DACL des Caches weitere Leserechte enthalten.
pub fn private_work(cache: &Path) -> io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let work = builder.prefix("inspection-").tempdir_in(cache)?;
    #[cfg(windows)]
    crate::local_fs::protect_private_directory(work.path())?;
    Ok(work)
}

impl PreviewSource {
    pub fn bind(endpoint: &ProviderEndpoint, path: &Path, cancel: &Cancel) -> io::Result<Self> {
        let root = endpoint.root();
        // ProviderEndpoint::local kanonisiert unter Windows mit verbatim-Präfix.
        // LocalPreview gleicht beide Schreibweisen an und bindet anschließend
        // jede Komponente. Serverpfade behalten ihre exakte Schreibweise.
        let (backend, size) = if endpoint.kind() == ProviderKind::Local {
            let file = LocalPreview::open(root, path)?;
            let size = file.size();
            (Backend::Local(Arc::new(file)), size)
        } else {
            if path == root
                || !path.starts_with(root)
                || crate::validate_file_operation_root(path)?.as_os_str() != path.as_os_str()
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    tr(
                        "Ungültige Datei für die Vorschau.",
                        "Invalid file for preview.",
                    ),
                ));
            }
            let (vfs, _) = endpoint.interactive_file_read_context(&[path.to_owned()], cancel)?;
            let (observed, version) = vfs.preview_stat(path, cancel)?;
            if !observed.is_file || observed.is_dir || observed.is_symlink {
                return Err(changed());
            }
            let size = observed.size;
            (
                Backend::Server {
                    vfs,
                    observed: Box::new(observed),
                    version,
                },
                size,
            )
        };
        Ok(Self {
            backend,
            size,
            path: path.into(),
            root: root.into(),
            limitations: endpoint.interactive_file_read_limitations(),
        })
    }

    pub fn local(&self) -> Option<&Arc<LocalPreview>> {
        match &self.backend {
            Backend::Local(file) => Some(file),
            Backend::Server { .. } => None,
        }
    }

    pub fn ranges(&self, cancel: &Cancel) -> io::Result<Arc<dyn PreviewRanges>> {
        match &self.backend {
            Backend::Local(file) => Ok(Arc::new(LocalRanges(file.clone()))),
            Backend::Server {
                vfs,
                observed,
                version,
            } => vfs
                .clone()
                .preview_ranges_bound(&self.path, observed, version.as_deref(), cancel),
        }
    }

    /// Die Dateigröße wird erneut ermittelt, bevor ein bestätigter Download
    /// beginnt. Kein allgemeines "immer herunterladen" aus der WebView übernehmen.
    pub fn stage(
        &self,
        cache: &Path,
        confirmed_bytes: Option<u64>,
        cancel: &Cancel,
    ) -> io::Result<StagedPreview> {
        if confirmed_bytes.is_some_and(|count| count != self.size) {
            return Err(changed());
        }
        let confirmed = confirmed_bytes.is_some() || self.size <= super::PREVIEW_MAX_BYTES;
        match &self.backend {
            Backend::Local(file) => {
                file.verify()?;
                let work = private_work(cache)?;
                let result = stage_local(&self.root, &self.path, work.path(), confirmed, cancel);
                file.verify()?;
                match result {
                    Err(e) if !confirmed && e.kind() == io::ErrorKind::Unsupported =>
                        Ok(StagedPreview::Confirm(tr(
                            "Auf diesem Laufwerk wird dafür eine vollständige temporäre Kopie benötigt.",
                            "This drive requires a full temporary copy for this operation.",
                        ).into())),
                    other => other.map(|path| StagedPreview::Ready(PreviewCopy(PreviewCopyStorage::Local { path, _work: work }))),
                }
            }
            Backend::Server {
                vfs,
                observed,
                version,
            } => {
                if !confirmed {
                    return Ok(StagedPreview::Confirm(tr(
                        "Dafür muss die gesamte Datei vorübergehend auf dieses Gerät geladen werden.",
                        "This requires downloading the whole file temporarily to this device.",
                    ).into()));
                }
                let check = || -> io::Result<()> {
                    let (current, actual_version) = vfs.preview_stat(&self.path, cancel)?;
                    if !current.is_file
                        || current.is_symlink
                        || current.size != self.size
                        || actual_version != *version
                        || current.mtime != observed.mtime
                        || current.object_id() != observed.object_id()
                    {
                        return Err(changed());
                    }
                    Ok(())
                };
                check()?;
                let snapshot = crate::remote_snapshot::download_preview_snapshot(
                    vfs.as_ref(),
                    &self.path,
                    cache,
                    cancel,
                    self.size,
                    version.as_deref(),
                )?;
                let snapshot_bytes = snapshot.bytes;
                let held = crate::remote_snapshot::PreviewSnapshot::new(snapshot, cache, cancel)?;
                check()?;
                if snapshot_bytes != self.size {
                    return Err(changed());
                }
                Ok(StagedPreview::Ready(PreviewCopy(
                    PreviewCopyStorage::Remote(Box::new(held)),
                )))
            }
        }
    }
}

struct LocalRanges(Arc<LocalPreview>);

struct BoundedRead {
    file: Arc<LocalPreview>,
    next: u64,
    remaining: u64,
}

impl PreviewRanges for LocalRanges {
    fn open(&self, offset: u64, length: u64) -> io::Result<Box<dyn Read + Send>> {
        if offset > self.0.size() || length > self.0.size() - offset {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.0.verify()?;
        Ok(Box::new(BoundedRead {
            file: self.0.clone(),
            next: offset,
            remaining: length,
        }))
    }
}

impl Read for BoundedRead {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let want = self.remaining.min(buf.len() as u64) as usize;
        if want == 0 {
            return Ok(0);
        }
        let n = self.file.read_at(self.next, &mut buf[..want])?;
        if n == 0 {
            return Err(changed());
        }
        self.remaining -= n as u64;
        self.next += n as u64;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Seek, SeekFrom, Write};

    #[test]
    fn preview_bereiche_bleiben_gebunden_und_bestaetigung_passt_zur_groesse() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let root = crate::path::strip_windows_verbatim_prefix(&root);
        let endpoint = ProviderEndpoint::local(&root).unwrap();
        let path = root.join("Media.bin");
        let offset = if cfg!(unix) {
            (4_u64 << 30) + 5
        } else {
            (9_u64 << 20) + 5
        };
        let mut file = std::fs::File::create(&path).unwrap();
        file.seek(SeekFrom::Start(offset)).unwrap();
        file.write_all(b"extra").unwrap();
        drop(file);
        let cancel = Cancel::new();
        let selected = PreviewSource::bind(&endpoint, &path, &cancel).unwrap();
        assert_eq!(selected.size, offset + 5);
        let ranges = selected.ranges(&cancel).unwrap();
        let mut part = Vec::new();
        ranges
            .open(offset + 1, 3)
            .unwrap()
            .read_to_end(&mut part)
            .unwrap();
        assert_eq!(part, b"xtr");
        assert!(ranges.open(offset + 1, 5).is_err());
        assert!(ranges.open(u64::MAX, 1).is_err());
        assert!(selected.stage(&root, Some(offset), &cancel).is_err());
        assert!(!root.join("input.bin").exists());
        std::fs::write(&path, b"changed").unwrap();
        assert!(ranges.open(0, 1).is_err());
    }
}
