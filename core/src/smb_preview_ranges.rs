//! Gehaltenes SMB-Datei-Handle für parallele Vorschau-Teilbereiche.
use super::*;
use crate::vfs::PreviewRanges;
use crate::{coded_error, Cancel, ErrorCode};

const READ_CHUNK: u32 = 512 * 1024;
const WAIT_POLL: Duration = Duration::from_millis(50);
const READ_TIMEOUT: Duration = Duration::from_secs(30);

struct BoundFile {
    provider: Option<Arc<SmbVfs>>,
    tree: Arc<Tree>,
    connection: Connection,
    file_id: FileId,
    identity: SmbServerIdentity,
    generation: u64,
    entry: SmbListedEntry,
    cancel: Cancel,
    max_read: u32,
}

struct SmbPreview(Arc<BoundFile>);

pub(in crate::smb) fn bind(
    provider: Arc<SmbVfs>,
    path: &Path,
    expected: &Entry,
    cancel: &Cancel,
) -> io::Result<Arc<dyn PreviewRanges>> {
    check_preview_cancel(cancel)?;
    let parent = path.parent().ok_or_else(|| {
        invalid(tr(
            "SMB-Medienvorschau benötigt einen Dateipfad",
            "The SMB media preview requires a file path",
        ))
    })?;
    if !expected.is_file || expected.is_symlink {
        return Err(invalid(tr(
            "SMB-Medienvorschau benötigt eine reguläre Datei",
            "The SMB media preview requires a regular file",
        )));
    }
    let expected_id = expected.inode.filter(|id| *id != 0).ok_or_else(|| {
        coded_error(
            io::ErrorKind::Unsupported,
            ErrorCode::Unsupported,
            tr(
                "Der SMB-Server meldet keine belastbare Datei-ID für die Medienvorschau",
                "The SMB server provides no reliable file ID for media preview",
            ),
        )
    })?;
    let (identity, generation, tree, mut connection, max_read) = {
        let state = lock(&provider.state);
        (
            state.session.identity.clone(),
            state.generation,
            state.session.tree.clone(),
            state.session.connection.clone(),
            state
                .session
                .connection
                .params()
                .map_or(64 * 1024, |params| params.max_read_size.min(READ_CHUNK)),
        )
    };
    if max_read == 0 {
        return Err(coded_error(
            io::ErrorKind::Unsupported,
            ErrorCode::Unsupported,
            tr(
                "Der SMB-Server bietet keinen READ-Bereich an",
                "The SMB server offers no READ range",
            ),
        ));
    }
    let (remote, scope) = stream_binding_scope(&identity.canonical_root, path, Some(parent))?;
    let (file_id, entry, mut parents) = provider
        .runtime
        .block_on(open_bound_base(
            &mut connection,
            &tree,
            &remote,
            StreamBaseKind::File,
            false,
            &scope,
        ))
        .map_err(|error| {
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound
                    | io::ErrorKind::IsADirectory
                    | io::ErrorKind::NotADirectory
            ) {
                preview_drift()
            } else {
                error
            }
        })?;
    // Die Eltern bleiben nur bis zur Bindung der Auswahl offen. Danach gehen
    // alle Reads direkt an dieselbe Handle-ID. Das gehaltene Datei-Handle
    // schließt konkurrierende SMB-Schreib-/Löschhandles für diese Datei aus.
    let parents_closed =
        provider
            .runtime
            .block_on(close_parents(&mut connection, &tree, &mut parents));
    let file = BoundFile {
        provider: Some(provider),
        tree,
        connection,
        file_id,
        identity,
        generation,
        entry,
        cancel: cancel.clone(),
        max_read,
    };
    parents_closed?;
    file.check_current()?;
    if file.entry.file_id != expected_id
        || file.entry.size != expected.size
        || file.entry.mtime != expected.mtime
        || expected
            .created
            .is_some_and(|time| file.entry.created != Some(time))
        || path.file_name().and_then(|name| name.to_str()) != Some(expected.name.as_str())
    {
        return Err(preview_drift());
    }
    if file.entry.change_time == 0 || file.entry.size > i64::MAX as u64 {
        return Err(coded_error(
            io::ErrorKind::Unsupported,
            ErrorCode::Unsupported,
            tr(
                "Der SMB-Server liefert keinen zuverlässigen Versions- oder Größenbeleg",
                "The SMB server provides no reliable file version or size proof",
            ),
        ));
    }
    Ok(Arc::new(SmbPreview(Arc::new(file))))
}

impl BoundFile {
    fn provider(&self) -> &SmbVfs {
        self.provider
            .as_deref()
            .expect("Provider gehört dem offenen Handle")
    }

    fn check_current(&self) -> io::Result<()> {
        check_preview_cancel(&self.cancel)?;
        let state = lock(&self.provider().state);
        if state.generation != self.generation || state.session.identity != self.identity {
            return Err(preview_drift());
        }
        Ok(())
    }

    fn read_chunk(&self, offset: u64, length: u32) -> io::Result<Vec<u8>> {
        self.check_current()?;
        let mut connection = self.connection.clone();
        let data = self
            .provider()
            .runtime
            .block_on(async {
                let operation = async {
                    let bytes =
                        read_handle_at(&connection, &self.tree, self.file_id, offset, length)
                            .await?;
                    // Lokale Serverprozesse können die SMB-Share-Grenzen umgehen.
                    // Deshalb erst nach einem erneuten Beleg am selben Handle Bytes
                    // ausliefern, auch wenn am Namen längst eine andere Datei liegt.
                    let current = query_handle_entry(
                        &mut connection,
                        &self.tree,
                        self.file_id,
                        String::new(),
                    )
                    .await?;
                    if !same_base(&self.entry, &current)
                        || self.entry.mtime != current.mtime
                        || self.entry.created != current.created
                    {
                        return Err(preview_drift());
                    }
                    Ok(bytes)
                };
                let mut deadline = std::pin::pin!(tokio::time::timeout(READ_TIMEOUT, operation));
                loop {
                    self.check_current()?;
                    if let Ok(result) = tokio::time::timeout(WAIT_POLL, deadline.as_mut()).await {
                        return result.map_err(|_| {
                            io::Error::new(
                                io::ErrorKind::TimedOut,
                                tr(
                                    "SMB-Medienbereich antwortete nicht rechtzeitig",
                                    "The SMB media range did not reply in time",
                                ),
                            )
                        })?;
                    }
                }
            })
            .map_err(|error| {
                if error.kind() == io::ErrorKind::Interrupted {
                    coded_error(
                        io::ErrorKind::ConnectionAborted,
                        crate::error_code(&error),
                        error.to_string(),
                    )
                } else {
                    error
                }
            })?;
        self.check_current()?;
        if data.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                tr(
                    "SMB-Medienbereich endete vor der gebundenen Größe",
                    "The SMB media range ended before the bound size",
                ),
            ));
        }
        Ok(data)
    }
}

impl Drop for BoundFile {
    fn drop(&mut self) {
        let provider = self
            .provider
            .take()
            .expect("Provider gehört dem offenen Handle");
        let handle = provider.runtime.handle().clone();
        let tree = self.tree.clone();
        let mut connection = self.connection.clone();
        let file_id = self.file_id;
        handle.spawn(async move {
            let _ =
                tokio::time::timeout(CONNECT_TIMEOUT, tree.close_handle(&mut connection, file_id))
                    .await;
            // Die Handle-Aufgabe hält die Verbindung selbst dann, wenn das
            // Profil inzwischen getrennt wurde. Der letzte Eigentümer darf
            // die Runtime von ihrem Worker aus nur ohne Warten beenden.
            if let Some(provider) = Arc::into_inner(provider) {
                if let Some(runtime) = Arc::into_inner(provider.runtime) {
                    runtime.shutdown_background();
                }
            }
        });
    }
}

impl PreviewRanges for SmbPreview {
    fn open(&self, offset: u64, length: u64) -> io::Result<Box<dyn Read + Send>> {
        self.0.check_current()?;
        let end = offset
            .checked_add(length)
            .filter(|end| length != 0 && *end <= self.0.entry.size)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    tr(
                        "SMB-Lesebereich verlässt die gebundene Datei",
                        "The SMB read range goes beyond the bound file",
                    ),
                )
            })?;
        Ok(Box::new(RangeReader {
            file: self.0.clone(),
            offset,
            end,
            bytes: Vec::new(),
            cursor: 0,
        }))
    }
}

struct RangeReader {
    file: Arc<BoundFile>,
    offset: u64,
    end: u64,
    bytes: Vec<u8>,
    cursor: usize,
}

impl Read for RangeReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        self.file.check_current()?;
        if self.offset == self.end {
            return Ok(0);
        }
        if self.cursor == self.bytes.len() {
            // Der Vorlauf bleibt unter 512 KiB und endet spätestens am
            // gewünschten Bereichsende. Kleine Proben lesen nur ihre Bytes.
            let length = (self.end - self.offset).min(u64::from(self.file.max_read)) as u32;
            self.bytes = self.file.read_chunk(self.offset, length)?;
            self.cursor = 0;
        }
        let count = buffer
            .len()
            .min(self.bytes.len() - self.cursor)
            .min(64 * 1024);
        buffer[..count].copy_from_slice(&self.bytes[self.cursor..self.cursor + count]);
        self.cursor += count;
        self.offset += count as u64;
        Ok(count)
    }
}

fn check_preview_cancel(cancel: &Cancel) -> io::Result<()> {
    if !cancel.is_cancelled() {
        return Ok(());
    }
    // Read::read_exact wiederholt ErrorKind::Interrupted automatisch.
    Err(coded_error(
        io::ErrorKind::ConnectionAborted,
        ErrorCode::Interrupted,
        tr(
            "SMB-Medienvorschau abgebrochen",
            "The SMB media preview was cancelled",
        ),
    ))
}

fn preview_drift() -> io::Error {
    coded_error(
        io::ErrorKind::InvalidData,
        ErrorCode::PlanDrift,
        tr(
            "SMB-Datei oder Sitzung änderte sich während der Medienvorschau",
            "The SMB file or session changed during media preview",
        ),
    )
}
