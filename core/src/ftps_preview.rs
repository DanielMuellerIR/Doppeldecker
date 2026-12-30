//! Interaktive Bereichslesung über FTP REST STREAM. FTP bindet beobachtbare
//! Verzeichnis- und Dateifakten, bietet aber weder einen gehaltenen Dateihandle
//! noch eine atomare Momentaufnahme über mehrere Datensitzungen.

use super::*;
use crate::{vfs::PreviewRanges, Cancel};
use std::net::SocketAddr;
use std::path::PathBuf;

const READ_CHUNK: usize = 64 * 1024;
const TAIL_PROBE_BYTES: u64 = 4 * 1024;

struct Source {
    provider: Arc<FtpsVfs>,
    identity: FtpsServerIdentity,
    generation: u64,
    peer: SocketAddr,
    path: PathBuf,
    remote: String,
    size: u64,
    facts: Vec<Vec<u8>>,
    // Ein kleines belegtes Dateiende zeigt, dass REST im echten Datenlauf
    // wirkt, und bindet einen Inhaltsvergleich über frische Sitzungen.
    tail: Option<Vec<u8>>,
    cancel: Cancel,
    drifted: AtomicBool,
}

pub(super) fn bind(
    provider: Arc<FtpsVfs>,
    path: &Path,
    expected: &Entry,
    version: Option<&[u8]>,
    cancel: &Cancel,
) -> io::Result<Arc<dyn PreviewRanges>> {
    check_cancel(cancel)?;
    let (identity, generation, peer) = {
        let state = lock(&provider.state);
        (
            state.session.identity.clone(),
            state.generation,
            state.session.stream.get_ref().peer_addr()?,
        )
    };
    let remote = map_virtual_path(&identity.canonical_root, path)?;
    let mut source = Source {
        provider,
        identity,
        generation,
        peer,
        path: path.to_path_buf(),
        remote,
        size: expected.size,
        facts: Vec::new(),
        tail: None,
        cancel: cancel.clone(),
        drifted: AtomicBool::new(false),
    };
    let mut session = source.fresh_session()?;
    let (entry, facts) = observe(&mut session, path, cancel)?;
    if !expected.is_file
        || expected.is_symlink
        || expected.name != entry.name
        || expected.size != entry.size
        || expected.mtime != entry.mtime
        || version.is_some_and(|version| version != facts_stamp(source.generation, &facts))
    {
        return Err(source_drift());
    }
    source.facts = facts;
    if source.size > 1 {
        let probe = source.probe_tail(&mut session);
        source.tail = Some(source.check_probe(&mut session, probe)?);
    }
    source.check()?;
    Ok(Arc::new(FtpsPreviewRanges(Arc::new(source))))
}

fn facts_stamp(generation: u64, facts: &[Vec<u8>]) -> [u8; 32] {
    let mut stamp = blake3::Hasher::new();
    stamp.update(&generation.to_le_bytes());
    for fact in facts {
        stamp.update(&(fact.len() as u64).to_le_bytes());
        stamp.update(fact);
    }
    *stamp.finalize().as_bytes()
}

/// Auch die erste Datei-Beobachtung nutzt die eigene abbrechbare Lesesitzung.
/// Die gemeinsam genutzte Sitzung hält dabei weder Datenstream noch Listing offen.
pub(super) fn observe_entry(
    provider: &FtpsVfs,
    path: &Path,
    cancel: &Cancel,
) -> io::Result<(Entry, [u8; 32])> {
    check_cancel(cancel)?;
    let (generation, peer) = {
        let state = lock(&provider.state);
        (
            state.generation,
            state.session.stream.get_ref().peer_addr()?,
        )
    };
    let mut session = provider.fresh_session()?;
    if session.stream.get_ref().peer_addr()? != peer {
        return Err(source_drift());
    }
    let (entry, facts) = observe(&mut session, path, cancel)?;
    if provider.session_generation() != generation {
        return Err(source_drift());
    }
    Ok((entry, facts_stamp(generation, &facts)))
}

fn check_cancel(cancel: &Cancel) -> io::Result<()> {
    if cancel.is_cancelled() {
        // Read::read_exact und read_to_end würden Interrupted erneut versuchen.
        return Err(coded_error(
            io::ErrorKind::Other,
            ErrorCode::Interrupted,
            tr("FTP-Vorschau abgebrochen.", "FTP preview canceled."),
        ));
    }
    Ok(())
}

fn source_drift() -> io::Error {
    coded_error(
        io::ErrorKind::InvalidData,
        ErrorCode::PlanDrift,
        tr(
            "Die FTP-Datei, ein Elternordner oder die Verbindung hat sich während der Vorschau geändert.",
            "The FTP file, a parent folder or the connection changed during preview.",
        ),
    )
}

fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        tr(
            "Der FTP-Server bietet keinen nachweislich funktionierenden REST-STREAM-Zugriff.",
            "The FTP server does not offer verifiable REST STREAM access.",
        ),
    )
}

fn observe(
    session: &mut FtpsSession,
    path: &Path,
    cancel: &Cancel,
) -> io::Result<(Entry, Vec<Vec<u8>>)> {
    let deadline = Instant::now() + IO_TIMEOUT;
    let parts = virtual_components(path)?;
    let (name, parents) = parts.split_last().ok_or_else(|| {
        invalid(tr(
            "Die FTP-Vorschau benötigt einen Dateipfad.",
            "FTP preview requires a file path.",
        ))
    })?;
    // Die vollständigen ausgehandelten MLST-Fakten erhalten auch Unique und
    // Modify-Bruchteile, soweit der Server sie meldet.
    check_cancel(cancel)?;
    if let Some(selection) = &session.read_mlst_facts {
        if let Err(error) = session.stream.opts("MLST", Some(selection)) {
            if !optional_opts_rejection(&error) {
                return Err(ftp_error(error));
            }
        }
    }
    let mut parent = session.identity.canonical_root.clone();
    let mut facts = Vec::with_capacity(parts.len());
    for component in parents {
        let selected = observe_child(session, &parent, component, deadline, cancel)?;
        if selected.entry.is_symlink || !selected.entry.is_dir {
            return Err(source_drift());
        }
        facts.push(selected.provider_token.ok_or_else(source_drift)?);
        parent = join_server_path(&parent, component);
    }
    let selected = observe_child(session, &parent, name, deadline, cancel)?;
    if selected.entry.is_symlink || !selected.entry.is_file {
        return Err(source_drift());
    }
    facts.push(selected.provider_token.ok_or_else(source_drift)?);
    session
        .stream
        .get_ref()
        .set_read_timeout(Some(IO_TIMEOUT))?;
    Ok((selected.entry, facts))
}

fn observe_child(
    session: &mut FtpsSession,
    parent: &str,
    name: &str,
    deadline: Instant,
    cancel: &Cancel,
) -> io::Result<ProofListEntry> {
    let check = || {
        check_cancel(cancel)?;
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                tr(
                    "FTP-Vorschau konnte den Elterneintrag nicht rechtzeitig prüfen.",
                    "FTP preview could not check the parent entry in time.",
                ),
            ));
        }
        Ok(())
    };
    check()?;
    session.stream.get_ref().set_read_timeout(Some(
        deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1)),
    ))?;
    session.stream.cwd(parent).map_err(ftp_error)?;
    let selected = raw_mlsd_current_checked(&mut session.stream, true, Some(deadline), check)?
        .into_iter()
        .find(|listed| listed.entry.name == name)
        .ok_or_else(source_drift)?;
    check()?;
    Ok(selected)
}

fn passive_port(response: &suppaftp::types::Response) -> io::Result<u16> {
    let port = response.as_string().ok().and_then(|text| {
        let (_, suffix) = text.split_once('(')?;
        let (fields, _) = suffix.rsplit_once(')')?;
        let bytes = fields.as_bytes();
        let delimiter = *bytes.first()?;
        if !matches!(delimiter, 33..=126)
            || bytes.len() < 5
            || bytes[..3] != [delimiter; 3]
            || bytes.last() != Some(&delimiter)
        {
            return None;
        }
        let digits = &bytes[3..bytes.len() - 1];
        if !digits.iter().all(u8::is_ascii_digit) {
            return None;
        }
        std::str::from_utf8(digits)
            .ok()?
            .parse::<u16>()
            .ok()
            .filter(|&value| value != 0)
    });
    port.ok_or_else(|| {
        invalid(tr(
            "FTP-Vorschau erhielt keinen gültigen EPSV-Port.",
            "FTP preview did not receive a valid EPSV port.",
        ))
    })
}

impl Source {
    fn check(&self) -> io::Result<()> {
        check_cancel(&self.cancel)?;
        if self.drifted.load(Ordering::Acquire) {
            return Err(source_drift());
        }
        let state = lock(&self.provider.state);
        if state.generation != self.generation || state.session.identity != self.identity {
            return Err(source_drift());
        }
        Ok(())
    }

    fn record<T>(&self, result: io::Result<T>) -> io::Result<T> {
        if result.as_ref().is_err_and(|error| {
            matches!(
                crate::error_code(error),
                ErrorCode::PlanDrift | ErrorCode::NotFound
            )
        }) {
            self.drifted.store(true, Ordering::Release);
        }
        result
    }

    fn fresh_session(&self) -> io::Result<FtpsSession> {
        self.check()?;
        let session = self.provider.fresh_session()?;
        self.check()?;
        if session.identity != self.identity || session.stream.get_ref().peer_addr()? != self.peer {
            return Err(source_drift());
        }
        Ok(session)
    }

    fn verify(&self, session: &mut FtpsSession) -> io::Result<()> {
        self.check()?;
        let (_, facts) = observe(session, &self.path, &self.cancel)?;
        if facts != self.facts {
            return Err(source_drift());
        }
        self.check()
    }

    fn retr_at(&self, session: &mut FtpsSession, offset: u64) -> io::Result<Box<dyn Read + Send>> {
        self.check()?;
        if offset != 0 && !session.rest_stream_supported {
            return Err(unsupported());
        }
        // EPSV muss vor REST liegen. REST gilt für den unmittelbar folgenden
        // Transferbefehl. retr_as_stream würde dazwischen ein EPSV senden.
        let response = session
            .stream
            .custom_command("EPSV", &[Status::ExtendedPassiveMode])
            .map_err(ftp_error)?;
        self.check()?;
        let mut peer = self.peer;
        peer.set_port(passive_port(&response)?);
        let mut socket = TcpStream::connect_timeout(&peer, CONNECT_TIMEOUT)?;
        socket.set_read_timeout(Some(IO_TIMEOUT))?;
        socket.set_write_timeout(Some(IO_TIMEOUT))?;
        self.check()?;
        if offset != 0 {
            session
                .stream
                .custom_command(format!("REST {offset}"), &[Status::RequestFilePending])
                .map_err(|error| {
                    if matches!(&error, FtpError::UnexpectedResponse(response)
                        if matches!(response.status.code(), 500..=504 | 550 | 551))
                    {
                        unsupported()
                    } else {
                        ftp_error(error)
                    }
                })?;
            self.check()?;
        }
        session
            .stream
            .custom_command(
                format!("RETR {}", self.remote),
                &[Status::AboutToSend, Status::AlreadyOpen],
            )
            .map_err(ftp_error)?;
        self.check()?;
        if let Some(config) = &session.data_tls {
            // Dieselbe TLS-Konfiguration prüft Identität und ermöglicht beim
            // Datenkanal die vom Server verlangte Sitzungswiederaufnahme.
            let name = ServerName::try_from(self.provider.config.host.clone())
                .map_err(io::Error::other)?;
            let mut connection =
                rustls::ClientConnection::new(config.clone(), name).map_err(io::Error::other)?;
            while connection.is_handshaking() {
                self.check()?;
                connection.complete_io(&mut socket)?;
            }
            self.check()?;
            let certificate = connection
                .peer_certificates()
                .and_then(|chain| chain.first())
                .ok_or_else(source_drift)?;
            let digest: [u8; 32] = Sha256::digest(certificate.as_ref()).into();
            if self
                .identity
                .certificate
                .as_ref()
                .is_none_or(|pin| pin.sha256 != digest)
            {
                return Err(source_drift());
            }
            Ok(Box::new(rustls::StreamOwned::new(connection, socket)))
        } else {
            Ok(Box::new(socket))
        }
    }

    fn probe_tail(&self, session: &mut FtpsSession) -> io::Result<Vec<u8>> {
        let expected = TAIL_PROBE_BYTES.min(self.size - 1);
        let mut data = self.retr_at(session, self.size - expected)?;
        let mut bytes = vec![0; expected as usize + 1];
        let mut filled = 0;
        // 350 ist nur die Zusage für REST. Ein Server, der trotzdem ab Byte 0
        // sendet, liefert hier mindestens ein Byte mehr als den kleinen Rest.
        while filled < bytes.len() {
            self.check()?;
            let count = data.read(&mut bytes[filled..])?;
            if count == 0 {
                session
                    .stream
                    .finalize_retr_stream(data)
                    .map_err(ftp_error)?;
                if filled as u64 != expected {
                    return Err(unsupported());
                }
                bytes.truncate(filled);
                return Ok(bytes);
            }
            filled += count;
        }
        // Zu viele Bytes. Keine ungültige REST-Position mit einem vollständigen
        // Download verwechseln und den gestörten Kontrollkanal nicht wiederverwenden.
        Err(unsupported())
    }

    fn check_probe(
        &self,
        session: &mut FtpsSession,
        probe: io::Result<Vec<u8>>,
    ) -> io::Result<Vec<u8>> {
        match probe {
            Ok(bytes) => {
                self.verify(session)?;
                if self.tail.as_ref().is_some_and(|tail| tail != &bytes) {
                    return Err(source_drift());
                }
                Ok(bytes)
            }
            Err(error) if error.kind() == io::ErrorKind::Unsupported => {
                // Ein unpassender Rest kann auch auf eine echte Dateiänderung
                // zurückgehen. Der fehlgeschlagene RETR-Kanal bleibt verworfen.
                self.verify(&mut self.fresh_session()?)?;
                Err(error)
            }
            Err(error) => Err(error),
        }
    }

    fn verify_known_tail(&self, offset: u64, data: &[u8]) -> io::Result<()> {
        let Some(tail) = &self.tail else {
            return Ok(());
        };
        let tail_start = self.size - tail.len() as u64;
        let overlap = tail_start.max(offset);
        let end = offset + data.len() as u64;
        if overlap < end
            && data[(overlap - offset) as usize..]
                != tail[(overlap - tail_start) as usize..(end - tail_start) as usize]
        {
            return Err(source_drift());
        }
        Ok(())
    }
}

struct FtpsPreviewRanges(Arc<Source>);

impl PreviewRanges for FtpsPreviewRanges {
    fn open(&self, offset: u64, length: u64) -> io::Result<Box<dyn Read + Send>> {
        let source = &self.0;
        let end = offset
            .checked_add(length)
            .filter(|&end| length > 0 && end <= source.size)
            .ok_or_else(|| {
                invalid(tr(
                    "FTP-Vorschauabschnitt liegt außerhalb der Datei.",
                    "The FTP preview range is outside the file.",
                ))
            })?;
        source.record((|| -> io::Result<Box<dyn Read + Send>> {
            let mut session = source.fresh_session()?;
            source.verify(&mut session)?;
            if source.tail.is_some() {
                let probe = source.probe_tail(&mut session);
                source.check_probe(&mut session, probe)?;
            }
            let data = source.retr_at(&mut session, offset)?;
            Ok(Box::new(FtpsPreviewRange {
                source: source.clone(),
                transfer: Some(Transfer { data, session }),
                offset,
                end,
                buffer: vec![0; READ_CHUNK],
            }))
        })())
    }
}

struct Transfer {
    // Beim vorzeitigen Schließen fallen beide ausschließlich für diesen
    // Bereich geöffneten Verbindungen weg. Es folgt kein Befehl auf dem
    // möglicherweise bereits versetzten Kontrollkanal.
    data: Box<dyn Read + Send>,
    session: FtpsSession,
}

struct FtpsPreviewRange {
    source: Arc<Source>,
    transfer: Option<Transfer>,
    offset: u64,
    end: u64,
    buffer: Vec<u8>,
}

impl FtpsPreviewRange {
    fn finish(&mut self) -> io::Result<()> {
        let Transfer {
            mut data,
            mut session,
        } = self.transfer.take().ok_or_else(source_drift)?;
        if self.end == self.source.size {
            if data.read(&mut [0])? != 0 {
                return Err(source_drift());
            }
            self.source.check()?;
            session
                .stream
                .finalize_retr_stream(data)
                .map_err(ftp_error)?;
            self.source.verify(&mut session)
        } else {
            // Ein endlicher Bereich endet mitten in RETR. Wir schließen
            // beide Kanäle ohne den Rest der Datei zu verwerfen oder auszulesen.
            drop(data);
            drop(session);
            self.source.verify(&mut self.source.fresh_session()?)
        }
    }
}

impl Read for FtpsPreviewRange {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() || self.offset == self.end {
            return Ok(0);
        }
        let result = (|| {
            self.source.check()?;
            let remaining = self.end - self.offset;
            let length = remaining.min(buffer.len() as u64).min(READ_CHUNK as u64) as usize;
            let transfer = self.transfer.as_mut().ok_or_else(source_drift)?;
            let count = transfer.data.read(&mut self.buffer[..length])?;
            if count == 0 {
                return Err(source_drift());
            }
            self.source.check()?;
            self.source
                .verify_known_tail(self.offset, &self.buffer[..count])?;
            if count as u64 == remaining {
                self.finish()?;
            }
            buffer[..count].copy_from_slice(&self.buffer[..count]);
            self.offset += count as u64;
            Ok(count)
        })();
        if result.is_err() {
            // Nach Fehler/Abbruch gibt es keinen stillen Wiederanlauf desselben
            // Bereichs und keine Wiederverwendung des Datenkanals.
            self.transfer.take();
        }
        self.source.record(result)
    }
}
