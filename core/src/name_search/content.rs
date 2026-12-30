use std::io::{self, Read};
use std::path::Path;
use std::sync::Arc;

use super::{
    verify_search_hits, NameSearchListing, NameSearchObservation, NameSearchReader,
    NameSearchSelection, NAME_SEARCH_MAX_CONTENT_FILE_BYTES,
};
use crate::i18n::tr;
use crate::{
    coded_error, Cancel, Entry, ErrorCode, FtpsVfs, LocalVfs, SftpVfs, SmbVfs, Vfs, WebDavVfs,
};

/// Verwendet dieselben lesenden, providergebundenen Dateikontexte wie die
/// interaktiven Transfers. Die Suche erhält keine Mutationsfähigkeit daraus.
pub enum NameSearchContentSource {
    Local,
    Sftp(Arc<SftpVfs>),
    Ftps(Arc<FtpsVfs>),
    Webdav(Arc<WebDavVfs>),
    Smb(Arc<SmbVfs>),
}

pub struct ContentSearchReader<'a> {
    pub listing: &'a dyn NameSearchReader,
    pub source: &'a NameSearchContentSource,
}

fn changed() -> io::Error {
    coded_error(
        io::ErrorKind::Interrupted,
        ErrorCode::PlanDrift,
        tr(
            "Datei hat sich seit ihrem Listing geändert",
            "File changed since its listing",
        ),
    )
}

fn check_cancel(cancel: &Cancel) -> io::Result<()> {
    if cancel.is_cancelled() {
        return Err(coded_error(
            io::ErrorKind::Interrupted,
            ErrorCode::Interrupted,
            tr("Inhaltssuche abgebrochen", "Content search cancelled"),
        ));
    }
    Ok(())
}

impl NameSearchReader for ContentSearchReader<'_> {
    fn entry_is_hidden(&self, path: &Path, entry: &Entry) -> io::Result<bool> {
        self.listing.entry_is_hidden(path, entry)
    }

    fn read_directory(&self, path: &Path, cancel: &Cancel) -> io::Result<NameSearchListing> {
        self.listing.read_directory(path, cancel)
    }

    fn read_file(
        &self,
        path: &Path,
        entry: &Entry,
        provider_token: Option<&[u8]>,
        cancel: &Cancel,
    ) -> io::Result<Vec<u8>> {
        check_cancel(cancel)?;
        let parent = path.parent().ok_or_else(changed)?;
        let items = [path.to_path_buf()];
        if !entry.is_file || entry.is_symlink || entry.size > NAME_SEARCH_MAX_CONTENT_FILE_BYTES {
            return Err(changed());
        }
        let expected = NameSearchObservation::from_entry(entry, true, provider_token);
        // Vor dem Binder frisch prüfen, damit ein inzwischen beobachteter
        // Ordner weder als Datei gelesen noch als rekursive Auswahl vorbereitet wird.
        let check_version = |vfs: &dyn Vfs| {
            if NameSearchObservation::from_entry(&vfs.stat(path)?, true, provider_token) != expected
            {
                return Err(changed());
            }
            Ok(())
        };
        let check_listing = || {
            verify_search_hits(
                self.listing,
                parent,
                &[NameSearchSelection {
                    parent: parent.to_path_buf(),
                    name: entry.name.clone(),
                    observation: expected.clone(),
                }],
                cancel,
            )
        };
        if provider_token.is_some() {
            check_listing()?;
        }
        let source: Arc<dyn Vfs> = match self.source {
            NameSearchContentSource::Local => {
                let local = LocalVfs::rooted(parent)?;
                check_version(&local)?;
                Arc::new(local.with_verified_reads(&items, cancel)?)
            }
            NameSearchContentSource::Sftp(vfs) => {
                // Das strikte VFS von SFTP liefert kein ungedecktes LSTAT.
                // Die interaktive Klasse liest stattdessen den frischen Elternbestand.
                check_listing()?;
                vfs.interactive_files(parent, &items, cancel)?
            }
            NameSearchContentSource::Ftps(vfs) => {
                check_version(vfs.as_ref())?;
                vfs.interactive_files(parent, &items, cancel)?
            }
            NameSearchContentSource::Webdav(vfs) => {
                check_version(vfs.as_ref())?;
                vfs.clone()
            }
            NameSearchContentSource::Smb(vfs) => {
                check_version(vfs.as_ref())?;
                vfs.interactive_files(parent, &items, cancel)?
            }
        };
        check_version(source.as_ref())?;
        let mut stream = if matches!(self.source, NameSearchContentSource::Webdav(_)) {
            source.open_preview_read(path, provider_token)?
        } else {
            source.open_read(path)?
        }
        .take(entry.size + 1);
        let mut data = Vec::with_capacity(entry.size as usize);
        let mut buffer = [0; 64 * 1024];
        loop {
            check_cancel(cancel)?;
            let count = stream.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            data.extend_from_slice(&buffer[..count]);
        }
        if data.len() as u64 != entry.size {
            return Err(changed());
        }
        check_version(source.as_ref())?;
        if provider_token.is_some() {
            check_listing()?;
        }
        Ok(data)
    }
}
