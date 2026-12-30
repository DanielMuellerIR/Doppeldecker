//! Bedingte Teilantworten für Medien. Eine Anfrage besitzt ihren eigenen HTTP-Strom.
use super::*;
use crate::vfs::PreviewRanges;
use crate::Cancel;
use reqwest::header::{ACCEPT_ENCODING, CONTENT_RANGE, RANGE};
use std::future::Future;
use tokio::runtime::{Builder, Runtime};

const CANCEL_POLL: Duration = Duration::from_millis(50);

struct BoundFile {
    provider: Arc<WebDavVfs>,
    generation: u64,
    session: WebDavSession,
    url: Url,
    version: resume::WebDavFileVersion,
    cancel: Cancel,
    runtime: Option<Runtime>,
    client: reqwest::Client,
}

struct WebDavPreview(Arc<BoundFile>);

pub(super) fn bind(
    provider: Arc<WebDavVfs>,
    path: &Path,
    expected: &Entry,
    expected_version: Option<&[u8]>,
    cancel: &Cancel,
) -> io::Result<Arc<dyn PreviewRanges>> {
    check_cancel(cancel)?;
    interactive_namespace::validate_path(path)?;
    if !expected.is_file || expected.is_symlink {
        return Err(invalid(tr(
            "WebDAV-Medienvorschau benötigt eine reguläre Datei",
            "The WebDAV media preview requires a regular file",
        )));
    }
    let (binding, remote) = provider.bind_listing(path)?;
    let observed = stat_proof_in_session(&binding.session, &remote).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            preview_drift()
        } else {
            error
        }
    })?;
    check_cancel(cancel)?;
    if expected_version.is_some_and(|version| observed.provider_token.as_deref() != Some(version)) {
        return Err(preview_drift());
    }
    let entry = &observed.entry;
    if !entry.is_file
        || entry.is_symlink
        || entry.name != expected.name
        || entry.size != expected.size
        || entry.mtime != expected.mtime
        || expected
            .created
            .is_some_and(|time| entry.created != Some(time))
    {
        return Err(preview_drift());
    }
    let etag = observed
        .provider_token
        .and_then(|value| String::from_utf8(value).ok())
        .filter(|value| validate_strong_etag(value).is_ok())
        .ok_or_else(unsupported)?;
    let url = resource_url(&binding.session.identity.origin, &remote)?;

    // Das Lese-Timeout begrenzt einen stockenden Stream. Ein Total-Timeout
    // würde dagegen auch eine laufende Wiedergabe langer Medien abschneiden.
    let client = reqwest::Client::builder()
        .use_preconfigured_tls((*binding.session.http.tls).clone())
        .https_only(true)
        // Auch gemeinsam aktivierte Cargo-Features dürfen eine unerwartet
        // kodierte Teilantwort nicht dekodieren und ihren Header entfernen.
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd()
        .retry(reqwest::retry::never())
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(TLS_IO_TIMEOUT)
        .user_agent(concat!("Doppeldecker/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(http_error)?;
    let runtime = Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("doppeldecker-webdav-preview")
        .enable_all()
        .build()?;
    let file = BoundFile {
        provider,
        generation: binding.generation,
        session: binding.session,
        url,
        version: resume::WebDavFileVersion {
            etag,
            size: entry.size,
            mtime: entry.mtime,
        },
        cancel: cancel.clone(),
        runtime: Some(runtime),
        client,
    };
    file.check_current()?;
    Ok(Arc::new(WebDavPreview(Arc::new(file))))
}

impl BoundFile {
    fn check_current(&self) -> io::Result<()> {
        check_cancel(&self.cancel)?;
        let state = lock(&self.provider.state);
        if state.generation != self.generation || state.session.identity != self.session.identity {
            return Err(preview_drift());
        }
        Ok(())
    }

    fn wait<T>(&self, future: impl Future<Output = reqwest::Result<T>>) -> io::Result<T> {
        self.runtime
            .as_ref()
            .expect("Offene Vorschau besitzt ihre Runtime")
            .block_on(async {
                let mut future = std::pin::pin!(future);
                loop {
                    self.check_current()?;
                    if let Ok(result) = tokio::time::timeout(CANCEL_POLL, future.as_mut()).await {
                        self.check_current()?;
                        return result.map_err(|error| http_error(error.without_url()));
                    }
                }
            })
    }
}

impl Drop for BoundFile {
    fn drop(&mut self) {
        // Das Fenster darf die letzte Referenz auch in einer Tokio-Aufgabe
        // freigeben. Die eigene I/O-Runtime beendet ihre Requests im Hintergrund.
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

impl PreviewRanges for WebDavPreview {
    fn open(&self, offset: u64, length: u64) -> io::Result<Box<dyn Read + Send>> {
        let file = &self.0;
        file.check_current()?;
        let end = offset
            .checked_add(length)
            .filter(|end| length != 0 && *end <= file.version.size)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    tr(
                        "WebDAV-Lesebereich verlässt die gebundene Datei",
                        "The WebDAV read range goes beyond the bound file",
                    ),
                )
            })?;
        let http = &file.session.http;
        let request = file
            .client
            .get(file.url.clone())
            .basic_auth(&http.username, Some(http.password.expose()))
            .header(IF_MATCH, file.version.etag.as_str())
            .header(ACCEPT_ENCODING, "identity")
            .header(RANGE, format!("bytes={offset}-{}", end - 1));
        let response = file.wait(async move { request.send().await })?;
        verify_preview_reply(
            response.status(),
            response.headers(),
            &file.version,
            offset,
            end,
        )?;
        Ok(Box::new(RangeReader {
            file: file.clone(),
            response: Some(response),
            bytes: Vec::new(),
            cursor: 0,
            remaining: length,
        }))
    }
}

fn verify_preview_reply(
    status: StatusCode,
    headers: &HeaderMap,
    version: &resume::WebDavFileVersion,
    start: u64,
    end: u64,
) -> io::Result<()> {
    if matches!(
        status,
        StatusCode::NOT_FOUND
            | StatusCode::GONE
            | StatusCode::PRECONDITION_FAILED
            | StatusCode::RANGE_NOT_SATISFIABLE
    ) {
        return Err(preview_drift());
    }
    // Eine abweichende ETag ist auch dann Drift, wenn der Server Range ignoriert.
    // Auf eine Momentaufnahme darf nur eine fehlende Lesefähigkeit verweisen.
    if matches!(status, StatusCode::OK | StatusCode::PARTIAL_CONTENT) {
        let actual =
            require_strong_etag(headers, "WebDAV-GET-Bereich").map_err(|_| unsupported())?;
        if actual != version.etag {
            return Err(preview_drift());
        }
    }
    if status == StatusCode::PARTIAL_CONTENT {
        if headers.get_all(CONTENT_TYPE).iter().any(|header| {
            header
                .to_str()
                .ok()
                .and_then(|value| value.split(';').next())
                .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("multipart/byteranges"))
        }) {
            return Err(unsupported());
        }
        let range =
            required_header(headers, CONTENT_RANGE, "Content-Range").map_err(|_| unsupported())?;
        if range
            .rsplit_once('/')
            .and_then(|(_, size)| size.parse::<u64>().ok())
            .is_some_and(|size| size != version.size)
        {
            return Err(preview_drift());
        }
    }
    resume::verify_range_reply(status, headers, version, start, end).map_err(|error| {
        if status == StatusCode::PARTIAL_CONTENT && error.kind() == io::ErrorKind::InvalidData {
            unsupported()
        } else {
            error
        }
    })
}

struct RangeReader {
    file: Arc<BoundFile>,
    response: Option<reqwest::Response>,
    // Ein Stück des HTTP-Bodys. Wir sammeln weder den angeforderten Bereich
    // noch alle empfangenen Stücke, auch wenn der GET bis zum Dateiende läuft.
    bytes: Vec<u8>,
    cursor: usize,
    remaining: u64,
}

impl RangeReader {
    fn read_checked(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.file.check_current()?;
        if self.remaining == 0 {
            return Ok(0);
        }
        let response = self.response.as_mut().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::BrokenPipe,
                tr(
                    "WebDAV-Teilstrom wurde beendet",
                    "The WebDAV range stream was closed",
                ),
            )
        })?;
        if self.cursor == self.bytes.len() {
            let next = loop {
                match self.file.wait(response.chunk())? {
                    Some(bytes) if bytes.is_empty() => {}
                    other => break other,
                }
            };
            let next = next.ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    tr(
                        "WebDAV-Teilantwort endete vor der gebundenen Länge",
                        "The WebDAV partial response ended before the bound length",
                    ),
                )
            })?;
            if next.len() as u64 > self.remaining {
                return Err(overlong());
            }
            self.bytes = next.into();
            self.cursor = 0;
        }
        let count = buffer
            .len()
            .min(self.bytes.len() - self.cursor)
            .min(64 * 1024);
        if count as u64 == self.remaining {
            // Der Aufrufer muss nach dem letzten angekündigten Byte nicht mehr
            // lesen. Deshalb prüfen wir das echte Ende vorher.
            loop {
                match self.file.wait(response.chunk())? {
                    Some(bytes) if bytes.is_empty() => {}
                    Some(_) => return Err(overlong()),
                    None => break,
                }
            }
            self.response = None;
        }
        self.file.check_current()?;
        buffer[..count].copy_from_slice(&self.bytes[self.cursor..self.cursor + count]);
        self.cursor += count;
        self.remaining -= count as u64;
        Ok(count)
    }
}

impl Read for RangeReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        let result = self.read_checked(buffer);
        if result.is_err() {
            self.response = None;
        }
        result
    }
}

fn check_cancel(cancel: &Cancel) -> io::Result<()> {
    if !cancel.is_cancelled() {
        return Ok(());
    }
    // Read::read_exact wiederholt ErrorKind::Interrupted automatisch.
    Err(coded_error(
        io::ErrorKind::ConnectionAborted,
        ErrorCode::Interrupted,
        tr(
            "WebDAV-Medienvorschau abgebrochen",
            "The WebDAV media preview was cancelled",
        ),
    ))
}

pub(super) fn preview_drift() -> io::Error {
    coded_error(
        io::ErrorKind::InvalidData,
        ErrorCode::PlanDrift,
        tr(
            "WebDAV-Datei oder Sitzung änderte sich während der Medienvorschau",
            "The WebDAV file or session changed during media preview",
        ),
    )
}

pub(super) fn unsupported() -> io::Error {
    coded_error(
        io::ErrorKind::Unsupported,
        ErrorCode::Unsupported,
        tr(
            "Der WebDAV-Server liefert keinen Bytebereich mit starker ETag",
            "The WebDAV server does not provide byte ranges with strong ETags",
        ),
    )
}

fn overlong() -> io::Error {
    invalid(tr(
        "WebDAV-Teilantwort liefert mehr Bytes als angekündigt",
        "The WebDAV partial response contains more bytes than advertised",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{CONTENT_ENCODING, CONTENT_LENGTH};

    #[test]
    fn webdav_preview_ranges_distinguish_unsupported_replies_and_file_drift() {
        let version = resume::WebDavFileVersion {
            etag: "\"alt\"".into(),
            size: 5 * 1024 * 1024 * 1024,
            mtime: None,
        };
        let start = 4 * 1024 * 1024 * 1024;
        let end = start + 4096;
        let range = format!("bytes {start}-{}/{}", end - 1, version.size);
        let mut headers = HeaderMap::new();
        headers.insert(ETAG, HeaderValue::from_static("\"alt\""));
        headers.insert(CONTENT_RANGE, HeaderValue::from_str(&range).unwrap());
        headers.insert(CONTENT_LENGTH, HeaderValue::from_static("4096"));
        let verify = |status, headers: &HeaderMap| {
            verify_preview_reply(status, headers, &version, start, end)
        };
        assert!(verify(StatusCode::PARTIAL_CONTENT, &headers).is_ok());
        assert_eq!(
            verify(StatusCode::OK, &headers).unwrap_err().kind(),
            io::ErrorKind::Unsupported,
        );
        for status in [
            StatusCode::NOT_FOUND,
            StatusCode::GONE,
            StatusCode::PRECONDITION_FAILED,
            StatusCode::RANGE_NOT_SATISFIABLE,
        ] {
            assert_eq!(
                crate::error_code(&verify(status, &headers).unwrap_err()),
                ErrorCode::PlanDrift
            );
        }
        let mut changed = headers.clone();
        changed.insert(ETAG, HeaderValue::from_static("\"neu\""));
        for status in [StatusCode::OK, StatusCode::PARTIAL_CONTENT] {
            assert_eq!(
                crate::error_code(&verify(status, &changed).unwrap_err()),
                ErrorCode::PlanDrift
            );
        }
        let mut changed = headers.clone();
        changed.insert(CONTENT_RANGE, HeaderValue::from_static("bytes 1-4096/4096"));
        assert_eq!(
            crate::error_code(&verify(StatusCode::PARTIAL_CONTENT, &changed).unwrap_err()),
            ErrorCode::PlanDrift,
        );
        for (name, value) in [
            (ETAG, "W/\"alt\""),
            (CONTENT_ENCODING, "gzip"),
            (CONTENT_TYPE, "multipart/byteranges; boundary=example"),
            (CONTENT_LENGTH, "4097"),
            (CONTENT_RANGE, "bytes 0-4095/5368709120"),
        ] {
            let mut changed = headers.clone();
            changed.insert(name, HeaderValue::from_static(value));
            assert_eq!(
                verify(StatusCode::PARTIAL_CONTENT, &changed)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::Unsupported,
            );
        }
    }
}
