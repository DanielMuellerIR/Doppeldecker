//! Die Systemplayer benötigen echte HTTP-Teilantworten und können gleichzeitig
//! Anfang und Ende anfordern. Nur der zufällig gebundene lokale Port wird vor
//! Erzeugung der WebViews in media-src eingetragen. URLs enthalten keine Pfade,
//! Sitzungsdaten oder frei wählbare Ziele. Es gibt keine Request-Protokollierung.
use crate::{AppError, MutexExt};
use doppeldecker_core::i18n::tr;
use doppeldecker_core::vfs::PreviewRanges;
use doppeldecker_core::{Cancel, RemoteProfileBinding, RemoteProfileProtocol};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::utils::config::Csp;

type Sessions = Arc<Mutex<Vec<Session>>>;

struct Session {
    label: String,
    id: String,
    token: String,
    cancel: Cancel,
    bindings: Vec<RemoteProfileBinding>,
    media: Option<Arc<Published>>,
}

struct Published {
    media: Media,
    failure: AtomicU8,
    // Zuletzt freigeben. Solange die Markierung lebt, kann noch ein
    // Dateihandle offen sein oder TempDir die Arbeitskopie entfernen.
    _cleanup: Option<Arc<()>>,
}

pub(crate) struct Media {
    pub(crate) size: u64,
    pub(crate) mime: &'static str,
    pub(crate) source: Arc<dyn PreviewRanges>,
    // Ein bestätigter Serverdownload gehört der Wiedergabe, bis der letzte
    // Dateileser sein Handle auch unter Windows wirklich geschlossen hat.
    pub(crate) _work: Option<doppeldecker_core::preview::PreviewCopy>,
}

#[derive(Default)]
pub(crate) struct Hub {
    sessions: Sessions,
    address: Option<SocketAddr>,
    listener: Option<Arc<()>>,
    staged: Arc<()>,
    // Ein Abbruch kann die asynchron eingeplante Vorbereitung überholen.
    // Nur kurz und mit fester Obergrenze an ihre Fenster-ID erinnern.
    cancelled: Mutex<std::collections::VecDeque<(Instant, String, String)>>,
}

/// Selbst ein Fehler vor dem Start des Workers gibt nur die eigene Reservierung
/// frei. Die zufällige URL ist unabhängig von der ID der WebView.
pub(crate) struct Ticket {
    sessions: Sessions,
    token: String,
    pub(crate) id: String,
    address: Option<SocketAddr>,
    keep: bool,
    staged: std::sync::Weak<()>,
}

fn interrupted() -> io::Error {
    io::ErrorKind::Interrupted.into()
}

fn nonce<const N: usize>() -> io::Result<String> {
    use std::fmt::Write as _;
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| io::ErrorKind::Other)?;
    let mut output = String::with_capacity(N * 2);
    for byte in bytes {
        let _ = write!(output, "{byte:02x}");
    }
    Ok(output)
}

fn revoke(sessions: &Sessions, matching: impl Fn(&Session) -> bool) {
    // Drop eines Streams kann auf ein offenes Providerhandle warten. Die
    // Registrysperre darf während der Freigabe keine andere Ansicht blockieren.
    let mut removed = Vec::new();
    {
        let mut current = sessions.lock_recover();
        for index in (0..current.len()).rev() {
            if matching(&current[index]) {
                let item = current.swap_remove(index);
                item.cancel.cancel();
                removed.push(item);
            }
        }
    }
    // Eine Freigabe kann vom Fenster-Thread kommen. Die URL ist schon
    // gesperrt. Dateilöschung und Providerabbau dürfen den Thread nicht
    // aufhalten. Normale Text- und Bildantworten benötigen keinen Worker.
    if removed.iter().any(|entry| entry.media.is_some()) {
        tauri::async_runtime::spawn_blocking(move || drop(removed));
    }
}

impl Ticket {
    pub(crate) fn attach(
        &self,
        cancel: &Cancel,
        bindings: Vec<RemoteProfileBinding>,
    ) -> io::Result<()> {
        let mut current = self.sessions.lock_recover();
        let entry = current
            .iter_mut()
            .find(|r| r.token == self.token)
            .ok_or_else(interrupted)?;
        entry.cancel = cancel.clone();
        entry.bindings = bindings;
        Ok(())
    }

    pub(crate) fn finish(&mut self) -> io::Result<()> {
        let current = self.sessions.lock_recover();
        let entry = current
            .iter()
            .find(|r| r.token == self.token && !r.cancel.is_cancelled())
            .ok_or_else(interrupted)?;
        self.keep = entry.media.is_some();
        Ok(())
    }

    pub(crate) fn publish(&self, media: Media) -> io::Result<String> {
        let address = self.address.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::AddrNotAvailable,
                tr(
                    "Der lokale Medienplayer konnte nicht gestartet werden.",
                    "The local media player could not be started.",
                ),
            )
        })?;
        let mut current = self.sessions.lock_recover();
        let entry = current
            .iter_mut()
            .find(|r| r.token == self.token && !r.cancel.is_cancelled())
            .ok_or_else(interrupted)?;
        let cleanup = if media._work.is_some() {
            Some(self.staged.upgrade().ok_or_else(interrupted)?)
        } else {
            None
        };
        entry.media = Some(Arc::new(Published {
            media,
            failure: AtomicU8::new(0),
            _cleanup: cleanup,
        }));

        Ok(format!("http://{address}/{}", self.token))
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        if !self.keep {
            revoke(&self.sessions, |entry| entry.token == self.token);
        }
    }
}

impl Hub {
    pub(crate) fn failure(&self, label: &str, id: &str) -> Option<&'static str> {
        let sessions = self.sessions.lock_recover();
        let entry = sessions
            .iter()
            .find(|entry| entry.label == label && entry.id == id)?;
        match entry.media.as_ref()?.failure.load(Ordering::Acquire) {
            1 => Some("unsupported"),
            2 => Some("plan_drift"),
            3 => Some("interrupted"),
            _ => None,
        }
    }

    pub(crate) fn start(csp: &mut Option<Csp>) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let address = listener.local_addr()?;
        let mut rules: std::collections::HashMap<_, _> =
            csp.clone().ok_or(io::ErrorKind::InvalidInput)?.into();
        rules
            .get_mut("media-src")
            .ok_or(io::ErrorKind::InvalidInput)?
            .push(format!("http://{address}"));
        let sessions = Sessions::default();
        let lifetime = Arc::new(());
        let weak = Arc::downgrade(&lifetime);
        let registry = sessions.clone();
        std::thread::Builder::new()
            .name("preview-listener".into())
            .spawn(move || {
                let count = Arc::new(AtomicUsize::new(0));
                for incoming in listener.incoming() {
                    let socket = match incoming {
                        Ok(socket) => socket,
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    };
                    if weak.upgrade().is_none() {
                        break;
                    }
                    let sessions = registry.clone();
                    if count.load(Ordering::Relaxed) >= 16 {
                        continue;
                    }
                    count.fetch_add(1, Ordering::Relaxed);
                    let permit = Connection(count.clone());
                    let _ = std::thread::Builder::new()
                        .name("preview-range".into())
                        .spawn(move || {
                            let _permit = permit;
                            let _ = serve(socket, address, sessions);
                        });
                }
            })?;
        *csp = Some(Csp::DirectiveMap(rules));
        Ok(Self {
            sessions,
            address: Some(address),
            listener: Some(lifetime),
            staged: Arc::new(()),
            cancelled: Mutex::default(),
        })
    }

    pub(crate) fn register(
        &self,
        label: &str,
        request_id: Option<String>,
    ) -> Result<Ticket, AppError> {
        let id = match request_id {
            Some(id) if id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit()) => id,
            Some(_) => {
                return Err(AppError::new(
                    "invalid_input",
                    tr("Ungültige Vorschauanfrage.", "Invalid preview request."),
                ))
            }
            None => nonce::<16>()?,
        };
        let token = nonce::<32>()?;
        let mut current = self.sessions.lock_recover();
        if self
            .cancelled
            .lock_recover()
            .iter()
            .any(|(when, window, request)| {
                window == label && request == &id && when.elapsed() < Duration::from_secs(60)
            })
        {
            return Err(interrupted().into());
        }
        let mut window = current.iter().filter(|r| r.label == label);
        if window.clone().count() >= 8 || window.any(|r| r.id == id) {
            return Err(AppError::new(
                "busy",
                tr(
                    "Für dieses Fenster laufen bereits Vorschauanfragen.",
                    "Preview requests are already running in this window.",
                ),
            ));
        }
        current.push(Session {
            label: label.to_owned(),
            id: id.clone(),
            token: token.clone(),
            cancel: Cancel::new(),
            bindings: Vec::new(),
            media: None,
        });
        Ok(Ticket {
            sessions: self.sessions.clone(),
            token,
            address: self.address,
            id,
            keep: false,
            staged: Arc::downgrade(&self.staged),
        })
    }

    pub(crate) fn release(&self, label: &str, id: Option<&str>) {
        if let Some(id) = id {
            if id.len() != 32 || !id.bytes().all(|c| c.is_ascii_hexdigit()) {
                return;
            }
            let mut cancelled = self.cancelled.lock_recover();
            while cancelled.len() >= 256
                || cancelled
                    .front()
                    .is_some_and(|(when, _, _)| when.elapsed() >= Duration::from_secs(60))
            {
                cancelled.pop_front();
            }
            cancelled.push_back((Instant::now(), label.to_owned(), id.to_owned()));
        }
        revoke(&self.sessions, |entry| {
            entry.label == label && id.is_none_or(|id| id == entry.id)
        });
    }

    pub(crate) fn shutdown(&self) {
        revoke(&self.sessions, |_| true);
        // Nur bestätigte oder kleine temporäre Kopien benötigen ein Warten.
        // Ein aktiver HTTP-Leser prüft spätestens beim nächsten Schreibversuch
        // den Abbruch. Ein fehlerhaftes Laufwerk darf den Exit nicht blockieren.
        let deadline = Instant::now() + Duration::from_secs(3);
        while Arc::strong_count(&self.staged) > 1 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub(crate) fn invalidate(&self, protocol: RemoteProfileProtocol, id: &str) {
        revoke(&self.sessions, |entry| {
            entry
                .bindings
                .iter()
                .any(|binding| crate::queue_runtime::binding_matches_profile(binding, protocol, id))
        });
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        self.listener.take();
        revoke(&self.sessions, |_| true);
        if let Some(address) = self.address.take() {
            // Der blockierende Listener beobachtet das Ende des Besitzers
            // ohne einen periodischen Timer im unbenutzten Dateimanager.
            let _ = TcpStream::connect_timeout(&address, Duration::from_millis(100));
        }
    }
}

struct Connection(Arc<AtomicUsize>);
impl Drop for Connection {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

fn number(value: &str) -> Option<u64> {
    if !value.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

// Unterstützt bewusst nur einen zusammenhängenden Bereich. Das Ende in HTTP
// ist inklusive. Intern sind alle Bereiche durch Start und Länge definiert.
fn range(header: &str, size: u64) -> Option<(u64, u64)> {
    let (unit, bytes) = header.split_once('=')?;
    if !unit.eq_ignore_ascii_case("bytes") || size == 0 {
        return None;
    }
    let (start, end) = bytes.split_once('-')?;
    if start.is_empty() {
        let count = number(end)?.min(size);
        return (count > 0).then_some((size - count, count));
    }
    let start = number(start)?;
    if start >= size {
        return None;
    }
    let end = if end.is_empty() {
        size - 1
    } else {
        number(end)?.min(size - 1)
    };
    Some((start, end.checked_sub(start)? + 1))
}

struct Request<'a> {
    token: &'a str,
    head: bool,
    range: Option<&'a str>,
}

fn parse<'a>(header: &'a str, address: &str) -> Option<Request<'a>> {
    let mut lines = header.split("\r\n");
    let mut line = lines.next()?.split(' ');
    let head = match line.next()? {
        "HEAD" => true,
        "GET" => false,
        _ => return None,
    };
    let token = line.next()?.strip_prefix('/')?;
    if token.len() != 64
        || !token.bytes().all(|c| c.is_ascii_hexdigit())
        || !matches!(line.next(), Some("HTTP/1.1" | "HTTP/1.0"))
        || line.next().is_some()
    {
        return None;
    }
    let mut host = None;
    let mut range = None;
    for line in lines {
        if line.is_empty() {
            break;
        }
        let (key, value) = line.split_once(':')?;
        let value = value.trim();
        if key.eq_ignore_ascii_case("host") {
            if host.replace(value).is_some() {
                return None;
            }
        } else if key.eq_ignore_ascii_case("range") {
            if range.replace(value).is_some() {
                return None;
            }
        } else if key.eq_ignore_ascii_case("origin")
            && !matches!(
                value,
                "tauri://localhost" | "http://tauri.localhost" | "https://tauri.localhost" | "null"
            )
        {
            return None;
        }
    }
    (host == Some(address)).then_some(Request { token, head, range })
}

fn read_request(socket: &mut TcpStream) -> io::Result<String> {
    let mut buf = [0_u8; 16384];
    let mut used = 0;
    let deadline = Instant::now() + Duration::from_secs(3);
    while used < buf.len() && Instant::now() < deadline {
        let count = socket.read(&mut buf[used..])?;
        if count == 0 {
            break;
        }
        used += count;
        if buf[..used].ends_with(b"\r\n\r\n") {
            return String::from_utf8(buf[..used].to_vec())
                .map_err(|_| io::ErrorKind::InvalidData.into());
        }
    }
    Err(io::ErrorKind::InvalidInput.into())
}

// Beim Pausieren lässt der Player den Lesepuffer volllaufen. Ein Timeout
// ist dann nur Gelegenheit zur Abbruchprüfung. Nach einem Teilwrite geht
// es exakt an der ersten noch nicht übertragenen Position weiter.
fn send_block(output: &mut impl Write, mut bytes: &[u8], cancel: &Cancel) -> io::Result<()> {
    while !bytes.is_empty() {
        if cancel.is_cancelled() {
            return Err(interrupted());
        }
        match output.write(bytes) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => bytes = &bytes[n..],
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::Interrupted
                        | io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                ) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn serve(mut socket: TcpStream, address: SocketAddr, sessions: Sessions) -> io::Result<()> {
    socket.set_read_timeout(Some(Duration::from_secs(3)))?;
    socket.set_write_timeout(Some(Duration::from_millis(300)))?;
    let header = read_request(&mut socket)?;
    let resolved = parse(&header, &address.to_string()).and_then(|request| {
        let records = sessions.lock_recover();
        let record = records
            .iter()
            .find(|record| record.token == request.token && !record.cancel.is_cancelled())?;
        Some((request, record.media.clone()?, record.cancel.clone()))
    });
    let Some((request, media, cancel)) = resolved else {
        return socket.write_all(
            b"HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
        );
    };
    let record_failure = |error: &io::Error| {
        use doppeldecker_core::ErrorCode;
        let failure = match doppeldecker_core::error_code(error) {
            ErrorCode::Unsupported => 1,
            ErrorCode::PlanDrift => 2,
            ErrorCode::Interrupted => 3,
            _ => 0,
        };
        // Drift und Abbruch bleiben gegenüber einer gleichzeitig abgelehnten
        // Teilanfrage maßgeblich und dürfen keine Kopieroption auslösen.
        media.failure.fetch_max(failure, Ordering::Release);
    };
    let media = &media.media;
    let size = media.size;
    let (offset, length, status) = match request.range {
        None => (0, size, "200 OK"),
        Some(value) => match range(value, size) {
            Some((offset, length)) => (offset, length, "206 Partial Content"),
            None => return write!(socket, "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{size}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"),
        }
    };
    let mut response = format!(
        "HTTP/1.1 {status}\r\nConnection: close\r\nCache-Control: no-store\r\nAccept-Ranges: bytes\r\nX-Content-Type-Options: nosniff\r\nContent-Type: {}\r\nContent-Length: {length}\r\n",
        media.mime
    );
    if request.range.is_some() {
        let last = offset + length - 1;
        response.push_str(&format!("Content-Range: bytes {offset}-{last}/{size}\r\n"));
    }
    response.push_str("\r\n");
    if request.head {
        return socket.write_all(response.as_bytes());
    }
    let mut input = match media.source.open(offset, length) {
        Ok(reader) => reader,
        Err(error) => {
            record_failure(&error);
            return socket.write_all(
                b"HTTP/1.1 503 Service Unavailable\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
            );
        }
    };
    send_block(&mut socket, response.as_bytes(), &cancel)?;
    let mut buf = vec![0_u8; 64 * 1024];
    let mut left = length;
    while left > 0 && !cancel.is_cancelled() {
        let want = left.min(buf.len() as u64) as usize;
        let n = input.read(&mut buf[..want]).inspect_err(record_failure)?;
        if n == 0 || cancel.is_cancelled() {
            break;
        }
        send_block(&mut socket, &buf[..n], &cancel)?;
        left -= n as u64;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    const SIZE: u64 = (6 << 30) + 21;

    #[derive(Default)]
    struct Observed(Mutex<Vec<(u64, u64)>>);
    impl PreviewRanges for Observed {
        fn open(&self, offset: u64, length: u64) -> io::Result<Box<dyn Read + Send>> {
            assert!(length <= 16, "unerwarteter Vollabruf");
            self.0.lock_recover().push((offset, length));
            Ok(Box::new(Cursor::new(vec![b'x'; length as usize])))
        }
    }

    fn send(address: SocketAddr, path: &str, method: &str, headers: &str) -> String {
        let mut connection = TcpStream::connect(address).unwrap();
        connection
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        write!(
            connection,
            "{method} /{path} HTTP/1.1\r\nHost: {address}\r\n{headers}\r\n"
        )
        .unwrap();
        let mut response = String::new();
        connection.read_to_string(&mut response).unwrap();
        response
    }

    #[test]
    fn fehlender_abspielbereich_bleibt_dem_fenster_zugeordnet() {
        struct RangeUnsupported;
        impl PreviewRanges for RangeUnsupported {
            fn open(&self, _: u64, length: u64) -> io::Result<Box<dyn Read + Send>> {
                if length > 4 {
                    return Err(io::ErrorKind::Unsupported.into());
                }
                Ok(Box::new(Cursor::new(vec![b'x'; length as usize])))
            }
        }
        let mut csp = Some(Csp::Policy("media-src blob:".into()));
        let hub = Hub::start(&mut csp).unwrap();
        let address = hub.address.unwrap();
        let mut ticket = hub.register("pane-a", None).unwrap();
        let url = ticket
            .publish(Media {
                size: 12,
                mime: "video/mp4",
                source: Arc::new(RangeUnsupported),
                _work: None,
            })
            .unwrap();
        let path = url.rsplit('/').next().unwrap();
        assert!(send(address, path, "GET", "Range: bytes=0-3\r\n").contains("206 Partial Content"));
        assert!(
            send(address, path, "GET", "Range: bytes=0-11\r\n").contains("503 Service Unavailable")
        );
        assert_eq!(hub.failure("pane-a", &ticket.id), Some("unsupported"));
        assert_eq!(hub.failure("pane-b", &ticket.id), None);
        ticket.finish().unwrap();
    }

    #[test]
    fn preview_liefert_nur_angeforderte_bereiche_und_widerruft_fensterweise() {
        let mut csp = Some(Csp::Policy("default-src 'self'; media-src blob:".into()));
        let hub = Hub::start(&mut csp).unwrap();
        let address = hub.address.unwrap();
        assert_eq!(address.ip(), Ipv4Addr::LOCALHOST);
        let policy = csp.unwrap().to_string();
        assert!(policy.contains(&format!("media-src blob: http://{address}")));
        let mut ticket = hub.register("pane-a", None).unwrap();
        let id = ticket.id.clone();
        let source = Arc::new(Observed::default());
        let cancel = Cancel::new();
        ticket.attach(&cancel, vec![]).unwrap();
        let url = ticket
            .publish(Media {
                size: SIZE,
                source: source.clone(),
                mime: "video/mp4",
                _work: None,
            })
            .unwrap();
        let token = url.strip_prefix(&format!("http://{address}/")).unwrap();
        assert_ne!(token, id);
        ticket.finish().unwrap();
        drop(ticket);
        let head = send(address, token, "HEAD", "");
        assert!(head.starts_with("HTTP/1.1 200"));
        assert!(head.contains(&format!("Content-Length: {SIZE}\r\n")));
        assert!(head.ends_with("\r\n\r\n"));
        for malformed in [
            "bytes=0-4,9-20",
            "bytes=5-3",
            "bytes=-0",
            "bytes=99999999999-",
            "bytes=18446744073709551616-",
        ] {
            let response = send(address, token, "GET", &format!("Range: {malformed}\r\n"));
            assert!(response.starts_with("HTTP/1.1 416"));
            assert!(response.contains(&format!("Content-Range: bytes */{SIZE}")));
        }
        for headers in [
            "Host: localhost\r\n",
            "Origin: https://example.invalid\r\n",
            "Range: bytes=-2\r\nRange: bytes=-4\r\n",
        ] {
            assert!(send(address, token, "GET", headers).starts_with("HTTP/1.1 404"));
        }
        assert!(source.0.lock_recover().is_empty());
        hub.release("pane-b", Some(&id));
        std::thread::scope(|scope| {
            for (range, offset, length) in [
                ("0-1", 0, 2),
                ("-4", SIZE - 4, 4),
                ("6442450962-", SIZE - 3, 3),
            ] {
                scope.spawn(move || {
                    let data = send(address, token, "GET", &format!("Range: bytes={range}\r\n"));
                    assert!(data.starts_with("HTTP/1.1 206"));
                    assert!(data.contains(&format!(
                        "Content-Range: bytes {offset}-{}/{SIZE}",
                        offset + length - 1
                    )));
                    assert!(data.ends_with(&format!("\r\n\r\n{}", "x".repeat(length as usize))));
                });
            }
        });
        let mut reads = source.0.lock_recover().clone();
        reads.sort();
        assert_eq!(reads, [(0, 2), (SIZE - 4, 4), (SIZE - 3, 3)]);
        hub.release("pane-a", Some(&id));
        assert!(cancel.is_cancelled());
        assert!(send(address, token, "GET", "Range: bytes=-2\r\n").starts_with("HTTP/1.1 404"));
    }

    #[test]
    fn preview_uebersteht_pausen_nach_teilschreibvorgaengen_und_reagiert_auf_abbruch() {
        #[derive(Default)]
        struct SlowPlayer {
            received: Vec<u8>,
            attempts: u8,
            abort: Option<Cancel>,
        }
        impl Write for SlowPlayer {
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
            fn write(&mut self, data: &[u8]) -> io::Result<usize> {
                self.attempts += 1;
                if let Some(abort) = &self.abort {
                    abort.cancel();
                    return Err(io::ErrorKind::WouldBlock.into());
                }
                match self.attempts {
                    2 => Err(io::ErrorKind::TimedOut.into()),
                    3 => Err(io::ErrorKind::WouldBlock.into()),
                    5 => Err(io::ErrorKind::Interrupted.into()),
                    _ => {
                        let n = data.len().min(2);
                        self.received.extend(&data[..n]);
                        Ok(n)
                    }
                }
            }
        }
        let cancel = Cancel::new();
        let mut player = SlowPlayer::default();
        send_block(&mut player, b"Fortsetzung", &cancel).unwrap();
        assert_eq!(player.received, b"Fortsetzung");
        player.abort = Some(cancel.clone());
        assert_eq!(
            send_block(&mut player, b"Abbruch", &cancel)
                .unwrap_err()
                .kind(),
            io::ErrorKind::Interrupted
        );
        assert_eq!(player.received, b"Fortsetzung");
    }

    #[test]
    fn preview_exit_entfernt_auch_gerade_freigegebene_arbeitskopien() {
        let mut csp = Some(Csp::Policy("media-src blob:".into()));
        let hub = Hub::start(&mut csp).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        // Auf macOS führt TMPDIR häufig über /var nach /private/var.
        // Wie beim Vorschaucache der App den echten Pfad übergeben.
        let work = tmp.path().canonicalize().unwrap();
        let work = doppeldecker_core::path::strip_windows_verbatim_prefix(&work);
        let source_root = tempfile::tempdir().unwrap();
        let root = source_root.path().canonicalize().unwrap();
        let root = doppeldecker_core::path::strip_windows_verbatim_prefix(&root);
        let original = root.join("input");
        std::fs::write(&original, b"test").unwrap();
        let endpoint = doppeldecker_core::ProviderEndpoint::local(&root).unwrap();
        for window in ["a", "b"] {
            let cancel = Cancel::new();
            let source =
                doppeldecker_core::preview::PreviewSource::bind(&endpoint, &original, &cancel)
                    .unwrap();
            let doppeldecker_core::preview::StagedPreview::Ready(copy) =
                source.stage(&work, None, &cancel).unwrap()
            else {
                panic!("Arbeitskopie fehlt");
            };
            let mut ticket = hub.register(window, None).unwrap();
            ticket
                .publish(Media {
                    size: 4,
                    mime: "video/mp4",
                    source: Arc::new(Observed::default()),
                    _work: Some(copy),
                })
                .unwrap();
            ticket.finish().unwrap();
        }
        hub.release("a", None);
        hub.shutdown();
        assert!(tmp.path().read_dir().unwrap().next().is_none());
        assert!(hub.sessions.lock_recover().is_empty());
    }

    #[test]
    fn preview_sperrt_abgebrochene_vorbereitung_und_veraltete_profile() {
        let hub = Hub::default();
        let early = "c".repeat(32);
        hub.release("a", Some(&early));
        assert!(hub.register("a", Some(early.clone())).is_err());
        assert!(hub.register("b", Some(early)).is_ok());
        let first = hub.register("a", None).unwrap();
        assert!(hub.register("a", Some(first.id.clone())).is_err());
        let mut second = hub.register("b", Some(first.id.clone())).unwrap();
        hub.release("a", None);
        assert!(first.attach(&Cancel::new(), vec![]).is_err());
        let cancel = Cancel::new();
        let binding = RemoteProfileBinding::new(RemoteProfileProtocol::Sftp, "test", 1).unwrap();
        second.attach(&cancel, vec![binding]).unwrap();
        hub.invalidate(RemoteProfileProtocol::Smb, "test");
        assert!(!cancel.is_cancelled());
        hub.invalidate(RemoteProfileProtocol::Sftp, "test");
        assert!(cancel.is_cancelled());
        assert!(second.finish().is_err());
        assert!(hub.sessions.lock_recover().is_empty());
    }
}
