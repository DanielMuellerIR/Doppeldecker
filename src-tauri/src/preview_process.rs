//! Begrenzter Aufruf freiwillig installierter Nur-Lese-Helfer.

use doppeldecker_core::Cancel;
use std::{
    io::{self, Read},
    os::{fd::AsRawFd, unix::process::CommandExt},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub(super) fn bounded_output(
    command: &mut Command,
    limit: usize,
    deadline: Instant,
    cancel: &Cancel,
) -> io::Result<Vec<u8>> {
    bounded_output_impl(
        command,
        Stdio::null(),
        limit,
        deadline,
        cancel,
        true,
        check_worker_memory,
    )
}

pub(super) fn bounded_preview_output(
    command: &mut Command,
    input: Stdio,
    limit: usize,
    deadline: Instant,
    cancel: &Cancel,
) -> io::Result<Vec<u8>> {
    bounded_output_impl(
        command,
        input,
        limit,
        deadline,
        cancel,
        true,
        check_worker_memory,
    )
}

#[cfg(target_os = "macos")]
fn check_worker_memory(pid: u32) -> io::Result<()> {
    const MAX_WORKER_MEMORY: u64 = 768 * 1024 * 1024;
    // SAFETY: rusage_info_v4 ist ein reiner Ausgabepuffer mit Zahlenfeldern.
    let mut usage: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
    // SAFETY: Prozess und seine PID gehören dem noch nicht geernteten Child.
    // Der initialisierte Puffer hat die zur Abfrage passende Strukturgröße.
    let result = unsafe {
        libc::proc_pid_rusage(
            pid as libc::c_int,
            libc::RUSAGE_INFO_V4,
            (&mut usage as *mut libc::rusage_info_v4).cast(),
        )
    };
    if result != 0 {
        let error = io::Error::last_os_error();
        return if error.raw_os_error() == Some(libc::ESRCH) {
            Ok(())
        } else {
            Err(error)
        };
    }
    // macOS unterstützt hier kein RLIMIT_AS/DATA. Auch ein zwischen zwei
    // Abfragen wieder freigegebener Spitzenwert entwertet das Ergebnis.
    if usage
        .ri_phys_footprint
        .max(usage.ri_lifetime_max_phys_footprint)
        > MAX_WORKER_MEMORY
    {
        return Err(io::ErrorKind::OutOfMemory.into());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn check_worker_memory(pid: u32) -> io::Result<()> {
    // Ein großer dateigebundener Adressbereich ist für tagx zulässig. Der
    // resident belegte Speicher bleibt begrenzt. Für den Decoder greift zudem
    // schon im Kind das strengere Kernel-Limit für seinen Adressraum.
    let status = match std::fs::read_to_string(format!("/proc/{pid}/status")) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        result => result?,
    };
    if status
        .lines()
        .filter_map(|line| line.strip_prefix("VmHWM:"))
        .filter_map(|line| line.split_whitespace().next()?.parse::<u64>().ok())
        .any(|kib| kib > 768 * 1024)
    {
        return Err(io::ErrorKind::OutOfMemory.into());
    }
    Ok(())
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn check_worker_memory(_: u32) -> io::Result<()> {
    // Linux setzt das Limit im Kernel, bevor es Systemdecoder startet.
    Ok(())
}

/// Der Vorschauworker bekommt genau einen lesenden Quelldeskriptor. Seine
/// eigenen Helfer bleiben in derselben Prozessgruppe, damit der Elternprozess
/// sie beim Abbruch oder Ablauf der Frist gemeinsam beenden kann.
#[cfg(target_os = "linux")]
pub(super) fn bounded_child_output(
    command: &mut Command,
    input: Stdio,
    limit: usize,
    deadline: Instant,
) -> io::Result<Vec<u8>> {
    bounded_output_impl(
        command,
        input,
        limit,
        deadline,
        &Cancel::new(),
        false,
        |_| Ok(()),
    )
}

fn bounded_output_impl(
    command: &mut Command,
    input: Stdio,
    limit: usize,
    deadline: Instant,
    cancel: &Cancel,
    own_group: bool,
    inspect: impl Fn(u32) -> io::Result<()>,
) -> io::Result<Vec<u8>> {
    if cancel.is_cancelled() || Instant::now() >= deadline {
        return Err(io::ErrorKind::Interrupted.into());
    }
    if own_group {
        command.process_group(0);
    }
    let mut child = command
        .stdin(input)
        .stdout(Stdio::piped())
        // Im Linux-Decoder ist stderr bereits auf /dev/null gebunden.
        // Poppler erbt diesen FD, denn Landlock sperrt neue Schreiböffnungen.
        .stderr(if own_group {
            Stdio::null()
        } else {
            Stdio::inherit()
        })
        .spawn()?;
    let mut reaped = false;
    let result = (|| {
        let mut reader = child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
        let fd = reader.as_raw_fd();
        // SAFETY: Der eigene ChildStdout hält fd während beider fcntl-Aufrufe.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        // SAFETY: Nur der Pipe-Lesedeskriptor wird auf nicht blockierend gesetzt.
        if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut output = Vec::new();
        let mut chunk = [0; 8192];
        let mut eof = false;
        loop {
            if cancel.is_cancelled() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            if Instant::now() >= deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            inspect(child.id())?;
            if !eof {
                match reader.read(&mut chunk) {
                    Ok(0) => eof = true,
                    Ok(count) if output.len() + count <= limit => {
                        output.extend_from_slice(&chunk[..count]);
                        continue;
                    }
                    Ok(_) => return Err(io::ErrorKind::FileTooLarge.into()),
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => return Err(error),
                }
            }
            // Erst nach EOF reap-en. Ein laufender Hilfsprozess kann die Pipe
            // noch offen halten und muss mit der Gruppe abbrechbar bleiben.
            if eof {
                if let Some(status) = child.try_wait()? {
                    reaped = true;
                    return if status.success() {
                        Ok(output)
                    } else {
                        Err(io::ErrorKind::InvalidData.into())
                    };
                }
            }
            std::thread::sleep(Duration::from_millis(12));
        }
    })();
    if result.is_err() && !reaped {
        if own_group {
            // SAFETY: process_group(0) bindet das Kind an eine eigene Gruppe.
            unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
        } else {
            let _ = child.kill();
        }
        let _ = child.wait();
    }
    result
}

#[cfg(test)]
#[test]
fn preview_helfer_begrenzt_ausgabe_und_laufzeit() {
    let cancel = Cancel::new();
    let mut command = Command::new("/bin/sh");
    command.args(["-c", "printf 12345"]);
    let error = bounded_output(
        &mut command,
        4,
        Instant::now() + Duration::from_secs(3),
        &cancel,
    )
    .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::FileTooLarge);

    let mut command = Command::new("/bin/sleep");
    command.arg("10");
    let error = bounded_output(
        &mut command,
        1024,
        Instant::now() + Duration::from_millis(150),
        &cancel,
    )
    .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
}
