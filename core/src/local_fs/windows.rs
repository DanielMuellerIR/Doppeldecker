//! Handle-relative lokale Dateisystemzugriffe für Windows 11 (NTFS, exFAT, FAT32, UNC).
//!
//! Analog zum descriptor-relativen Unix-Backend (`openat`/`renameat`/`unlinkat` mit
//! `O_NOFOLLOW`) öffnet jede Operation dieses Moduls den Ausgangsordner mit
//! `FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT` und löst jede einzelne
//! Kindkomponente relativ zum gehaltenen `HANDLE` über `NtCreateFile(..., RootDirectory,
//! FILE_OPEN_REPARSE_POINT)` auf. Dadurch werden weder NTFS-Symlinks noch Junctions
//! (Mount Points) still verfolgt, und `MAX_PATH` wird durch native NT-/Verbatim-Pfade
//! umgangen.
//!
//! Atomares No-Replace- und POSIX-Replace-Rename zwischen gehaltenen Verzeichnishandles
//! verwendet `NtSetInformationFile(FileRenameInformationEx = 65)` mit
//! `FILE_RENAME_FLAG_POSIX_SEMANTICS`. Hardlinks verwenden analog
//! `NtSetInformationFile(FileLinkInformationEx = 72)`.
//!
//! Windows bietet kein POSIX-`fsync(dirfd)` für unprivilegierte Benutzerkonten
//! (`FlushFileBuffers` auf Verzeichnishandles liefert `ERROR_ACCESS_DENIED`).
//! Gemäß Produktentscheidung A2/D1 meldet `file_capabilities` deshalb ehrlich
//! `directory_flush: false`, während `file_flush: true`, atomares NTFS-No-Replace sowie
//! Quarantäne + Restore-Probe aktiv bleiben.

use super::{FileCapabilities, LocalRenameMode};
use crate::i18n::{is_en, tr};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::Arc;

use windows_sys::Win32::Foundation::{
    CloseHandle, DuplicateHandle, GetLastError, LocalFree, DUPLICATE_SAME_ACCESS,
    ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_DIR_NOT_EMPTY, ERROR_FILE_EXISTS,
    ERROR_HANDLE_EOF, ERROR_INVALID_PARAMETER, ERROR_MORE_DATA, ERROR_NO_MORE_FILES,
    ERROR_PATH_NOT_FOUND, ERROR_SHARING_VIOLATION, HANDLE, INVALID_HANDLE_VALUE, NTSTATUS,
    UNICODE_STRING,
};
use windows_sys::Win32::Security::Authorization::{
    GetSecurityInfo, SetEntriesInAclW, SetSecurityInfo, EXPLICIT_ACCESS_W, GRANT_ACCESS,
    SE_FILE_OBJECT, TRUSTEE_IS_SID, TRUSTEE_IS_USER, TRUSTEE_W,
};
use windows_sys::Win32::Security::{
    EqualSid, GetAce, GetSecurityDescriptorControl, GetSecurityDescriptorDacl,
    GetSecurityDescriptorOwner, GetTokenInformation, IsValidSid, TokenUser, ACCESS_ALLOWED_ACE,
    ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, SECURITY_DESCRIPTOR_CONTROL,
    TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FileBasicInfo, FileIdBothDirectoryInfo, FileIdBothDirectoryRestartInfo,
    FileIdExtdDirectoryInfo, FileIdExtdDirectoryRestartInfo, FileStreamInfo, FlushFileBuffers,
    GetDiskFreeSpaceExW, GetDiskFreeSpaceW, GetDriveTypeW, GetFileInformationByHandleEx,
    GetFinalPathNameByHandleW, GetVolumeInformationByHandleW, SetFileInformationByHandle,
    BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ALL_ACCESS, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_READONLY,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SPARSE_FILE, FILE_BASIC_INFO,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ,
    FILE_GENERIC_WRITE, FILE_ID_BOTH_DIR_INFO, FILE_ID_EXTD_DIR_INFO, FILE_LIST_DIRECTORY,
    FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FILE_TRAVERSE, FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA, FILE_WRITE_EA, OPEN_EXISTING,
    READ_CONTROL, STANDARD_RIGHTS_READ, SYNCHRONIZE, VOLUME_NAME_GUID, WRITE_DAC,
};
use windows_sys::Win32::System::Ioctl::{
    FILE_ALLOCATED_RANGE_BUFFER, FSCTL_QUERY_ALLOCATED_RANGES,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::System::IO::DeviceIoControl;

use crate::metadata::{
    AclModel, BlobSummary, Capability, DataExtent, MetadataCapabilities, MetadataManifest,
    NamedBlobSummary, Owner, XattrValue,
};
use crate::path::{strip_windows_verbatim_prefix, validate_windows_file_name};
use crate::vfs::{
    entry_extension, Entry, FileTimestamp, LocalMountIdentity, LocalRootIdentity, ProofListEntry,
};

// ---------------------------------------------------------------------------
// NT-Native FFI (`ntdll.dll`) — verifiziert im Phase-1-NTFS-Beweis (ARM64 + x64)
// ---------------------------------------------------------------------------

const OBJ_CASE_INSENSITIVE: u32 = 0x0000_0040;
const FILE_OPEN: u32 = 0x0000_0001;
const FILE_CREATE: u32 = 0x0000_0002;
const FILE_OVERWRITE_IF: u32 = 0x0000_0005;

const FILE_DIRECTORY_FILE: u32 = 0x0000_0001;
const FILE_SYNCHRONOUS_IO_NONALERT: u32 = 0x0000_0020;
const FILE_NON_DIRECTORY_FILE: u32 = 0x0000_0040;
const FILE_OPEN_FOR_BACKUP_INTENT: u32 = 0x0000_4000;
const FILE_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

const FILE_DISPOSITION_INFORMATION: u32 = 13;
const FILE_DISPOSITION_INFORMATION_EX: u32 = 64;
const FILE_RENAME_INFORMATION_EX: u32 = 65;
const FILE_LINK_INFORMATION_EX: u32 = 72;

const FILE_RENAME_FLAG_REPLACE_IF_EXISTS: u32 = 0x0000_0001;
const FILE_RENAME_FLAG_POSIX_SEMANTICS: u32 = 0x0000_0002;
const FILE_LINK_FLAG_POSIX_SEMANTICS: u32 = 0x0000_0002;

const FILE_DISPOSITION_DELETE: u32 = 0x0000_0001;
const FILE_DISPOSITION_POSIX_SEMANTICS: u32 = 0x0000_0002;
const FILE_DISPOSITION_IGNORE_READONLY_ATTRIBUTE: u32 = 0x0000_0010;

const FILE_PERSISTENT_ACLS: u32 = 0x0000_0008;
const FILE_NAMED_STREAMS: u32 = 0x0004_0000;
const FILE_READ_ONLY_VOLUME: u32 = 0x0008_0000;
const FILE_SUPPORTS_SPARSE_FILES: u32 = 0x0000_0040;
const FILE_SUPPORTS_HARD_LINKS: u32 = 0x0040_0000;

const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x0004_0000;
const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;

const SE_DACL_PROTECTED: u16 = 0x1000;
const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
const OBJECT_INHERIT_ACE: u32 = 0x1;
const CONTAINER_INHERIT_ACE: u32 = 0x2;

const FILETIME_UNIX_EPOCH_TICKS: i128 = 116_444_736_000_000_000;
const TICKS_PER_SECOND: i128 = 10_000_000;

const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;

const STATUS_OBJECT_NAME_NOT_FOUND: i32 = 0xC000_0034u32 as i32;
const STATUS_OBJECT_PATH_NOT_FOUND: i32 = 0xC000_003Au32 as i32;
const STATUS_OBJECT_NAME_COLLISION: i32 = 0xC000_0035u32 as i32;
const STATUS_ACCESS_DENIED: i32 = 0xC000_0022u32 as i32;
const STATUS_SHARING_VIOLATION: i32 = 0xC000_0043u32 as i32;
const STATUS_DIRECTORY_NOT_EMPTY: i32 = 0xC000_0101u32 as i32;
const STATUS_NOT_A_DIRECTORY: i32 = 0xC000_0103u32 as i32;
const STATUS_FILE_IS_A_DIRECTORY: i32 = 0xC000_00BAu32 as i32;
const STATUS_INVALID_PARAMETER: i32 = 0xC000_000Du32 as i32;
const STATUS_NOT_SUPPORTED: i32 = 0xC000_00BBu32 as i32;
const STATUS_OBJECT_NAME_INVALID: i32 = 0xC000_0033u32 as i32;
const STATUS_CANNOT_DELETE: i32 = 0xC000_0121u32 as i32;

#[repr(C)]
struct ObjectAttributes {
    length: u32,
    root_directory: HANDLE,
    object_name: *mut UNICODE_STRING,
    attributes: u32,
    security_descriptor: *mut core::ffi::c_void,
    security_quality_of_service: *mut core::ffi::c_void,
}

#[repr(C)]
struct IoStatusBlock {
    status: NTSTATUS,
    information: usize,
}

#[repr(C)]
struct FileRenameOrLinkEx {
    flags: u32,
    root_directory: HANDLE,
    file_name_length: u32,
    file_name: [u16; 1],
}

#[repr(C)]
struct FileDispositionInfoEx {
    flags: u32,
}

#[repr(C)]
struct FileDispositionInfo {
    delete_file: u8,
}

#[link(name = "ntdll")]
extern "system" {
    fn NtCreateFile(
        file_handle: *mut HANDLE,
        desired_access: u32,
        object_attributes: *mut ObjectAttributes,
        io_status_block: *mut IoStatusBlock,
        allocation_size: *mut i64,
        file_attributes: u32,
        share_access: u32,
        create_disposition: u32,
        create_options: u32,
        ea_buffer: *mut core::ffi::c_void,
        ea_length: u32,
    ) -> NTSTATUS;

    fn NtSetInformationFile(
        file_handle: HANDLE,
        io_status_block: *mut IoStatusBlock,
        file_information: *const core::ffi::c_void,
        length: u32,
        file_information_class: u32,
    ) -> NTSTATUS;

    fn RtlNtStatusToDosError(status: NTSTATUS) -> u32;
}

fn ntstatus_to_io_error(status: NTSTATUS, context: &str) -> io::Error {
    let kind = match status {
        STATUS_OBJECT_NAME_NOT_FOUND | STATUS_OBJECT_PATH_NOT_FOUND => io::ErrorKind::NotFound,
        STATUS_OBJECT_NAME_COLLISION => io::ErrorKind::AlreadyExists,
        STATUS_ACCESS_DENIED | STATUS_CANNOT_DELETE => io::ErrorKind::PermissionDenied,
        STATUS_DIRECTORY_NOT_EMPTY => io::ErrorKind::DirectoryNotEmpty,
        STATUS_NOT_A_DIRECTORY => io::ErrorKind::NotADirectory,
        STATUS_FILE_IS_A_DIRECTORY => io::ErrorKind::IsADirectory,
        STATUS_INVALID_PARAMETER | STATUS_OBJECT_NAME_INVALID => io::ErrorKind::InvalidInput,
        STATUS_NOT_SUPPORTED => io::ErrorKind::Unsupported,
        _ => {
            // SAFETY: RtlNtStatusToDosError ist eine reine Mapping-Funktion.
            let win32 = unsafe { RtlNtStatusToDosError(status) };
            let mapped = io::Error::from_raw_os_error(win32 as i32);
            return io::Error::new(
                mapped.kind(),
                format!("{context} (NTSTATUS 0x{:08x}: {mapped})", status as u32),
            );
        }
    };
    io::Error::new(
        kind,
        format!("{context} (NTSTATUS 0x{:08x})", status as u32),
    )
}

fn encode_wide_nul(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain(std::iter::once(0)).collect()
}

fn encode_wide_no_nul(value: &OsStr) -> io::Result<Vec<u16>> {
    let wide: Vec<u16> = value.encode_wide().collect();
    if wide.is_empty() || wide.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Ungültige leere oder NUL-haltige Pfadkomponente",
                "Invalid path component: empty or contains a NUL",
            ),
        ));
    }
    Ok(wide)
}

fn validate_single_component(name: &OsStr) -> io::Result<Vec<u16>> {
    let wide = encode_wide_no_nul(name)?;
    // Keine Pfadtrenner, keine Relativsprünge und keine ADS-Doppelpunkte in
    // einzelnen Kindkomponenten zulassen.
    if wide == [b'.' as u16]
        || wide == [b'.' as u16, b'.' as u16]
        || wide
            .iter()
            .any(|&unit| unit == b'\\' as u16 || unit == b'/' as u16 || unit == b':' as u16)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Pfadkomponente enthält unzulässige Trenn- oder Streamzeichen",
                "Path component contains forbidden separator or stream characters",
            ),
        ));
    }
    Ok(wide)
}

fn dup_handle(handle: &OwnedHandle) -> io::Result<OwnedHandle> {
    let mut duplicated: HANDLE = std::ptr::null_mut();
    // SAFETY: GetCurrentProcess gibt ein Pseudo-Handle zurück; handle ist gültig.
    let ok = unsafe {
        let proc = GetCurrentProcess();
        DuplicateHandle(
            proc,
            handle.as_raw_handle() as HANDLE,
            proc,
            &mut duplicated,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    };
    if ok == 0 || duplicated.is_null() || duplicated == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: duplicated ist ein frisch dupliziertes, exklusiv besessenes HANDLE.
    Ok(unsafe { OwnedHandle::from_raw_handle(duplicated as _) })
}

fn nt_open_relative(
    root: HANDLE,
    name: &OsStr,
    desired_access: u32,
    file_attributes: u32,
    share_access: u32,
    create_disposition: u32,
    create_options: u32,
) -> io::Result<OwnedHandle> {
    let mut wide = validate_single_component(name)?;
    let byte_len = wide
        .len()
        .checked_mul(2)
        .and_then(|n| u16::try_from(n).ok())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                tr("Dateiname ist zu lang", "File name is too long"),
            )
        })?;
    let mut unicode = UNICODE_STRING {
        Length: byte_len,
        MaximumLength: byte_len,
        Buffer: wide.as_mut_ptr(),
    };
    let mut attrs = ObjectAttributes {
        length: std::mem::size_of::<ObjectAttributes>() as u32,
        root_directory: root,
        object_name: &mut unicode,
        attributes: OBJ_CASE_INSENSITIVE,
        security_descriptor: std::ptr::null_mut(),
        security_quality_of_service: std::ptr::null_mut(),
    };
    let mut iosb = IoStatusBlock {
        status: 0,
        information: 0,
    };
    let mut out: HANDLE = std::ptr::null_mut();
    // SAFETY: Alle Zeiger bleiben für den synchronen Aufruf gültig; wide bleibt
    // bis nach NtCreateFile am Leben.
    let status = unsafe {
        NtCreateFile(
            &mut out,
            desired_access,
            &mut attrs,
            &mut iosb,
            std::ptr::null_mut(),
            file_attributes,
            share_access,
            create_disposition,
            create_options | FILE_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
            0,
        )
    };
    if status < 0 {
        return Err(ntstatus_to_io_error(
            status,
            tr("NtCreateFile fehlgeschlagen", "NtCreateFile failed"),
        ));
    }
    if out.is_null() || out == INVALID_HANDLE_VALUE {
        return Err(io::Error::other(tr(
            "NtCreateFile lieferte ungültiges Handle",
            "NtCreateFile returned an invalid handle",
        )));
    }
    // SAFETY: out ist ein gültiges, neu geöffnetes Kernel-Handle.
    Ok(unsafe { OwnedHandle::from_raw_handle(out as _) })
}

fn open_root_prefix_dir(prefix_root: &Path) -> io::Result<OwnedHandle> {
    let verbatim = to_verbatim_root(prefix_root)?;
    let wide = encode_wide_nul(verbatim.as_os_str());
    // SAFETY: wide ist NUL-terminiert. FILE_FLAG_OPEN_REPARSE_POINT verhindert
    // das Verfolgen eines Reparse-Points an der Wurzel.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            FILE_LIST_DIRECTORY | FILE_TRAVERSE | FILE_READ_ATTRIBUTES | READ_CONTROL | SYNCHRONIZE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: handle ist ein frisch geöffnetes HANDLE.
    let owned = unsafe { OwnedHandle::from_raw_handle(handle as _) };
    let basic = query_basic_info(&owned)?;
    if basic.FileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
        return Err(io::Error::new(
            io::ErrorKind::NotADirectory,
            tr(
                "Wurzelpfad ist kein Verzeichnis",
                "The root path is not a directory",
            ),
        ));
    }
    Ok(owned)
}

fn to_verbatim_root(path: &Path) -> io::Result<PathBuf> {
    let mut comps = path.components();
    match comps.next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => {
                Ok(PathBuf::from(format!(r"\\?\{}:\", drive as char)))
            }
            Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
                let mut buf = OsString::from(r"\\?\UNC\");
                buf.push(server);
                buf.push(r"\");
                buf.push(share);
                buf.push(r"\");
                Ok(PathBuf::from(buf))
            }
            _ => Err(invalid_path(path)),
        },
        _ => Err(invalid_path(path)),
    }
}

fn split_absolute_path(path: &Path) -> io::Result<(PathBuf, Vec<OsString>)> {
    if !path.is_absolute() {
        return Err(invalid_path(path));
    }
    let mut prefix_root = None;
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => {
                let mut root = OsString::new();
                root.push(prefix.as_os_str());
                root.push(r"\");
                prefix_root = Some(PathBuf::from(root));
            }
            Component::RootDir => {}
            Component::CurDir => {}
            Component::ParentDir => return Err(invalid_path(path)),
            Component::Normal(name) => {
                validate_single_component(name)?;
                parts.push(name.to_os_string());
            }
        }
    }
    let root = prefix_root.ok_or_else(|| invalid_path(path))?;
    Ok((root, parts))
}

// ---------------------------------------------------------------------------
// Handle-Metadaten, Identität (128-Bit) und Mount-Erkennung
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HandleIdentity {
    device: u64,
    inode: u64,
    inode_high: Option<u64>,
    nlink: u64,
}

impl HandleIdentity {
    fn matches_entry(&self, entry: &Entry) -> bool {
        entry.device == Some(self.device)
            && entry.inode == Some(self.inode)
            && entry.inode_high == self.inode_high
    }
}

fn query_basic_info(handle: &OwnedHandle) -> io::Result<FILE_BASIC_INFO> {
    // SAFETY: Win32-POD-Struktur ohne Invarianten für Null-Initialisierung.
    let mut info: FILE_BASIC_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: info ist korrekt dimensioniert und ausgerichtet.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            handle.as_raw_handle() as HANDLE,
            FileBasicInfo,
            (&mut info as *mut FILE_BASIC_INFO).cast(),
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

fn query_handle_identity(
    handle: &OwnedHandle,
) -> io::Result<(HandleIdentity, BY_HANDLE_FILE_INFORMATION)> {
    let (id, basic) = crate::os_io::windows_handle_identity(handle)?;
    Ok((
        HandleIdentity {
            device: id.volume,
            inode: id.file_id_lo,
            inode_high: id.file_id_hi,
            nlink: id.nlink,
        },
        basic,
    ))
}

fn filetime_ticks_to_timestamp(ticks: i64) -> Option<FileTimestamp> {
    if ticks <= 0 {
        return None;
    }
    let diff = i128::from(ticks) - FILETIME_UNIX_EPOCH_TICKS;
    let seconds = diff.div_euclid(TICKS_PER_SECOND);
    let rem_ticks = diff.rem_euclid(TICKS_PER_SECOND);
    let seconds = i64::try_from(seconds).ok()?;
    let nanoseconds = u32::try_from(rem_ticks * 100).ok()?;
    Some(FileTimestamp {
        seconds,
        nanoseconds,
    })
}

fn timestamp_to_filetime_ticks(time: FileTimestamp) -> io::Result<i64> {
    if time.nanoseconds >= 1_000_000_000 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Ungültige Nanosekunden im Zeitstempel",
                "Invalid nanoseconds in timestamp",
            ),
        ));
    }
    let ticks = i128::from(time.seconds)
        .checked_mul(TICKS_PER_SECOND)
        .and_then(|v| v.checked_add(i128::from(time.nanoseconds / 100)))
        .and_then(|v| v.checked_add(FILETIME_UNIX_EPOCH_TICKS))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                tr("Zeitstempel läuft über", "Timestamp overflows"),
            )
        })?;
    if ticks <= 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Zeitstempel liegt vor der Windows-Epoche 1601",
                "Timestamp is earlier than the Windows epoch of 1601",
            ),
        ));
    }
    i64::try_from(ticks).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            tr("Zeitstempel läuft über", "Timestamp overflows"),
        )
    })
}

fn parse_volume_guid(final_path: &str) -> Option<[u8; 16]> {
    // Erwartet `\\?\Volume{xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx}\...`
    let rest = final_path.strip_prefix(r"\\?\Volume{")?;
    let hex_str = rest.split('}').next()?;
    let hex: String = hex_str.chars().filter(|&c| c != '-').collect();
    if hex.len() != 32 {
        return None;
    }
    let mut out = [0u8; 16];
    for (idx, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&hex[idx * 2..idx * 2 + 2], 16).ok()?;
    }
    Some(out)
}

fn query_final_guid_path(handle: &OwnedHandle) -> Option<String> {
    query_final_path(handle, VOLUME_NAME_GUID)
}

fn query_final_path(handle: &OwnedHandle, flags: u32) -> Option<String> {
    let mut buf = vec![0u16; 512];
    loop {
        // SAFETY: buf hat ausreichende Kapazität.
        let len = unsafe {
            GetFinalPathNameByHandleW(
                handle.as_raw_handle() as HANDLE,
                buf.as_mut_ptr(),
                buf.len() as u32,
                flags,
            )
        };
        if len == 0 {
            return None;
        }
        if (len as usize) < buf.len() {
            return Some(String::from_utf16_lossy(&buf[..len as usize]));
        }
        if len > 65_536 {
            return None;
        }
        buf.resize(len as usize + 1, 0);
    }
}

fn is_local_drive_path(path: &Path) -> bool {
    let text = path.to_string_lossy();
    let trimmed = text.strip_prefix(r"\\?\").unwrap_or(&text);
    let bytes = trimmed.as_bytes();
    if bytes.len() < 2 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' {
        return false;
    }
    let root = encode_wide_nul(OsStr::new(&format!(r"{}:\", bytes[0] as char)));
    // SAFETY: root ist NUL-terminiertes UTF-16.
    let kind = unsafe { GetDriveTypeW(root.as_ptr()) };
    matches!(kind, DRIVE_FIXED | DRIVE_REMOVABLE)
}

fn query_volume_info(handle: &OwnedHandle) -> io::Result<(String, u32, u32)> {
    let mut fs_name = [0u16; 64];
    let mut serial: u32 = 0;
    let mut max_component: u32 = 0;
    let mut flags: u32 = 0;
    // SAFETY: Ausgabepuffer sind korrekt dimensioniert.
    let ok = unsafe {
        GetVolumeInformationByHandleW(
            handle.as_raw_handle() as HANDLE,
            std::ptr::null_mut(),
            0,
            &mut serial,
            &mut max_component,
            &mut flags,
            fs_name.as_mut_ptr(),
            fs_name.len() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let end = fs_name
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(fs_name.len());
    let fs_type = String::from_utf16_lossy(&fs_name[..end]);
    Ok((fs_type, serial, flags))
}

pub(crate) fn mount_identity_from_handle(handle: &OwnedHandle) -> io::Result<LocalMountIdentity> {
    let (fs_type, serial, flags) = query_volume_info(handle)?;
    let final_guid_path = query_final_guid_path(handle);
    let volume_id = final_guid_path.as_deref().and_then(parse_volume_guid);
    let mount_id = if let Some(guid) = volume_id {
        u64::from_le_bytes(guid[0..8].try_into().unwrap())
            ^ u64::from_le_bytes(guid[8..16].try_into().unwrap())
    } else {
        u64::from(serial)
    };
    let mut fsid = serial.to_le_bytes().to_vec();
    if let Some(guid) = volume_id {
        fsid.extend_from_slice(&guid);
    }
    Ok(LocalMountIdentity {
        mount_id,
        unique_mount_id: volume_id.is_some(),
        fsid,
        volume_id,
        fs_type: fs_type.to_ascii_lowercase(),
        mount_flags: u64::from(flags),
    })
}

fn is_ntfs_local(mount: &LocalMountIdentity, path: &Path) -> bool {
    mount.fs_type == "ntfs" && mount.volume_id.is_some() && is_local_drive_path(path)
}

// ---------------------------------------------------------------------------
// Fähigkeiten (`file_capabilities`, `metadata_capabilities`, Sparse)
// ---------------------------------------------------------------------------

#[cfg(test)]
thread_local! {
    static WEAK_FILE_CAPABILITIES_ROOT: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
    pub(crate) static TEST_SPARSE_LAYOUT: std::cell::RefCell<Option<(PathBuf, Vec<DataExtent>)>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn with_weak_file_capabilities_for_test<T>(root: &Path, test: impl FnOnce() -> T) -> T {
    struct Reset(Option<PathBuf>);
    impl Drop for Reset {
        fn drop(&mut self) {
            WEAK_FILE_CAPABILITIES_ROOT.with(|root| *root.borrow_mut() = self.0.take());
        }
    }
    let _reset =
        Reset(WEAK_FILE_CAPABILITIES_ROOT.with(|current| current.replace(Some(root.into()))));
    test()
}

pub(crate) fn file_capabilities(
    root: Option<&RootHandle>,
    parent: &Path,
) -> io::Result<FileCapabilities> {
    let directory = open_dir_nofollow_from(root, parent, false)?;
    let before = mount_identity_from_handle(&directory)?;
    let local_ntfs = is_ntfs_local(&before, parent);
    let local_drive = is_local_drive_path(parent);
    if mount_identity_from_handle(&directory)? != before {
        return Err(io::Error::other(tr(
            "Volume änderte sich während der Fähigkeitsabfrage",
            "Volume changed while checking capabilities",
        )));
    }
    let capabilities = FileCapabilities {
        commit_class: if local_ntfs {
            crate::vfs::FileCommitClass::Assured
        } else {
            crate::vfs::FileCommitClass::BestEffort
        },
        mode_write: false,
        file_flush: local_drive
            && matches!(
                before.fs_type.as_str(),
                "ntfs" | "refs" | "exfat" | "fat32" | "fat"
            ),
        // Produktentscheidung A2/D1: Windows hat kein unprivilegiertes fsync(dirfd).
        directory_flush: false,
    };
    #[cfg(test)]
    let capabilities = WEAK_FILE_CAPABILITIES_ROOT.with(|weak| {
        if weak
            .borrow()
            .as_ref()
            .is_some_and(|root| parent.starts_with(root))
        {
            FileCapabilities {
                commit_class: crate::vfs::FileCommitClass::BestEffort,
                file_flush: false,
                directory_flush: false,
                ..capabilities
            }
        } else {
            capabilities
        }
    });
    Ok(capabilities)
}

pub(crate) fn metadata_capabilities(
    root: Option<&RootHandle>,
    path: &Path,
) -> io::Result<MetadataCapabilities> {
    let directory = open_dir_nofollow_from(root, path, false)?;
    let before = mount_identity_from_handle(&directory)?;
    let flags = before.mount_flags as u32;
    let readonly = flags & FILE_READ_ONLY_VOLUME != 0;
    let cap = |supported: bool| {
        if !supported {
            Capability::Unsupported
        } else if readonly {
            Capability::ReadOnly
        } else {
            Capability::Exact
        }
    };
    let has_acls = flags & FILE_PERSISTENT_ACLS != 0;
    let readonly_cap = |supported: bool| {
        if supported {
            Capability::ReadOnly
        } else {
            Capability::Unsupported
        }
    };
    let capabilities = MetadataCapabilities {
        owner: Capability::Unsupported,
        special_mode_bits: Capability::Unsupported,
        acl_model: if has_acls {
            AclModel::WindowsSid
        } else {
            AclModel::Unsupported
        },
        // Der Metadaten-Sync liest DACLs und ADS. Das Anlegen von ADS an
        // eigenen neuen Kopierzielen erteilt keine allgemeine Sync-Schreibfähigkeit.
        acl: readonly_cap(has_acls),
        xattrs: Capability::Unsupported,
        resource_fork: Capability::Unsupported,
        named_streams: readonly_cap(flags & FILE_NAMED_STREAMS != 0),
        sparse_extents: cap(flags & FILE_SUPPORTS_SPARSE_FILES != 0),
        hardlinks: cap(flags & FILE_SUPPORTS_HARD_LINKS != 0 && before.fs_type == "ntfs"),
    };
    if mount_identity_from_handle(&directory)? != before {
        return Err(io::Error::other(tr(
            "Volume änderte sich während der Metadatenfähigkeitsabfrage",
            "Volume changed while checking metadata capabilities",
        )));
    }
    Ok(capabilities)
}

pub(crate) fn sparse_allocation_unit(
    root: Option<&RootHandle>,
    path: &Path,
) -> io::Result<Option<u32>> {
    let directory = open_dir_nofollow_from(root, path, false)?;
    let mount = mount_identity_from_handle(&directory)?;
    if mount.mount_flags as u32 & FILE_SUPPORTS_SPARSE_FILES == 0 {
        return Ok(None);
    }
    // NTFS verwendet eine Sparse-Granularität von mindestens 64 KiB (oder Clustergröße).
    let root_path = to_verbatim_root(path)?;
    let wide = encode_wide_nul(root_path.as_os_str());
    let mut sectors_per_cluster = 0u32;
    let mut bytes_per_sector = 0u32;
    let mut free_clusters = 0u32;
    let mut total_clusters = 0u32;
    // SAFETY: Zeiger sind gültige Stackvariablen.
    let ok = unsafe {
        GetDiskFreeSpaceW(
            wide.as_ptr(),
            &mut sectors_per_cluster,
            &mut bytes_per_sector,
            &mut free_clusters,
            &mut total_clusters,
        )
    };
    let cluster = if ok != 0 {
        sectors_per_cluster.saturating_mul(bytes_per_sector)
    } else {
        4096
    };
    Ok(Some(cluster.max(65_536)))
}

pub(crate) fn available_bytes(path: &Path) -> io::Result<u64> {
    available_bytes_from(None, path)
}

pub(crate) fn available_bytes_beneath(root: &RootHandle, path: &Path) -> io::Result<u64> {
    available_bytes_from(Some(root), path)
}

fn available_bytes_from(root: Option<&RootHandle>, path: &Path) -> io::Result<u64> {
    let directory = open_dir_nofollow_from(root, path, false)?;
    let guid_path =
        query_final_guid_path(&directory).unwrap_or_else(|| path.to_string_lossy().into_owned());
    let wide = encode_wide_nul(OsStr::new(&guid_path));
    let mut free_to_caller = 0u64;
    let mut total_bytes = 0u64;
    let mut total_free = 0u64;
    // SAFETY: Ausgabepuffer sind gültig.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free_to_caller,
            &mut total_bytes,
            &mut total_free,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(free_to_caller)
}

pub(crate) fn invalid_path(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        if is_en() {
            format!("Invalid local path: {}", path.display())
        } else {
            format!("Ungültiger lokaler Pfad: {}", path.display())
        },
    )
}

// ---------------------------------------------------------------------------
// Private Verzeichnis-DACL-Prüfung und -Absicherung
// ---------------------------------------------------------------------------

struct SidBuf(Vec<u8>);

impl SidBuf {
    fn as_ptr(&self) -> *mut core::ffi::c_void {
        self.0.as_ptr() as *mut core::ffi::c_void
    }
}

fn current_user_sid() -> io::Result<SidBuf> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: Aktuellen Prozess-Token lesend öffnen.
    let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
    if ok == 0 || token.is_null() {
        return Err(io::Error::last_os_error());
    }
    struct TokenGuard(HANDLE);
    impl Drop for TokenGuard {
        fn drop(&mut self) {
            // SAFETY: Gültiges, im Besitz befindliches Win32-Handle wird exakt einmal geschlossen.
            unsafe { CloseHandle(self.0) };
        }
    }
    let _guard = TokenGuard(token);
    let mut needed = 0u32;
    // SAFETY: Alle Zeiger, Handles und Pufferlängen sind für die Dauer des synchronen Win32-/NT-Aufrufs gültig.
    unsafe {
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
    }
    if needed == 0 {
        return Err(io::Error::last_os_error());
    }
    // Ausgerichteter 8-Byte-Puffer (Vec<u64>) statt Vec<u8>, damit der Cast auf
    // TOKEN_USER garantiert korrekt ausgerichtet ist.
    let words = (needed as usize)
        .div_ceil(std::mem::size_of::<u64>())
        .max(1);
    let mut buf = vec![0u64; words];
    // SAFETY: buf besitzt mindestens `needed` beschreibbare Bytes mit 8-Byte-Alignment.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr().cast(),
            needed,
            &mut needed,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: buf ist 8-Byte-ausgerichtet und enthält mindestens sizeof(TOKEN_USER) Bytes.
    let user = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
    let sid_ptr = user.User.Sid;
    // SAFETY: sid_ptr wird vor IsValidSid auf Null geprüft.
    if sid_ptr.is_null() || unsafe { IsValidSid(sid_ptr) } == 0 {
        return Err(io::Error::other(tr(
            "Ungültige Prozessbenutzer-SID",
            "Invalid SID for the process user",
        )));
    }
    // SID-Länge: 8 Byte Header + 4 * SubAuthorityCount.
    // SAFETY: IsValidSid garantiert eine gültige SID mit SubAuthorityCount an Byte 1.
    let sub_count = unsafe { *((sid_ptr as *const u8).add(1)) } as usize;
    let sid_len = 8 + sub_count * 4;
    // SAFETY: sid_ptr besitzt genau sid_len lesbare Bytes.
    let slice = unsafe { std::slice::from_raw_parts(sid_ptr as *const u8, sid_len) };
    Ok(SidBuf(slice.to_vec()))
}

pub(crate) fn current_user_sid_string() -> io::Result<String> {
    // current_user_sid liefert die bereits durch IsValidSid geprüfte Binärform.
    let SidBuf(bytes) = current_user_sid()?;
    let authority = bytes[2..8]
        .iter()
        .fold(0u64, |v, b| (v << 8) | u64::from(*b));
    let mut name = format!("S-{}-{authority}", bytes[0]);
    for part in bytes[8..].chunks_exact(4) {
        name.push_str(&format!(
            "-{}",
            u32::from_le_bytes(part.try_into().unwrap())
        ));
    }
    Ok(name)
}

fn is_privileged_system_or_admin_sid(sid_ptr: *mut core::ffi::c_void) -> bool {
    // SAFETY: sid_ptr wird vor IsValidSid auf Null geprüft.
    if sid_ptr.is_null() || unsafe { IsValidSid(sid_ptr) } == 0 {
        return false;
    }
    // SAFETY: IsValidSid garantiert eine gültige SID mit SubAuthorityCount an Byte 1
    // und einer Gesamtlänge von 8 + 4 * SubAuthorityCount Bytes.
    let bytes = unsafe {
        let sub_count = *((sid_ptr as *const u8).add(1)) as usize;
        std::slice::from_raw_parts(sid_ptr as *const u8, 8 + sub_count * 4)
    };
    // S-1-5-18 (NT AUTHORITY\SYSTEM): rev=1, count=1, auth=5, sub=[18]
    const SYSTEM_SID: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0];
    // S-1-5-32-544 (BUILTIN\Administrators): rev=1, count=2, auth=5, sub=[32, 544]
    const ADMINS_SID: [u8; 16] = [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x20, 0x02, 0, 0];
    // S-1-3-4 (OWNER RIGHTS / EIGENTÜMERRECHTE) und S-1-3-0 (CREATOR OWNER):
    // gewähren Rechte ausschließlich dem bereits geprüften Eigentümer (user_sid).
    const OWNER_RIGHTS_SID: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 3, 4, 0, 0, 0];
    const CREATOR_OWNER_SID: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0];
    bytes == SYSTEM_SID
        || bytes == ADMINS_SID
        || bytes == OWNER_RIGHTS_SID
        || bytes == CREATOR_OWNER_SID
}

fn handle_has_private_dacl(handle: &OwnedHandle, allow_non_owner_read: bool) -> io::Result<bool> {
    let user_sid = current_user_sid()?;
    let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    let mut owner_sid: *mut core::ffi::c_void = std::ptr::null_mut();
    let mut dacl: *mut ACL = std::ptr::null_mut();
    // SAFETY: GetSecurityInfo allokiert sd per LocalAlloc, das per Guard freigegeben wird.
    let err = unsafe {
        GetSecurityInfo(
            handle.as_raw_handle() as HANDLE,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner_sid,
            std::ptr::null_mut(),
            &mut dacl,
            std::ptr::null_mut(),
            &mut sd,
        )
    };
    if err != 0 {
        return Err(io::Error::from_raw_os_error(err as i32));
    }
    struct SdGuard(PSECURITY_DESCRIPTOR);
    impl Drop for SdGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: Zeiger wurde von einer Win32-API via LocalAlloc reserviert und wird einmalig freigegeben.
                unsafe { LocalFree(self.0) };
            }
        }
    }
    let _guard = SdGuard(sd);

    // Eigentümer muss der aktuelle Benutzer oder Administratoren (bei erhöhtem
    // Token wird der Owner automatisch auf BUILTIN\Administrators gesetzt) sein.
    let owner_ok = !owner_sid.is_null()
        // SAFETY: SID- und Token-Zeiger stammen aus geprüften Win32-Sicherheitsaufrufen und sind innerhalb ihrer gemeldeten Länge gültig.
        && (unsafe { EqualSid(owner_sid, user_sid.as_ptr()) } != 0
            || is_privileged_system_or_admin_sid(owner_sid));
    if !owner_ok {
        return Ok(false);
    }

    let mut dacl_present = 0i32;
    let mut dacl_defaulted = 0i32;
    let mut dacl_ptr: *mut ACL = std::ptr::null_mut();
    // SAFETY: Alle Zeiger, Handles und Pufferlängen sind für die Dauer des synchronen Win32-/NT-Aufrufs gültig.
    if unsafe {
        GetSecurityDescriptorDacl(sd, &mut dacl_present, &mut dacl_ptr, &mut dacl_defaulted)
    } == 0
    {
        return Ok(false);
    }
    // Eine NULL-DACL erlaubt jedem Vollzugriff -> niemals privat!
    if dacl_present == 0 || dacl_ptr.is_null() {
        return Ok(false);
    }

    // SAFETY: sd und dacl_ptr stammen aus einem erfolgreichen GetSecurityInfo-Aufruf und bleiben über SdGuard gültig.
    let ace_count = unsafe { (*dacl_ptr).AceCount };
    const WRITE_MASK: u32 = FILE_WRITE_DATA
        | FILE_WRITE_ATTRIBUTES
        | FILE_WRITE_EA
        | DELETE
        | WRITE_DAC
        | 0x0008_0000 // WRITE_OWNER
        | 0x0000_0004 // FILE_APPEND_DATA
        | 0x0000_0040 // FILE_DELETE_CHILD
        | 0x4000_0000 // GENERIC_WRITE
        | 0x1000_0000; // GENERIC_ALL

    const ACCESS_DENIED_ACE_TYPE: u8 = 1;
    const ACCESS_DENIED_OBJECT_ACE_TYPE: u8 = 6;
    const ACCESS_DENIED_CALLBACK_ACE_TYPE: u8 = 10;
    const ACCESS_DENIED_CALLBACK_OBJECT_ACE_TYPE: u8 = 12;

    for idx in 0..u32::from(ace_count) {
        let mut ace_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
        // SAFETY: sd und dacl_ptr stammen aus einem erfolgreichen GetSecurityInfo-Aufruf und bleiben über SdGuard gültig.
        if unsafe { GetAce(dacl_ptr, idx, &mut ace_ptr) } == 0 || ace_ptr.is_null() {
            return Ok(false);
        }
        // SAFETY: sd und dacl_ptr stammen aus einem erfolgreichen GetSecurityInfo-Aufruf und bleiben über SdGuard gültig.
        let header = unsafe { &*(ace_ptr as *const ACE_HEADER) };
        if matches!(
            header.AceType,
            ACCESS_DENIED_ACE_TYPE
                | ACCESS_DENIED_OBJECT_ACE_TYPE
                | ACCESS_DENIED_CALLBACK_ACE_TYPE
                | ACCESS_DENIED_CALLBACK_OBJECT_ACE_TYPE
        ) {
            // Verweigerungs-ACEs erweitern keine Rechte.
            continue;
        }
        if header.AceType != ACCESS_ALLOWED_ACE_TYPE {
            // Konservativ: unbekannte oder erweiterte Allow-/Callback-/Object-ACE-Typen
            // können fremde Rechte gewähren und gelten deshalb nicht als privat.
            return Ok(false);
        }
        // SAFETY: sd und dacl_ptr stammen aus einem erfolgreichen GetSecurityInfo-Aufruf und bleiben über SdGuard gültig.
        let allowed = unsafe { &*(ace_ptr as *const ACCESS_ALLOWED_ACE) };
        let ace_sid = (&allowed.SidStart as *const u32) as *mut core::ffi::c_void;
        // SAFETY: ace_sid zeigt auf das SidStart-Feld innerhalb der gültigen ACCESS_ALLOWED_ACE.
        let trusted = unsafe { EqualSid(ace_sid, user_sid.as_ptr()) } != 0
            || is_privileged_system_or_admin_sid(ace_sid);
        if trusted {
            continue;
        }
        if allow_non_owner_read {
            if allowed.Mask & WRITE_MASK != 0 {
                return Ok(false);
            }
        } else if allowed.Mask != 0 {
            return Ok(false);
        }
    }
    // Auch Owner-Feld und Control-Flags prüfen: für strikt private Bereiche
    // (`allow_non_owner_read == false`) muss die DACL vor Vererbung geschützt sein.
    let mut control: SECURITY_DESCRIPTOR_CONTROL = 0;
    let mut revision = 0u32;
    // SAFETY: sd und dacl_ptr stammen aus einem erfolgreichen GetSecurityInfo-Aufruf und bleiben über SdGuard gültig.
    if unsafe { GetSecurityDescriptorControl(sd, &mut control, &mut revision) } == 0 {
        return Ok(false);
    }
    if !allow_non_owner_read && (control & SE_DACL_PROTECTED == 0) {
        return Ok(false);
    }
    let mut owner_check: *mut core::ffi::c_void = std::ptr::null_mut();
    let mut owner_defaulted = 0i32;
    // SAFETY: sd und dacl_ptr stammen aus einem erfolgreichen GetSecurityInfo-Aufruf und bleiben über SdGuard gültig.
    if unsafe { GetSecurityDescriptorOwner(sd, &mut owner_check, &mut owner_defaulted) } == 0
        || owner_check.is_null()
    {
        return Ok(false);
    }
    Ok(true)
}

fn set_owner_only_dacl(handle: &OwnedHandle) -> io::Result<()> {
    let user_sid = current_user_sid()?;
    let ea = EXPLICIT_ACCESS_W {
        grfAccessPermissions: FILE_ALL_ACCESS,
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: std::ptr::null_mut(),
            MultipleTrusteeOperation: 0,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_USER,
            ptstrName: user_sid.as_ptr() as *mut u16,
        },
    };
    let mut new_dacl: *mut ACL = std::ptr::null_mut();
    // SAFETY: ea verweist auf die gültige user_sid; new_dacl wird per LocalFree freigegeben.
    let err = unsafe { SetEntriesInAclW(1, &ea, std::ptr::null(), &mut new_dacl) };
    if err != 0 {
        return Err(io::Error::from_raw_os_error(err as i32));
    }
    struct AclGuard(*mut ACL);
    impl Drop for AclGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: Zeiger wurde von einer Win32-API via LocalAlloc reserviert und wird einmalig freigegeben.
                unsafe { LocalFree(self.0.cast()) };
            }
        }
    }
    let _guard = AclGuard(new_dacl);
    // SAFETY: Alle Zeiger, Handles und Pufferlängen sind für die Dauer des synchronen Win32-/NT-Aufrufs gültig.
    let err = unsafe {
        SetSecurityInfo(
            handle.as_raw_handle() as HANDLE,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            new_dacl,
            std::ptr::null_mut(),
        )
    };
    if err != 0 {
        return Err(io::Error::from_raw_os_error(err as i32));
    }
    Ok(())
}

pub(crate) fn protect_private_directory(path: &Path) -> io::Result<()> {
    let dir = open_dir_with_access(
        None,
        path,
        FILE_LIST_DIRECTORY
            | FILE_TRAVERSE
            | FILE_READ_ATTRIBUTES
            | READ_CONTROL
            | WRITE_DAC
            | SYNCHRONIZE,
    )?;
    let mount = mount_identity_from_handle(&dir)?;
    if mount.mount_flags as u32 & FILE_PERSISTENT_ACLS == 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            tr(
                "Dateisystem unterstützt keine geschützten Windows-DACLs für private Verzeichnisse",
                "The file system does not support protected Windows DACLs for private directories",
            ),
        ));
    }
    set_owner_only_dacl(&dir)?;
    if !handle_has_private_dacl(&dir, false)? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            tr(
                "Privater Ordner konnte nicht mit geschützter Eigentümer-DACL gebunden werden",
                "Could not bind the private folder with a protected owner DACL",
            ),
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// RootHandle
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub(crate) struct RootHandle {
    path: PathBuf,
    directory: Arc<OwnedHandle>,
    pub(super) device: u64,
    pub(super) inode: u64,
    pub(super) inode_high: Option<u64>,
    pub(super) mount: LocalMountIdentity,
}

impl RootHandle {
    pub(crate) fn handle(&self) -> &OwnedHandle {
        &self.directory
    }

    pub(crate) fn create_private_subdir(&self, name: &OsStr) -> io::Result<()> {
        match nt_open_relative(
            self.directory.as_raw_handle() as HANDLE,
            name,
            FILE_LIST_DIRECTORY | FILE_TRAVERSE | READ_CONTROL | WRITE_DAC | SYNCHRONIZE,
            FILE_ATTRIBUTE_DIRECTORY,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            FILE_CREATE,
            FILE_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_FOR_BACKUP_INTENT,
        ) {
            Ok(created) => {
                if self.mount.mount_flags as u32 & FILE_PERSISTENT_ACLS != 0 {
                    set_owner_only_dacl(&created)?;
                }
                Ok(())
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            Err(error) => Err(error),
        }
    }

    pub(crate) fn open_private_file_excl(&self, name: &OsStr) -> io::Result<File> {
        let handle = nt_open_relative(
            self.directory.as_raw_handle() as HANDLE,
            name,
            FILE_GENERIC_READ | FILE_GENERIC_WRITE | WRITE_DAC | SYNCHRONIZE,
            0x80, // FILE_ATTRIBUTE_NORMAL
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            FILE_CREATE,
            FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT,
        )?;
        if self.mount.mount_flags as u32 & FILE_PERSISTENT_ACLS != 0 {
            set_owner_only_dacl(&handle)?;
        }
        Ok(File::from(handle))
    }

    pub(crate) fn open_or_create_private_lock_file(&self, name: &OsStr) -> io::Result<File> {
        let access = FILE_GENERIC_READ | FILE_GENERIC_WRITE | SYNCHRONIZE;
        let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
        let opts = FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT;
        let handle = match nt_open_relative(
            self.directory.as_raw_handle() as HANDLE,
            name,
            access,
            0x80,
            share,
            FILE_OPEN,
            opts,
        ) {
            Ok(handle) => handle,
            Err(error) if error.kind() == io::ErrorKind::NotFound => match nt_open_relative(
                self.directory.as_raw_handle() as HANDLE,
                name,
                access | WRITE_DAC,
                0x80,
                share,
                FILE_CREATE,
                opts,
            ) {
                Ok(handle) => {
                    if self.mount.mount_flags as u32 & FILE_PERSISTENT_ACLS != 0 {
                        set_owner_only_dacl(&handle)?;
                    }
                    handle
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => nt_open_relative(
                    self.directory.as_raw_handle() as HANDLE,
                    name,
                    access,
                    0x80,
                    share,
                    FILE_OPEN,
                    opts,
                )?,
                Err(error) => return Err(error),
            },
            Err(error) => return Err(error),
        };
        Ok(File::from(handle))
    }

    pub(crate) fn sync(&self) -> io::Result<()> {
        if !self.is_current()? {
            return Err(crate::real_mode::plan_drift(tr(
                "Gehaltener Ordner änderte seine Identität",
                "The identity of the open folder changed",
            )));
        }
        // Gemäß Produktentscheidung A2/D1 ehrlich melden: Windows bietet kein
        // unprivilegiertes fsync(dirfd) (`directory_flush = false`).
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            tr(
                "Windows unterstützt keinen unprivilegierten Verzeichnis-Flush",
                "Windows does not support flushing directories without elevated privileges",
            ),
        ))
    }

    pub(crate) fn clone_file(&self) -> io::Result<File> {
        Ok(File::from(dup_handle(&self.directory)?))
    }

    pub(crate) fn open_child_rdonly_nofollow(&self, name: &OsStr) -> io::Result<File> {
        let handle = nt_open_relative(
            self.directory.as_raw_handle() as HANDLE,
            name,
            FILE_READ_DATA | FILE_READ_ATTRIBUTES | STANDARD_RIGHTS_READ | SYNCHRONIZE,
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            FILE_OPEN,
            FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT,
        )?;
        let basic = query_basic_info(&handle)?;
        if basic.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr(
                    "Symlink/Reparse-Point beim Öffnen abgelehnt",
                    "Opening a symbolic link or reparse point was rejected",
                ),
            ));
        }
        Ok(File::from(handle))
    }

    pub(crate) fn open_child_review_nofollow(
        &self,
        name: &OsStr,
        archive: bool,
    ) -> io::Result<File> {
        validate_single_component(name)?;
        let handle = nt_open_relative(
            self.handle().as_raw_handle() as HANDLE,
            name,
            FILE_READ_DATA | FILE_READ_ATTRIBUTES | SYNCHRONIZE | if archive { DELETE } else { 0 },
            0,
            FILE_SHARE_READ,
            FILE_OPEN,
            FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT,
        )?;
        if query_basic_info(&handle)?.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr(
                    "Reparse-Point bei Prüfung abgelehnt",
                    "A reparse point is not allowed during review",
                ),
            ));
        }
        Ok(File::from(handle))
    }

    pub(crate) fn archive_reviewed_child(
        &self,
        name: &OsStr,
        file: File,
        archive: &OsStr,
    ) -> io::Result<()> {
        validate_single_component(archive)?;
        let visible = self.open_child_rdonly_nofollow(name)?;
        let expected = crate::os_io::file_handle_identity(&file)?;
        if !self.is_current()?
            || !expected.same_object(crate::os_io::file_handle_identity(&visible)?)
        {
            return Err(crate::real_mode::plan_drift(tr(
                "Geprüfte Datei wurde ausgetauscht",
                "The reviewed file was replaced",
            )));
        }
        rename_open_source(
            &file.into(),
            self.handle(),
            archive,
            LocalRenameMode::NoReplace,
        )
    }

    pub(crate) fn open_child_rdwr_nofollow(&self, name: &OsStr) -> io::Result<File> {
        let handle = nt_open_relative(
            self.directory.as_raw_handle() as HANDLE,
            name,
            FILE_GENERIC_READ | FILE_GENERIC_WRITE | SYNCHRONIZE,
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            FILE_OPEN,
            FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT,
        )?;
        let basic = query_basic_info(&handle)?;
        if basic.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr(
                    "Symlink/Reparse-Point beim Öffnen abgelehnt",
                    "Opening a symbolic link or reparse point was rejected",
                ),
            ));
        }
        Ok(File::from(handle))
    }

    pub(crate) fn open_child_append_private(&self, name: &OsStr) -> io::Result<File> {
        const FILE_APPEND_DATA: u32 = 0x0000_0004;
        const FILE_OPEN_IF: u32 = 0x0000_0003;
        let handle = nt_open_relative(
            self.directory.as_raw_handle() as HANDLE,
            name,
            FILE_APPEND_DATA | FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES | SYNCHRONIZE,
            0x80,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            FILE_OPEN_IF,
            FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT,
        )?;
        let basic = query_basic_info(&handle)?;
        if basic.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr(
                    "Symlink/Reparse-Point beim Anhängen abgelehnt",
                    "Appending to a symbolic link or reparse point was rejected",
                ),
            ));
        }
        Ok(File::from(handle))
    }

    pub(crate) fn open_child_write_trunc_private(&self, name: &OsStr) -> io::Result<File> {
        let handle = nt_open_relative(
            self.directory.as_raw_handle() as HANDLE,
            name,
            FILE_GENERIC_WRITE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            0x80,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            FILE_OVERWRITE_IF,
            FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT,
        )?;
        let basic = query_basic_info(&handle)?;
        if basic.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr(
                    "Symlink/Reparse-Point beim Schreiben abgelehnt",
                    "Writing to a symbolic link or reparse point was rejected",
                ),
            ));
        }
        Ok(File::from(handle))
    }

    pub(crate) fn live_path(&self) -> Option<PathBuf> {
        query_final_path(&self.directory, 0).map(PathBuf::from)
    }

    /// Prüfung und Löschung benutzen dasselbe Windows-Handle.
    pub(crate) fn unlink_child_version(
        &self,
        name: &OsStr,
        expected: &crate::local_read::FileVersion,
    ) -> io::Result<()> {
        let handle = open_child_for_delete(&self.directory, name, false)?;
        let file = File::from(handle.try_clone()?);
        if &crate::local_read::FileVersion::from_file(&file)? != expected {
            return Err(io::Error::other(tr(
                "Datei wurde ausgetauscht",
                "File was replaced",
            )));
        }
        delete_open_handle(&handle)
    }

    pub(crate) fn unlink_child(&self, name: &OsStr) -> io::Result<()> {
        let handle = open_child_for_delete(&self.directory, name, false)?;
        delete_open_handle(&handle)
    }

    pub(crate) fn rmdir_child(&self, name: &OsStr) -> io::Result<()> {
        let handle = open_child_for_delete(&self.directory, name, true)?;
        delete_open_handle(&handle)
    }

    pub(crate) fn rename_child_to(
        &self,
        from: &OsStr,
        dst: &RootHandle,
        to: &OsStr,
        noreplace: bool,
    ) -> io::Result<()> {
        let source = open_source_for_rename(&self.directory, from)?;
        let flags = if noreplace {
            FILE_RENAME_FLAG_POSIX_SEMANTICS
        } else {
            FILE_RENAME_FLAG_REPLACE_IF_EXISTS | FILE_RENAME_FLAG_POSIX_SEMANTICS
        };
        match nt_rename_or_link(
            &source,
            &dst.directory,
            to,
            FILE_RENAME_INFORMATION_EX,
            flags,
        ) {
            Ok(()) => Ok(()),
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::InvalidInput | io::ErrorKind::Unsupported
                ) =>
            {
                let fallback = if noreplace {
                    0
                } else {
                    FILE_RENAME_FLAG_REPLACE_IF_EXISTS
                };
                nt_rename_or_link(
                    &source,
                    &dst.directory,
                    to,
                    FILE_RENAME_INFORMATION_EX,
                    fallback,
                )
            }
            Err(err) => Err(err),
        }
    }

    fn has_native_permission_model(&self) -> io::Result<bool> {
        let current = mount_identity_from_handle(&self.directory)?;
        if current != self.mount {
            return Ok(false);
        }
        Ok(is_ntfs_local(&current, &self.path)
            && current.mount_flags as u32 & FILE_PERSISTENT_ACLS != 0)
    }

    pub(crate) fn has_exclusive_namespace(&self) -> io::Result<bool> {
        if !self.has_native_permission_model()? {
            return Ok(false);
        }
        handle_has_private_dacl(&self.directory, true)
    }

    pub(crate) fn is_private(&self) -> io::Result<bool> {
        if !self.has_native_permission_model()? {
            return Ok(false);
        }
        handle_has_private_dacl(&self.directory, false)
    }

    pub(crate) fn create_private_child(&self, path: &Path) -> io::Result<Self> {
        if !self.is_private()? {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                tr(
                    "Staging-Elternordner ist nicht privat",
                    "The staging parent folder is not private",
                ),
            ));
        }
        self.create_empty_child_and_privatize(path)
    }

    pub(crate) fn create_private_stage(&self, path: &Path) -> io::Result<Self> {
        if path.parent() != Some(self.path()) || !self.has_exclusive_namespace()? {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                tr("Arbeitsordner benötigt einen direkt gebundenen Elternordner ohne fremde Schreibrechte", "The working folder requires a directly bound parent folder protected from other users’ writes"),
            ));
        }
        self.create_empty_child_and_privatize(path)
    }

    fn create_empty_child_and_privatize(&self, path: &Path) -> io::Result<Self> {
        let (parent, name) = open_parent_from(Some(self), path)?;
        let created = nt_open_relative(
            parent.as_raw_handle() as HANDLE,
            &name,
            FILE_LIST_DIRECTORY
                | FILE_TRAVERSE
                | FILE_READ_ATTRIBUTES
                | READ_CONTROL
                | WRITE_DAC
                | SYNCHRONIZE,
            FILE_ATTRIBUTE_DIRECTORY,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            FILE_CREATE,
            FILE_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_FOR_BACKUP_INTENT,
        )?;
        let (created_id, _) = query_handle_identity(&created)?;
        let prepared = (|| -> io::Result<Self> {
            set_owner_only_dacl(&created)?;
            let child = Self::open_beneath(self, path)?;
            if child.device != created_id.device
                || child.inode != created_id.inode
                || child.inode_high != created_id.inode_high
                || child.mount != self.mount
            {
                return Err(io::Error::other(tr(
                    "Arbeitsordner wurde vor der Bindung ausgetauscht",
                    "The working folder was replaced before it could be bound",
                )));
            }
            if !child.is_private()? {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    tr(
                        "Staging konnte nicht privat gebunden werden",
                        "The staging area could not be privately bound",
                    ),
                ));
            }
            Ok(child)
        })();
        drop(created);
        prepared.map_err(|error| {
            let cleanup = (|| -> io::Result<()> {
                if !self.is_current()? || !self.has_exclusive_namespace()? {
                    return Err(io::Error::other(
                        tr("Elternordner der Anlage ist nicht mehr gebunden", "The parent folder for creation is no longer bound"),
                    ));
                }
                match open_child_for_delete(&parent, &name, true) {
                    Ok(handle) => {
                        let (current_id, _) = query_handle_identity(&handle)?;
                        if current_id.device == created_id.device
                            && current_id.inode == created_id.inode
                            && current_id.inode_high == created_id.inode_high
                        {
                            delete_open_handle(&handle)?;
                        } else {
                            return Err(io::Error::other(
                                tr("Identität des Arbeitsordners nicht belegt", "The working folder identity could not be verified"),
                            ));
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                    Err(err) => return Err(err),
                }
                Ok(())
            })();
            match cleanup {
                Ok(()) => error,
                Err(cleanup) => crate::error::with_recovery_context(
                    crate::coded_error(
                        io::ErrorKind::Other,
                        crate::ErrorCode::OutcomeUnclear,
                        if is_en() { format!(
                            "Could not set up the working folder: {error}. Cleanup failed: {cleanup}"
                        ) } else { format!(
                            "Arbeitsordner konnte nicht eingerichtet werden: {error}; Bereinigung fehlgeschlagen: {cleanup}"
                        ) },
                    ),
                    &[&error, &cleanup],
                    &[path],
                ),
            }
        })
    }

    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        let canonical = std::fs::canonicalize(path)?;
        Self::open_nofollow(&canonical)
    }

    pub(crate) fn open_nofollow(path: &Path) -> io::Result<Self> {
        let directory = open_dir_nofollow(path, false)?;
        let (identity, _) = query_handle_identity(&directory)?;
        let mount = mount_identity_from_handle(&directory)?;
        Ok(Self {
            path: path.to_path_buf(),
            directory: Arc::new(directory),
            device: identity.device,
            inode: identity.inode,
            inode_high: identity.inode_high,
            mount,
        })
    }

    pub(crate) fn open_beneath(root: &RootHandle, path: &Path) -> io::Result<Self> {
        let directory = open_dir_nofollow_from(Some(root), path, false)?;
        let (identity, _) = query_handle_identity(&directory)?;
        let mount = mount_identity_from_handle(&directory)?;
        Ok(Self {
            path: path.to_path_buf(),
            directory: Arc::new(directory),
            device: identity.device,
            inode: identity.inode,
            inode_high: identity.inode_high,
            mount,
        })
    }

    /// Öffnet einen Unterordner ab einer gehaltenen Wurzel ohne Reparse-Points und
    /// lehnt jeden Volume- oder Mountwechsel auf dem gesamten Weg ab.
    pub(crate) fn open_beneath_same_mount(root: &RootHandle, path: &Path) -> io::Result<Self> {
        let (mut current, parts) = start_dir_traversal(Some(root), path)?;
        let dir_access =
            FILE_LIST_DIRECTORY | FILE_TRAVERSE | FILE_READ_ATTRIBUTES | READ_CONTROL | SYNCHRONIZE;
        let dir_share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
        let dir_opts =
            FILE_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_FOR_BACKUP_INTENT;
        for part in parts {
            let next = nt_open_relative(
                current.as_raw_handle() as HANDLE,
                &part,
                dir_access,
                0,
                dir_share,
                FILE_OPEN,
                dir_opts,
            )?;
            let basic = query_basic_info(&next)?;
            if basic.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    tr(
                        "Symlink oder NTFS-Junction im Verzeichnispfad abgelehnt",
                        "A symbolic link or NTFS junction in the directory path was rejected",
                    ),
                ));
            }
            let (identity, _) = query_handle_identity(&next)?;
            let mount = mount_identity_from_handle(&next)?;
            if identity.device != root.device || mount != root.mount {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    tr(
                        "Volumewechsel innerhalb der gehaltenen Wurzel abgelehnt",
                        "A volume change within the open root was rejected",
                    ),
                ));
            }
            current = next;
        }
        let (identity, _) = query_handle_identity(&current)?;
        let mount = mount_identity_from_handle(&current)?;
        if identity.device != root.device || mount != root.mount {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr(
                    "Volumewechsel innerhalb der gehaltenen Wurzel abgelehnt",
                    "A volume change within the open root was rejected",
                ),
            ));
        }
        Ok(Self {
            path: strip_windows_verbatim_prefix(path),
            directory: Arc::new(current),
            device: identity.device,
            inode: identity.inode,
            inode_high: identity.inode_high,
            mount,
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn identity(&self) -> (u64, u64) {
        (self.device, self.inode)
    }

    pub(crate) fn bound_identity(&self) -> LocalRootIdentity {
        LocalRootIdentity {
            device: self.device,
            inode: self.inode,
            inode_high: self.inode_high,
            is_directory: true,
            mount: self.mount.clone(),
            display_path: self.path.clone(),
        }
    }

    pub(crate) fn current_mount_identity(&self) -> io::Result<LocalMountIdentity> {
        let current = mount_identity_from_handle(&self.directory)?;
        if current != self.mount {
            return Err(io::Error::other(tr(
                "Volume des gehaltenen Ordners änderte sich",
                "The volume of the open folder changed",
            )));
        }
        Ok(current)
    }

    fn matches_root_identity(&self, expected: &LocalRootIdentity) -> bool {
        expected.is_directory
            && self.device == expected.device
            && self.inode == expected.inode
            && self.inode_high == expected.inode_high
            && self.mount == expected.mount
    }

    pub(crate) fn is_current(&self) -> io::Result<bool> {
        let visible = open_dir_nofollow(&self.path, false)?;
        let (identity, _) = query_handle_identity(&visible)?;
        Ok(identity.device == self.device
            && identity.inode == self.inode
            && identity.inode_high == self.inode_high
            && mount_identity_from_handle(&visible)? == self.mount)
    }
}

// ---------------------------------------------------------------------------
// Handle-relatives Öffnen von Verzeichnissen und Eltern
// ---------------------------------------------------------------------------

fn open_dir_nofollow(path: &Path, create_missing: bool) -> io::Result<OwnedHandle> {
    open_dir_nofollow_from(None, path, create_missing)
}

fn open_dir_with_access(
    root: Option<&RootHandle>,
    path: &Path,
    final_access: u32,
) -> io::Result<OwnedHandle> {
    let (mut current, parts) = start_dir_traversal(root, path)?;
    if parts.is_empty() {
        // Re-open root with desired access if needed (for WRITE_DAC etc.).
        if final_access & WRITE_DAC != 0 {
            let verbatim = to_verbatim_root(path)?;
            let wide = encode_wide_nul(verbatim.as_os_str());
            // SAFETY: Alle Zeiger, Handles und Pufferlängen sind für die Dauer des synchronen Win32-/NT-Aufrufs gültig.
            let handle = unsafe {
                CreateFileW(
                    wide.as_ptr(),
                    final_access,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                    std::ptr::null_mut(),
                )
            };
            if handle.is_null() || handle == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: handle wurde erfolgreich geöffnet und ist weder null noch INVALID_HANDLE_VALUE.
            return Ok(unsafe { OwnedHandle::from_raw_handle(handle as _) });
        }
        return Ok(current);
    }
    let last_idx = parts.len() - 1;
    for (idx, part) in parts.iter().enumerate() {
        let access = if idx == last_idx {
            final_access
        } else {
            FILE_LIST_DIRECTORY | FILE_TRAVERSE | FILE_READ_ATTRIBUTES | READ_CONTROL | SYNCHRONIZE
        };
        let next = nt_open_relative(
            current.as_raw_handle() as HANDLE,
            part,
            access,
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            FILE_OPEN,
            FILE_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_FOR_BACKUP_INTENT,
        )?;
        let basic = query_basic_info(&next)?;
        if basic.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr(
                    "Symlink oder NTFS-Junction im Verzeichnispfad abgelehnt",
                    "A symbolic link or NTFS junction in the directory path was rejected",
                ),
            ));
        }
        current = next;
    }
    Ok(current)
}

fn start_dir_traversal(
    root: Option<&RootHandle>,
    path: &Path,
) -> io::Result<(OwnedHandle, Vec<OsString>)> {
    let clean_path = strip_windows_verbatim_prefix(path);
    if let Some(root) = root {
        let clean_root = strip_windows_verbatim_prefix(&root.path);
        let relative = clean_path
            .strip_prefix(&clean_root)
            .map_err(|_| invalid_path(path))?;
        let mut parts = Vec::new();
        for comp in relative.components() {
            match comp {
                Component::Normal(name) => {
                    validate_single_component(name)?;
                    parts.push(name.to_os_string());
                }
                Component::CurDir => {}
                _ => return Err(invalid_path(path)),
            }
        }
        Ok((dup_handle(&root.directory)?, parts))
    } else {
        let (prefix_root, parts) = split_absolute_path(&clean_path)?;
        let handle = open_root_prefix_dir(&prefix_root)?;
        Ok((handle, parts))
    }
}

fn open_dir_nofollow_from(
    root: Option<&RootHandle>,
    path: &Path,
    create_missing: bool,
) -> io::Result<OwnedHandle> {
    let (mut current, parts) = start_dir_traversal(root, path)?;
    let dir_access =
        FILE_LIST_DIRECTORY | FILE_TRAVERSE | FILE_READ_ATTRIBUTES | READ_CONTROL | SYNCHRONIZE;
    let dir_share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
    let dir_opts = FILE_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_FOR_BACKUP_INTENT;

    for part in parts {
        let next = match nt_open_relative(
            current.as_raw_handle() as HANDLE,
            &part,
            dir_access,
            0,
            dir_share,
            FILE_OPEN,
            dir_opts,
        ) {
            Ok(handle) => handle,
            Err(error) if create_missing && error.kind() == io::ErrorKind::NotFound => {
                if let Some(name) = part.to_str() {
                    validate_windows_file_name(name)?;
                }
                match nt_open_relative(
                    current.as_raw_handle() as HANDLE,
                    &part,
                    dir_access,
                    FILE_ATTRIBUTE_DIRECTORY,
                    dir_share,
                    FILE_CREATE,
                    dir_opts,
                ) {
                    Ok(handle) => handle,
                    Err(err) if err.kind() == io::ErrorKind::AlreadyExists => nt_open_relative(
                        current.as_raw_handle() as HANDLE,
                        &part,
                        dir_access,
                        0,
                        dir_share,
                        FILE_OPEN,
                        dir_opts,
                    )?,
                    Err(err) => return Err(err),
                }
            }
            Err(error) => return Err(error),
        };
        let basic = query_basic_info(&next)?;
        if basic.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr(
                    "Symlink oder NTFS-Junction im Verzeichnispfad abgelehnt",
                    "A symbolic link or NTFS junction in the directory path was rejected",
                ),
            ));
        }
        current = next;
    }
    Ok(current)
}

fn open_parent_from(root: Option<&RootHandle>, path: &Path) -> io::Result<(OwnedHandle, OsString)> {
    let clean = strip_windows_verbatim_prefix(path);
    let name = clean
        .file_name()
        .filter(|name| !name.is_empty())
        .ok_or_else(|| invalid_path(path))?;
    validate_single_component(name)?;
    let parent = clean.parent().ok_or_else(|| invalid_path(path))?;
    let dir = open_dir_nofollow_from(root, parent, false)?;
    Ok((dir, name.to_os_string()))
}

fn open_entry_nofollow_from(
    root: Option<&RootHandle>,
    path: &Path,
    desired_access: u32,
) -> io::Result<OwnedHandle> {
    let clean = strip_windows_verbatim_prefix(path);
    if let Some(held) = root {
        if clean == strip_windows_verbatim_prefix(&held.path) {
            return dup_handle(&held.directory);
        }
    }
    if clean.parent().is_none() {
        return open_root_prefix_dir(&clean);
    }
    let (parent, name) = open_parent_from(root, &clean)?;
    nt_open_relative(
        parent.as_raw_handle() as HANDLE,
        &name,
        desired_access,
        0,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        FILE_OPEN,
        FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_FOR_BACKUP_INTENT,
    )
}

// ---------------------------------------------------------------------------
// Stat & Verzeichnisauflistung (handle-relativ, ohne Reparse-Folgen)
// ---------------------------------------------------------------------------

fn entry_from_handle(name: String, handle: &OwnedHandle) -> io::Result<Entry> {
    let basic = query_basic_info(handle)?;
    let (identity, by_handle) = query_handle_identity(handle)?;
    let attrs = basic.FileAttributes;
    let is_reparse = attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0;
    let is_dir = !is_reparse && attrs & FILE_ATTRIBUTE_DIRECTORY != 0;
    let is_file = !is_reparse && !is_dir;
    let size = if is_file {
        (u64::from(by_handle.nFileSizeHigh) << 32) | u64::from(by_handle.nFileSizeLow)
    } else {
        0
    };
    let mtime = filetime_ticks_to_timestamp(basic.LastWriteTime).map(|ts| ts.seconds);
    let created = filetime_ticks_to_timestamp(basic.CreationTime).map(|ts| ts.seconds);
    let extension = entry_extension(&name, is_file);
    Ok(Entry {
        name,
        is_dir,
        is_file,
        is_symlink: is_reparse,
        size,
        mtime,
        created,
        owner: None,
        group: None,
        extension,
        mode: None,
        device: Some(identity.device),
        inode: Some(identity.inode),
        inode_high: identity.inode_high,
        hard_links: Some(identity.nlink),
    })
}

pub(crate) fn stat(path: &Path) -> io::Result<Entry> {
    stat_from(None, path)
}

pub(crate) fn stat_beneath(root: &RootHandle, path: &Path) -> io::Result<Entry> {
    stat_from(Some(root), path)
}

fn stat_from(root: Option<&RootHandle>, path: &Path) -> io::Result<Entry> {
    let clean = strip_windows_verbatim_prefix(path);
    let name = clean
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| clean.to_string_lossy().into_owned());
    let handle = open_entry_nofollow_from(root, &clean, FILE_READ_ATTRIBUTES | SYNCHRONIZE)?;
    entry_from_handle(name, &handle)
}

pub(crate) fn root_identity(path: &Path) -> io::Result<LocalRootIdentity> {
    root_identity_from(None, path)
}

pub(crate) fn root_identity_beneath(
    root: &RootHandle,
    path: &Path,
) -> io::Result<LocalRootIdentity> {
    root_identity_from(Some(root), path)
}

fn root_identity_from(root: Option<&RootHandle>, path: &Path) -> io::Result<LocalRootIdentity> {
    let handle = open_entry_nofollow_from(
        root,
        path,
        FILE_READ_ATTRIBUTES | READ_CONTROL | SYNCHRONIZE,
    )?;
    let basic = query_basic_info(&handle)?;
    let (identity, _) = query_handle_identity(&handle)?;
    let mount = mount_identity_from_handle(&handle)?;
    let is_directory = basic.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0
        && basic.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
    Ok(LocalRootIdentity {
        device: identity.device,
        inode: identity.inode,
        inode_high: identity.inode_high,
        is_directory,
        mount,
        display_path: path.to_path_buf(),
    })
}

fn reopen_dir_for_enum(dir: &OwnedHandle) -> io::Result<OwnedHandle> {
    // Ein leeres relatives UNICODE_STRING öffnet für genau dieselbe Verzeichnis-Inode
    // ein neues Kernel-FILE_OBJECT mit eigenem Enumerationscursor (ohne Pfadauflösung).
    let mut unicode = UNICODE_STRING {
        Length: 0,
        MaximumLength: 0,
        Buffer: std::ptr::null_mut(),
    };
    let mut attrs = ObjectAttributes {
        length: std::mem::size_of::<ObjectAttributes>() as u32,
        root_directory: dir.as_raw_handle() as HANDLE,
        object_name: &mut unicode,
        attributes: OBJ_CASE_INSENSITIVE,
        security_descriptor: std::ptr::null_mut(),
        security_quality_of_service: std::ptr::null_mut(),
    };
    let mut iosb = IoStatusBlock {
        status: 0,
        information: 0,
    };
    let mut out: HANDLE = std::ptr::null_mut();
    // SAFETY: Alle Zeiger verweisen auf gültige Stackvariablen und bleiben für
    // die Dauer des synchronen NtCreateFile-Aufrufs gültig.
    let status = unsafe {
        NtCreateFile(
            &mut out,
            FILE_LIST_DIRECTORY | SYNCHRONIZE,
            &mut attrs,
            &mut iosb,
            std::ptr::null_mut(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            FILE_OPEN,
            FILE_DIRECTORY_FILE
                | FILE_SYNCHRONOUS_IO_NONALERT
                | FILE_OPEN_FOR_BACKUP_INTENT
                | FILE_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
            0,
        )
    };
    if status < 0 {
        return Err(ntstatus_to_io_error(
            status,
            tr(
                "NtCreateFile für Verzeichnisauflistung fehlgeschlagen",
                "NtCreateFile failed while listing the directory",
            ),
        ));
    }
    if out.is_null() || out == INVALID_HANDLE_VALUE {
        return Err(io::Error::other(tr(
            "NtCreateFile lieferte ungültiges Handle",
            "NtCreateFile returned an invalid handle",
        )));
    }
    // SAFETY: out ist ein gültiges, neu geöffnetes Kernel-Handle.
    Ok(unsafe { OwnedHandle::from_raw_handle(out as _) })
}

fn enumerate_dir_handle(dir: &OwnedHandle) -> io::Result<Vec<(OsString, bool)>> {
    enumerate_dir_handle_checked(dir, None, usize::MAX)
}

fn enumerate_dir_handle_checked(
    dir: &OwnedHandle,
    cancel: Option<&crate::Cancel>,
    limit: usize,
) -> io::Result<Vec<(OsString, bool)>> {
    let fresh_enum = reopen_dir_for_enum(dir)?;
    let mut names = Vec::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut use_extd = true;
    let mut first = true;
    loop {
        check_listing_cancel(cancel)?;
        let info_class = match (use_extd, first) {
            (true, true) => FileIdExtdDirectoryRestartInfo,
            (true, false) => FileIdExtdDirectoryInfo,
            (false, true) => FileIdBothDirectoryRestartInfo,
            (false, false) => FileIdBothDirectoryInfo,
        };
        // SAFETY: buf ist gültig und 8-Byte-aligned (Vec<u8> auf 64-Bit-Allocator ist >= 8-Byte-aligned;
        // wir kopieren Felder per read_unaligned, um jede Alignment-Annahme auszuschließen).
        let ok = unsafe {
            GetFileInformationByHandleEx(
                fresh_enum.as_raw_handle() as HANDLE,
                info_class,
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
            )
        };
        if ok == 0 {
            // SAFETY: GetLastError hat keine Vorbedingungen.
            let err = unsafe { GetLastError() };
            if err == ERROR_NO_MORE_FILES || err == ERROR_HANDLE_EOF {
                break;
            }
            if use_extd && (err == ERROR_INVALID_PARAMETER || err == 50/* ERROR_NOT_SUPPORTED */) {
                use_extd = false;
                first = true;
                continue;
            }
            return Err(io::Error::from_raw_os_error(err as i32));
        }
        first = false;
        let mut offset = 0usize;
        loop {
            let header_size = if use_extd {
                std::mem::size_of::<FILE_ID_EXTD_DIR_INFO>()
            } else {
                std::mem::size_of::<FILE_ID_BOTH_DIR_INFO>()
            };
            if offset
                .checked_add(header_size)
                .is_none_or(|end| end > buf.len())
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    tr(
                        "Unvollständiger Verzeichniseintrag im Windows-Listingpuffer",
                        "Incomplete directory entry in the Windows listing buffer",
                    ),
                ));
            }
            let (next_offset, name_len_bytes, name_offset) = if use_extd {
                // SAFETY: offset + size_of::<FILE_ID_EXTD_DIR_INFO>() <= buf.len() wurde geprüft.
                let ptr = unsafe { buf.as_ptr().add(offset) as *const FILE_ID_EXTD_DIR_INFO };
                // SAFETY: ptr liegt vollständig innerhalb von buf; read_unaligned umgeht Alignment.
                let entry = unsafe { ptr.read_unaligned() };
                (
                    entry.NextEntryOffset as usize,
                    entry.FileNameLength as usize,
                    std::mem::offset_of!(FILE_ID_EXTD_DIR_INFO, FileName),
                )
            } else {
                // SAFETY: offset + size_of::<FILE_ID_BOTH_DIR_INFO>() <= buf.len() wurde geprüft.
                let ptr = unsafe { buf.as_ptr().add(offset) as *const FILE_ID_BOTH_DIR_INFO };
                // SAFETY: ptr liegt vollständig innerhalb von buf; read_unaligned umgeht Alignment.
                let entry = unsafe { ptr.read_unaligned() };
                (
                    entry.NextEntryOffset as usize,
                    entry.FileNameLength as usize,
                    std::mem::offset_of!(FILE_ID_BOTH_DIR_INFO, FileName),
                )
            };
            if name_len_bytes % 2 != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    tr(
                        "Ungerade UTF-16-Namenslänge im Windows-Verzeichnislisting",
                        "Odd UTF-16 name length in the Windows directory listing",
                    ),
                ));
            }
            let start = offset.checked_add(name_offset).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    tr(
                        "Überlauf im Listing-Namensoffset",
                        "Name offset overflow in the listing",
                    ),
                )
            })?;
            let end = start.checked_add(name_len_bytes).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    tr(
                        "Überlauf in der Listing-Namenslänge",
                        "Name length overflow in the listing",
                    ),
                )
            })?;
            if end > buf.len() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    tr(
                        "Dateiname überschreitet Windows-Listingpuffer",
                        "File name extends beyond the Windows listing buffer",
                    ),
                ));
            }
            let unit_count = name_len_bytes / 2;
            let mut wide = Vec::with_capacity(unit_count);
            for i in 0..unit_count {
                let lo = buf[start + i * 2];
                let hi = buf[start + i * 2 + 1];
                wide.push(u16::from_le_bytes([lo, hi]));
            }
            if wide != [b'.' as u16] && wide != [b'.' as u16, b'.' as u16] {
                let os_name = OsString::from_wide(&wide);
                let safe_utf8 = String::from_utf16(&wide).is_ok();
                names.push((os_name, safe_utf8));
                if names.len() == limit {
                    return Ok(names);
                }
            }
            if next_offset == 0 {
                break;
            }
            if next_offset < name_offset.saturating_add(name_len_bytes) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    tr(
                        "Ungültiger Folgeoffset im Windows-Verzeichnislisting",
                        "Invalid next entry offset in the Windows directory listing",
                    ),
                ));
            }
            offset = offset.checked_add(next_offset).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    tr(
                        "Überlauf im Listing-Folgeoffset",
                        "Next entry offset overflow in the listing",
                    ),
                )
            })?;
            if offset >= buf.len() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    tr(
                        "Folgeoffset überschreitet Windows-Listingpuffer",
                        "Next entry offset extends beyond the Windows listing buffer",
                    ),
                ));
            }
        }
    }
    Ok(names)
}

fn list_entries_from(root: Option<&RootHandle>, path: &Path) -> io::Result<Vec<ProofListEntry>> {
    list_entries_checked(root, path, None, usize::MAX)
}

fn check_listing_cancel(cancel: Option<&crate::Cancel>) -> io::Result<()> {
    if cancel.is_some_and(crate::Cancel::is_cancelled) {
        return Err(crate::coded_error(
            io::ErrorKind::Interrupted,
            crate::ErrorCode::Interrupted,
            tr(
                "Verzeichnisauflistung abgebrochen",
                "Directory listing canceled",
            ),
        ));
    }
    Ok(())
}

fn list_entries_checked(
    root: Option<&RootHandle>,
    path: &Path,
    cancel: Option<&crate::Cancel>,
    limit: usize,
) -> io::Result<Vec<ProofListEntry>> {
    // Frisches Verzeichnishandle öffnen, damit der interne Enumerationscursor bei 0 beginnt.
    let dir = open_dir_nofollow_from(root, path, false)?;
    let items = enumerate_dir_handle_checked(&dir, cancel, limit)?;
    let mut entries = Vec::with_capacity(items.len());
    for (os_name, safe_utf8) in items {
        check_listing_cancel(cancel)?;
        let raw_name = if let Some(s) = os_name.to_str() {
            s.as_bytes().to_vec()
        } else {
            let mut raw = Vec::new();
            for unit in os_name.encode_wide() {
                raw.extend_from_slice(&unit.to_le_bytes());
            }
            raw
        };
        let display_name = os_name.to_string_lossy().into_owned();
        let child_handle = nt_open_relative(
            dir.as_raw_handle() as HANDLE,
            &os_name,
            FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            FILE_OPEN,
            FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_FOR_BACKUP_INTENT,
        )?;
        let entry = entry_from_handle(display_name, &child_handle)?;
        entries.push(ProofListEntry {
            raw_name,
            safely_decoded: safe_utf8,
            entry,
            provider_token: None,
        });
    }
    entries.sort_by(|a, b| a.entry.name.cmp(&b.entry.name));
    Ok(entries)
}

pub(crate) fn list(path: &Path) -> io::Result<Vec<Entry>> {
    Ok(list_entries_from(None, path)?
        .into_iter()
        .map(|item| item.entry)
        .collect())
}

pub(crate) fn list_beneath(root: &RootHandle, path: &Path) -> io::Result<Vec<Entry>> {
    Ok(list_entries_from(Some(root), path)?
        .into_iter()
        .map(|item| item.entry)
        .collect())
}

pub(crate) fn list_complete(path: &Path) -> io::Result<Vec<ProofListEntry>> {
    list_entries_from(None, path)
}

pub(crate) fn list_complete_beneath(
    root: &RootHandle,
    path: &Path,
) -> io::Result<Vec<ProofListEntry>> {
    list_entries_from(Some(root), path)
}

pub(crate) fn list_display(
    root: Option<&RootHandle>,
    path: &Path,
) -> io::Result<Vec<crate::vfs::DirectoryDisplayEntry>> {
    let dir = open_dir_nofollow_from(root, path, false)?;
    let items = enumerate_dir_handle(&dir)?;
    let mut entries = Vec::with_capacity(items.len());
    for (os_name, safe_utf8) in items {
        let display_name = os_name.to_string_lossy().into_owned();
        let child_handle = nt_open_relative(
            dir.as_raw_handle() as HANDLE,
            &os_name,
            FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            FILE_OPEN,
            FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_FOR_BACKUP_INTENT,
        )?;
        let basic = query_basic_info(&child_handle)?;
        let is_hidden =
            (basic.FileAttributes & FILE_ATTRIBUTE_HIDDEN != 0) || display_name.starts_with('.');
        let entry = entry_from_handle(display_name, &child_handle)?;
        entries.push(crate::vfs::DirectoryDisplayEntry {
            entry,
            safely_decoded: safe_utf8,
            is_hidden,
        });
    }
    entries.sort_by(|a, b| a.entry.name.cmp(&b.entry.name));
    Ok(entries)
}

pub(crate) fn list_upload_beneath(
    root: &RootHandle,
    path: &Path,
    cancel: &crate::Cancel,
) -> io::Result<Vec<ProofListEntry>> {
    if cancel.is_cancelled() {
        return Err(crate::coded_error(
            io::ErrorKind::Interrupted,
            crate::ErrorCode::Interrupted,
            tr(
                "Verzeichnisauflistung abgebrochen",
                "Directory listing canceled",
            ),
        ));
    }
    list_complete_beneath(root, path)
}

pub(crate) fn list_analysis_entries(
    root: &RootHandle,
    path: &Path,
    cancel: &crate::Cancel,
    limit: usize,
) -> io::Result<Vec<ProofListEntry>> {
    list_entries_checked(Some(root), path, Some(cancel), limit)
}

pub(crate) fn observed_entry_is_hidden(
    root: Option<&RootHandle>,
    path: &Path,
    expected: &Entry,
) -> io::Result<bool> {
    let handle = open_entry_nofollow_from(root, path, FILE_READ_ATTRIBUTES | SYNCHRONIZE)?;
    let (id, _) = query_handle_identity(&handle)?;
    if !id.matches_entry(expected) {
        return Err(crate::real_mode::plan_drift(tr(
            "Eintrag änderte sich vor der Sichtbarkeitsprüfung",
            "The item changed before visibility could be checked",
        )));
    }
    let basic = query_basic_info(&handle)?;
    Ok((basic.FileAttributes & FILE_ATTRIBUTE_HIDDEN != 0) || expected.name.starts_with('.'))
}

pub(crate) fn read_visibility_beneath(
    root: &RootHandle,
    path: &Path,
    expected: &Entry,
) -> io::Result<crate::file_properties::VisibilityState> {
    let handle = open_entry_nofollow_from(Some(root), path, FILE_READ_ATTRIBUTES | SYNCHRONIZE)?;
    let (id, _) = query_handle_identity(&handle)?;
    if !id.matches_entry(expected) {
        return Err(crate::real_mode::plan_drift(tr(
            "Eintrag änderte sich vor dem Lesen der Sichtbarkeit",
            "The item changed before its visibility could be read",
        )));
    }
    let basic = query_basic_info(&handle)?;
    Ok(crate::file_properties::VisibilityState {
        marked: basic.FileAttributes & FILE_ATTRIBUTE_HIDDEN != 0,
        by_name: expected.name.starts_with('.'),
    })
}

pub(crate) fn edit_visibility_beneath(
    root: &RootHandle,
    path: &Path,
    expected: &Entry,
    hidden: bool,
    cancel: &crate::Cancel,
) -> io::Result<(crate::file_properties::VisibilityState, bool)> {
    if cancel.is_cancelled() {
        return Err(crate::coded_error(
            io::ErrorKind::Interrupted,
            crate::ErrorCode::Interrupted,
            tr(
                "Sichtbarkeitsänderung abgebrochen",
                "Visibility change canceled",
            ),
        ));
    }
    let handle = open_entry_nofollow_from(
        Some(root),
        path,
        FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES | SYNCHRONIZE,
    )?;
    let (id, _) = query_handle_identity(&handle)?;
    if !id.matches_entry(expected) {
        return Err(crate::real_mode::plan_drift(tr(
            "Eintrag änderte sich vor dem Ändern der Sichtbarkeit",
            "The item changed before its visibility could be changed",
        )));
    }
    let mut basic = query_basic_info(&handle)?;
    let was_hidden = basic.FileAttributes & FILE_ATTRIBUTE_HIDDEN != 0;
    if was_hidden == hidden {
        return Ok((
            crate::file_properties::VisibilityState {
                marked: was_hidden,
                by_name: expected.name.starts_with('.'),
            },
            false,
        ));
    }
    let new_attrs = if hidden {
        basic.FileAttributes | FILE_ATTRIBUTE_HIDDEN
    } else {
        let cleared = basic.FileAttributes & !FILE_ATTRIBUTE_HIDDEN;
        if cleared == 0 {
            0x80 // FILE_ATTRIBUTE_NORMAL
        } else {
            cleared
        }
    };
    basic = FILE_BASIC_INFO {
        CreationTime: 0,
        LastAccessTime: 0,
        LastWriteTime: 0,
        ChangeTime: 0,
        FileAttributes: new_attrs,
    };
    // SAFETY: Alle Zeiger, Handles und Pufferlängen sind für die Dauer des synchronen Win32-/NT-Aufrufs gültig.
    let ok = unsafe {
        SetFileInformationByHandle(
            handle.as_raw_handle() as HANDLE,
            FileBasicInfo,
            (&basic as *const FILE_BASIC_INFO).cast(),
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let after = query_basic_info(&handle)?;
    let now_hidden = after.FileAttributes & FILE_ATTRIBUTE_HIDDEN != 0;
    Ok((
        crate::file_properties::VisibilityState {
            marked: now_hidden,
            by_name: expected.name.starts_with('.'),
        },
        now_hidden != was_hidden,
    ))
}

// ---------------------------------------------------------------------------
// Metadaten-Manifest, Sparse-Extents, Named Streams (ADS), Windows DACL
// ---------------------------------------------------------------------------

fn query_sparse_extents(handle: &OwnedHandle, file_size: u64) -> io::Result<Vec<DataExtent>> {
    if file_size == 0 {
        return Ok(Vec::new());
    }
    let query = FILE_ALLOCATED_RANGE_BUFFER {
        FileOffset: 0,
        Length: i64::try_from(file_size).unwrap_or(i64::MAX),
    };
    let mut out = vec![
        FILE_ALLOCATED_RANGE_BUFFER {
            FileOffset: 0,
            Length: 0,
        };
        256
    ];
    let mut extents = Vec::new();
    let mut current_offset = 0i64;
    let total_len = query.Length;
    while current_offset < total_len {
        let range_in = FILE_ALLOCATED_RANGE_BUFFER {
            FileOffset: current_offset,
            Length: total_len - current_offset,
        };
        let mut returned = 0u32;
        // SAFETY: Eingabe- und Ausgabepuffer sind gültig.
        let ok = unsafe {
            DeviceIoControl(
                handle.as_raw_handle() as HANDLE,
                FSCTL_QUERY_ALLOCATED_RANGES,
                (&range_in as *const FILE_ALLOCATED_RANGE_BUFFER).cast(),
                std::mem::size_of::<FILE_ALLOCATED_RANGE_BUFFER>() as u32,
                out.as_mut_ptr().cast(),
                (out.len() * std::mem::size_of::<FILE_ALLOCATED_RANGE_BUFFER>()) as u32,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        let err = if ok == 0 {
            // SAFETY: GetLastError liest den thread-lokalen Win32-Fehlercode ohne Vorbedingungen.
            unsafe { GetLastError() }
        } else {
            0
        };
        if ok == 0 && err != ERROR_MORE_DATA {
            return Err(io::Error::from_raw_os_error(err as i32));
        }
        let count = (returned as usize) / std::mem::size_of::<FILE_ALLOCATED_RANGE_BUFFER>();
        for item in &out[..count] {
            if item.Length > 0 && item.FileOffset >= 0 {
                extents.push(DataExtent {
                    offset: item.FileOffset as u64,
                    length: item.Length as u64,
                });
                current_offset = item.FileOffset.saturating_add(item.Length);
            }
        }
        if ok != 0 || count == 0 {
            break;
        }
    }
    Ok(extents)
}

fn open_ads_relative(
    base_handle: &OwnedHandle,
    stream_name: &str,
    create: bool,
) -> io::Result<OwnedHandle> {
    // NTFS öffnet benannte Datenströme (`:name:$DATA`) handle-relativ direkt auf dem
    // bereits geöffneten Basis-Handle — ohne Pfadauflösung und ohne Elterntausch-TOCTOU.
    let mut wide: Vec<u16> = stream_name.encode_utf16().collect();
    if wide.is_empty() || wide.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Ungültiger NTFS-Datenstromname",
                "Invalid NTFS data stream name",
            ),
        ));
    }
    let byte_len = wide
        .len()
        .checked_mul(2)
        .and_then(|n| u16::try_from(n).ok())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                tr("Datenstromname ist zu lang", "Data stream name is too long"),
            )
        })?;
    let mut unicode = UNICODE_STRING {
        Length: byte_len,
        MaximumLength: byte_len,
        Buffer: wide.as_mut_ptr(),
    };
    let mut attrs = ObjectAttributes {
        length: std::mem::size_of::<ObjectAttributes>() as u32,
        root_directory: base_handle.as_raw_handle() as HANDLE,
        object_name: &mut unicode,
        attributes: OBJ_CASE_INSENSITIVE,
        security_descriptor: std::ptr::null_mut(),
        security_quality_of_service: std::ptr::null_mut(),
    };
    let mut iosb = IoStatusBlock {
        status: 0,
        information: 0,
    };
    let mut out: HANDLE = std::ptr::null_mut();
    // SAFETY: Alle Zeiger verweisen auf gültige Stackvariablen und wide bleibt bis nach NtCreateFile gültig.
    let status = unsafe {
        NtCreateFile(
            &mut out,
            if create {
                FILE_GENERIC_WRITE | FILE_READ_ATTRIBUTES
            } else {
                FILE_READ_DATA | FILE_READ_ATTRIBUTES | SYNCHRONIZE
            },
            &mut attrs,
            &mut iosb,
            std::ptr::null_mut(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            if create { FILE_CREATE } else { FILE_OPEN },
            FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_FOR_BACKUP_INTENT | FILE_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
            0,
        )
    };
    if status < 0 {
        return Err(ntstatus_to_io_error(
            status,
            tr(
                "Handle-relatives Öffnen des NTFS-Datenstroms fehlgeschlagen",
                "Could not open the NTFS data stream relative to the handle",
            ),
        ));
    }
    if out.is_null() || out == INVALID_HANDLE_VALUE {
        return Err(io::Error::other(tr(
            "NtCreateFile lieferte ungültiges ADS-Handle",
            "NtCreateFile returned an invalid alternate data stream handle",
        )));
    }
    // SAFETY: out ist ein gültiges, neu geöffnetes Kernel-Handle.
    Ok(unsafe { OwnedHandle::from_raw_handle(out as _) })
}

/// Die Aufzählung muss dasselbe Objekt betreffen wie der Inhaltsbeleg.
/// Ein erneutes Öffnen des Pfads könnte beim Namenswechsel eine leere Liste liefern.
fn stream_names(base: &OwnedHandle) -> io::Result<Vec<String>> {
    let mut buffer = vec![0u64; 512];
    loop {
        let bytes = std::mem::size_of_val(buffer.as_slice());
        // FileStreamInfo kann bei einer leeren Liste auch mit Erfolg und
        // ERROR_HANDLE_EOF zurückkehren. Keinen früheren Fehler übernehmen.
        // SAFETY: SetLastError betrifft nur den aktuellen Thread.
        unsafe { windows_sys::Win32::Foundation::SetLastError(0) };
        // SAFETY: Der Puffer ist für FILE_STREAM_INFO ausgerichtet und besitzt bytes Bytes.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                base.as_raw_handle() as HANDLE,
                FileStreamInfo,
                buffer.as_mut_ptr().cast(),
                bytes as u32,
            )
        };
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(ERROR_HANDLE_EOF as i32) {
            return Ok(Vec::new());
        }
        if ok != 0 {
            break;
        }
        if !matches!(err.raw_os_error(), Some(234 | 122)) || bytes >= 16 * 1024 * 1024 {
            return Err(err);
        }
        buffer.resize(buffer.len() * 2, 0);
    }
    // SAFETY: Der initialisierte u64-Puffer bleibt während des Lesens unverändert.
    let mut data =
        unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), buffer.len() * 8) };
    let invalid = || io::Error::other(tr("Ungültige NTFS-Stromliste", "Invalid NTFS stream list"));
    let mut names = Vec::new();
    loop {
        let header = data.get(..24).ok_or_else(invalid)?;
        let next = u32::from_le_bytes(header[..4].try_into().unwrap()) as usize;
        let len = u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize;
        if !len.is_multiple_of(2) || (next != 0 && next < 24 + len) {
            return Err(invalid());
        }
        let units: Vec<_> = data
            .get(24..24 + len)
            .ok_or_else(invalid)?
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        let name = String::from_utf16(&units).map_err(|_| invalid())?;
        if name != "::$DATA" {
            let clean = name
                .strip_prefix(':')
                .and_then(|n| n.strip_suffix(":$DATA"))
                .ok_or_else(invalid)?;
            crate::metadata::validate_named_stream_name(clean.as_bytes())?;
            names.push(clean.to_owned());
        }
        if next == 0 {
            break;
        }
        data = data.get(next..).ok_or_else(invalid)?;
    }
    names.sort();
    Ok(names)
}

fn stream_file(
    base: &OwnedHandle,
    expected: &HandleIdentity,
    name: &str,
    create: bool,
) -> io::Result<File> {
    crate::metadata::validate_named_stream_name(name.as_bytes())?;
    let stream = open_ads_relative(base, &format!(":{name}:$DATA"), create)?;
    let (id, _) = query_handle_identity(&stream)?;
    if (id.device, id.inode, id.inode_high)
        != (expected.device, expected.inode, expected.inode_high)
    {
        return Err(io::Error::other(tr(
            "NTFS-Strom gehört zu einer anderen Datei",
            "NTFS stream belongs to a different file",
        )));
    }
    Ok(File::from(stream))
}

fn read_named_stream_summaries(
    base: &OwnedHandle,
    id: &HandleIdentity,
    cancel: &crate::Cancel,
) -> io::Result<Vec<NamedBlobSummary>> {
    let mut streams = Vec::new();
    for name in stream_names(base)? {
        let mut file = stream_file(base, id, &name, false)?;
        let copy =
            crate::atomic_file::copy_stream(&mut file, &mut io::sink(), cancel, &mut |_| {})?;
        if !copy.complete {
            return Err(io::ErrorKind::Interrupted.into());
        }
        streams.push(NamedBlobSummary {
            name: name.into_bytes(),
            value: BlobSummary {
                size: copy.bytes,
                digest: *copy.hash.as_bytes(),
            },
        });
    }
    Ok(streams)
}

#[cfg(test)]
#[test]
fn reads_named_stream_with_extended_attribute_reads_denied() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap().join("metadata");
    std::fs::write(&path, b"file").unwrap();
    std::fs::write(path.with_file_name("metadata:info"), b"stream").unwrap();
    let deny = format!("*{}:(REA)", current_user_sid_string().unwrap());
    let acl = std::process::Command::new("icacls.exe")
        .arg(&path)
        .arg("/deny")
        .arg(deny)
        .output()
        .unwrap();
    assert!(
        acl.status.success(),
        "icacls: {}",
        String::from_utf8_lossy(&acl.stderr)
    );
    let entry = stat(&path).unwrap();
    let (base, id) = stream_base(None, &path, &entry).unwrap();
    let streams = read_named_stream_summaries(&base, &id, &crate::Cancel::new()).unwrap();
    assert_eq!(streams.len(), 1);
    assert_eq!(streams[0].name, b"info");
    assert_eq!(streams[0].value.size, 6);
}

fn stream_base(
    root: Option<&RootHandle>,
    path: &Path,
    entry: &Entry,
) -> io::Result<(OwnedHandle, HandleIdentity)> {
    let base = open_entry_nofollow_from(root, path, FILE_READ_ATTRIBUTES | SYNCHRONIZE)?;
    let (id, _) = query_handle_identity(&base)?;
    if !id.matches_entry(entry)
        || query_basic_info(&base)?.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
    {
        return Err(io::Error::other(tr(
            "Basis des NTFS-Stroms geändert",
            "NTFS stream base changed",
        )));
    }
    Ok((base, id))
}

pub(crate) fn copy_streams(
    root: Option<&RootHandle>,
    path: &Path,
    entry: &Entry,
    cancel: &crate::Cancel,
) -> io::Result<Vec<NamedBlobSummary>> {
    let (base, id) = stream_base(root, path, entry)?;
    if mount_identity_from_handle(&base)?.mount_flags as u32 & FILE_NAMED_STREAMS == 0 {
        return Ok(Vec::new());
    }
    read_named_stream_summaries(&base, &id, cancel)
}

pub(crate) fn open_copy_stream(
    root: Option<&RootHandle>,
    path: &Path,
    entry: &Entry,
    name: &[u8],
    create: bool,
) -> io::Result<File> {
    let (base, id) = stream_base(root, path, entry)?;
    let name = std::str::from_utf8(name).map_err(io::Error::other)?;
    stream_file(&base, &id, name, create)
}

pub(crate) fn metadata_manifest(path: &Path) -> io::Result<MetadataManifest> {
    metadata_manifest_from(None, path)
}

pub(crate) fn metadata_manifest_beneath(
    root: &RootHandle,
    path: &Path,
) -> io::Result<MetadataManifest> {
    metadata_manifest_from(Some(root), path)
}

fn metadata_manifest_from(root: Option<&RootHandle>, path: &Path) -> io::Result<MetadataManifest> {
    // FILE_READ_DATA wird für FSCTL_QUERY_ALLOCATED_RANGES (Sparse-Extents) benötigt;
    // bei fehlendem Leserecht auf Ordnern/geschützten Objekten auf Attribut+ACL zurückfallen.
    let handle = match open_entry_nofollow_from(
        root,
        path,
        FILE_READ_DATA | FILE_READ_ATTRIBUTES | READ_CONTROL | SYNCHRONIZE,
    ) {
        Ok(h) => h,
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => open_entry_nofollow_from(
            root,
            path,
            FILE_READ_ATTRIBUTES | READ_CONTROL | SYNCHRONIZE,
        )?,
        Err(err) => return Err(err),
    };
    let basic = query_basic_info(&handle)?;
    let (identity, by_handle) = query_handle_identity(&handle)?;
    let mount = mount_identity_from_handle(&handle)?;
    let flags = mount.mount_flags as u32;
    let is_reparse = basic.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0;
    let is_dir = !is_reparse && basic.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
    let is_file = !is_reparse && !is_dir;
    let file_size = if is_file {
        (u64::from(by_handle.nFileSizeHigh) << 32) | u64::from(by_handle.nFileSizeLow)
    } else {
        0
    };
    let acl = if flags & FILE_PERSISTENT_ACLS != 0 {
        crate::acl::read_handle(&handle)?
    } else {
        None
    };
    let sparse_extents = if is_file && basic.FileAttributes & FILE_ATTRIBUTE_SPARSE_FILE != 0 {
        Some(query_sparse_extents(&handle, file_size)?)
    } else {
        None
    };
    let named_streams = if !is_reparse && flags & FILE_NAMED_STREAMS != 0 {
        Some(read_named_stream_summaries(
            &handle,
            &identity,
            &crate::Cancel::new(),
        )?)
    } else {
        None
    };
    let manifest = MetadataManifest::new(None, 0, acl, Vec::new(), None, sparse_extents, None)?
        .with_named_streams(named_streams)?
        .with_reported_hard_links(if is_file {
            u32::try_from(identity.nlink).ok()
        } else {
            None
        })?;
    Ok(manifest)
}

pub(crate) fn read_xattrs(_path: &Path) -> io::Result<Vec<XattrValue>> {
    Ok(Vec::new())
}

pub(crate) fn read_xattrs_beneath(_root: &RootHandle, _path: &Path) -> io::Result<Vec<XattrValue>> {
    Ok(Vec::new())
}

pub(crate) fn write_xattrs_exact(_path: &Path, xattrs: &[XattrValue]) -> io::Result<()> {
    if xattrs.is_empty() {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            tr(
                "Unix-xattrs werden auf Windows nicht direkt unterstützt",
                "Windows does not directly support Unix extended attributes",
            ),
        ))
    }
}

pub(crate) fn write_xattrs_exact_beneath(
    _root: &RootHandle,
    _path: &Path,
    xattrs: &[XattrValue],
) -> io::Result<()> {
    write_xattrs_exact(_path, xattrs)
}

pub(crate) fn write_acl_exact(path: &Path, acl: Option<&crate::metadata::Acl>) -> io::Result<()> {
    write_acl_exact_from(None, path, acl)
}

pub(crate) fn write_acl_exact_beneath(
    root: &RootHandle,
    path: &Path,
    acl: Option<&crate::metadata::Acl>,
) -> io::Result<()> {
    write_acl_exact_from(Some(root), path, acl)
}

fn write_acl_exact_from(
    root: Option<&RootHandle>,
    path: &Path,
    acl: Option<&crate::metadata::Acl>,
) -> io::Result<()> {
    match acl {
        None => Ok(()),
        Some(crate::metadata::Acl::WindowsDacl(_)) => {
            let _handle = open_entry_nofollow_from(
                root,
                path,
                FILE_READ_ATTRIBUTES | READ_CONTROL | WRITE_DAC | SYNCHRONIZE,
            )?;
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                tr("Direktes Schreiben roher Windows-DACLs erfolgt ausschließlich über den geprüften DACL-Pfad", "Raw Windows DACLs can be written only through the verified DACL path"),
            ))
        }
        Some(_) => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            tr(
                "POSIX-/NFSv4-ACLs können nicht auf Windows geschrieben werden",
                "POSIX and NFSv4 ACLs cannot be written on Windows",
            ),
        )),
    }
}

pub(crate) fn open_resource_fork_read(_path: &Path) -> io::Result<Box<dyn Read + Send>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        tr(
            "macOS-Ressourcen-Forks sind auf Windows nicht verfügbar",
            "macOS resource forks are unavailable on Windows",
        ),
    ))
}

pub(crate) fn open_resource_fork_read_beneath(
    _root: &RootHandle,
    path: &Path,
) -> io::Result<Box<dyn Read + Send>> {
    open_resource_fork_read(path)
}

pub(crate) fn open_resource_fork_write_new(_path: &Path) -> io::Result<Box<dyn Write + Send>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        tr(
            "macOS-Ressourcen-Forks sind auf Windows nicht verfügbar",
            "macOS resource forks are unavailable on Windows",
        ),
    ))
}

pub(crate) fn open_resource_fork_write_new_beneath(
    _root: &RootHandle,
    path: &Path,
) -> io::Result<Box<dyn Write + Send>> {
    open_resource_fork_write_new(path)
}

#[cfg(test)]
pub(crate) fn set_xattr_for_test(_path: &Path, _name: &[u8], _value: &[u8]) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        tr(
            "Unix-xattrs sind auf Windows nicht verfügbar",
            "Unix extended attributes are unavailable on Windows",
        ),
    ))
}

// ---------------------------------------------------------------------------
// Verzeichnis- und Datei-CRUD (handle-relativ, kollisionsfrei)
// ---------------------------------------------------------------------------

pub(crate) fn create_dir_all(path: &Path) -> io::Result<()> {
    open_dir_nofollow_from(None, path, true).map(|_| ())
}

pub(crate) fn create_dir_all_beneath(root: &RootHandle, path: &Path) -> io::Result<()> {
    open_dir_nofollow_from(Some(root), path, true).map(|_| ())
}

pub(crate) fn create_dir(path: &Path) -> io::Result<()> {
    create_dir_from(None, path)
}

pub(crate) fn create_dir_beneath(root: &RootHandle, path: &Path) -> io::Result<()> {
    create_dir_from(Some(root), path)
}

fn create_dir_from(root: Option<&RootHandle>, path: &Path) -> io::Result<()> {
    create_directory_handle(root, path).map(drop)
}

pub(crate) fn create_directory_handle(
    root: Option<&RootHandle>,
    path: &Path,
) -> io::Result<OwnedHandle> {
    let (parent, name) = open_parent_from(root, path)?;
    if let Some(s) = name.to_str() {
        validate_windows_file_name(s)?;
    }
    nt_open_relative(
        parent.as_raw_handle() as HANDLE,
        &name,
        FILE_LIST_DIRECTORY | FILE_TRAVERSE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
        FILE_ATTRIBUTE_DIRECTORY,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        FILE_CREATE,
        FILE_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_FOR_BACKUP_INTENT,
    )
}

pub(crate) fn open_read(path: &Path) -> io::Result<File> {
    open_read_from(None, path)
}

pub(crate) fn open_read_beneath(root: &RootHandle, path: &Path) -> io::Result<File> {
    open_read_from(Some(root), path)
}

pub(crate) fn open_analysis_file(root: &RootHandle, path: &Path) -> io::Result<File> {
    let file = open_read_beneath(root, path)?;
    if crate::os_io::file_handle_identity(&file)?.volume != root.bound_identity().device {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            tr(
                "Datei liegt auf einem anderen Volume",
                "File is on a different volume",
            ),
        ));
    }
    Ok(file)
}

/// Prüft eine Datei handle-relativ unterhalb eines gehaltenen Ordners ohne
/// Datenöffnung (keine Cloud-Hydratation, kein Reparse-Follow) und liefert
/// Handle-Identität sowie Dateigröße zurück.
pub(crate) fn inspect_icon_file_beneath(
    root: &RootHandle,
    path: &Path,
) -> io::Result<(crate::os_io::FileHandleIdentity, u64)> {
    const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x0004_0000;
    const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
    let (parent, name) = open_parent_from(Some(root), path)?;
    let handle = nt_open_relative(
        parent.as_raw_handle() as HANDLE,
        &name,
        FILE_READ_ATTRIBUTES | SYNCHRONIZE,
        0,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        FILE_OPEN,
        FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT,
    )?;
    let basic = query_basic_info(&handle)?;
    if basic.FileAttributes
        & (FILE_ATTRIBUTE_REPARSE_POINT
            | FILE_ATTRIBUTE_DIRECTORY
            | FILE_ATTRIBUTE_OFFLINE
            | FILE_ATTRIBUTE_RECALL_ON_OPEN
            | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
        != 0
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Symlink, Ordner oder ausgelagerte Datei für Symbolvorschau abgelehnt",
                "Icon preview rejected a symbolic link, folder, or offloaded file",
            ),
        ));
    }
    let (identity, by_handle) = query_handle_identity(&handle)?;
    if identity.device != root.device {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Volumewechsel für Symbolvorschau abgelehnt",
                "Icon preview rejected a volume change",
            ),
        ));
    }
    let size = (u64::from(by_handle.nFileSizeHigh) << 32) | u64::from(by_handle.nFileSizeLow);
    Ok((
        crate::os_io::FileHandleIdentity {
            volume: identity.device,
            file_id_lo: identity.inode,
            file_id_hi: identity.inode_high,
            nlink: identity.nlink,
        },
        size,
    ))
}

fn open_read_from(root: Option<&RootHandle>, path: &Path) -> io::Result<File> {
    let (parent, name) = open_parent_from(root, path)?;
    let handle = nt_open_relative(
        parent.as_raw_handle() as HANDLE,
        &name,
        FILE_READ_DATA | FILE_READ_ATTRIBUTES | STANDARD_RIGHTS_READ | SYNCHRONIZE,
        0,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        FILE_OPEN,
        FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT,
    )?;
    let basic = query_basic_info(&handle)?;
    if basic.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Symlink/Reparse-Point beim Öffnen zum Lesen abgelehnt",
                "Opening a symbolic link or reparse point for reading was rejected",
            ),
        ));
    }
    if basic.FileAttributes
        & (FILE_ATTRIBUTE_OFFLINE
            | FILE_ATTRIBUTE_RECALL_ON_OPEN
            | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
        != 0
    {
        // Hinweis: Ein reguläres Lesen darf Cloud-Dateien auf ausdrücklichen
        // Benutzerbefehl hydratisieren; Vorschau-/Icon-Pfade filtern vorher selbst.
    }
    Ok(File::from(handle))
}

pub(crate) fn open_write(path: &Path) -> io::Result<File> {
    open_write_from(None, path)
}

pub(crate) fn open_write_beneath(root: &RootHandle, path: &Path) -> io::Result<File> {
    open_write_from(Some(root), path)
}

fn open_write_from(root: Option<&RootHandle>, path: &Path) -> io::Result<File> {
    let (parent, name) = open_parent_from(root, path)?;
    if let Some(s) = name.to_str() {
        validate_windows_file_name(s)?;
    }
    let handle = nt_open_relative(
        parent.as_raw_handle() as HANDLE,
        &name,
        FILE_GENERIC_WRITE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
        0x80,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        FILE_OVERWRITE_IF,
        FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT,
    )?;
    let basic = query_basic_info(&handle)?;
    if basic.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Symlink/Reparse-Point beim Öffnen zum Schreiben abgelehnt",
                "Opening a symbolic link or reparse point for writing was rejected",
            ),
        ));
    }
    Ok(File::from(handle))
}

pub(crate) fn open_write_new(path: &Path) -> io::Result<File> {
    open_write_new_from(None, path)
}

pub(crate) fn open_write_new_beneath(root: &RootHandle, path: &Path) -> io::Result<File> {
    open_write_new_from(Some(root), path)
}

fn open_write_new_from(root: Option<&RootHandle>, path: &Path) -> io::Result<File> {
    let (parent, name) = open_parent_from(root, path)?;
    if let Some(s) = name.to_str() {
        validate_windows_file_name(s)?;
    }
    let handle = nt_open_relative(
        parent.as_raw_handle() as HANDLE,
        &name,
        FILE_GENERIC_READ | FILE_GENERIC_WRITE | SYNCHRONIZE,
        0x80,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        FILE_CREATE,
        FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT,
    )?;
    Ok(File::from(handle))
}

pub(crate) fn sync_file(path: &Path) -> io::Result<()> {
    sync_file_from(None, path)
}

pub(crate) fn sync_file_beneath(root: &RootHandle, path: &Path) -> io::Result<()> {
    sync_file_from(Some(root), path)
}

fn sync_file_from(root: Option<&RootHandle>, path: &Path) -> io::Result<()> {
    let (parent, name) = open_parent_from(root, path)?;
    let handle = nt_open_relative(
        parent.as_raw_handle() as HANDLE,
        &name,
        FILE_WRITE_DATA | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
        0,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        FILE_OPEN,
        FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT,
    )?;
    let basic = query_basic_info(&handle)?;
    if basic.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Symlink/Reparse-Point beim Dateisync abgelehnt",
                "Syncing a symbolic link or reparse point was rejected",
            ),
        ));
    }
    // SAFETY: handle ist ein gültiges, offenes Dateihandle.
    let ok = unsafe { FlushFileBuffers(handle.as_raw_handle() as HANDLE) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Gemäß Produktentscheidung A2/D1 hat Windows kein unprivilegiertes Verzeichnis-fsync
/// (`directory_flush: false`). Nach handle-relativer Erreichbarkeitsprüfung wird
/// ehrlich `Unsupported` zurückgegeben; Aufrufer entscheiden explizit nach Vertrag.
pub(crate) fn sync_dir(path: &Path) -> io::Result<()> {
    let _ = open_dir_nofollow_from(None, path, false)?;
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        tr(
            "Windows unterstützt keinen unprivilegierten Verzeichnis-Flush",
            "Windows does not support flushing directories without elevated privileges",
        ),
    ))
}

pub(crate) fn sync_dir_beneath(root: &RootHandle, path: &Path) -> io::Result<()> {
    let _ = open_dir_nofollow_from(Some(root), path, false)?;
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        tr(
            "Windows unterstützt keinen unprivilegierten Verzeichnis-Flush",
            "Windows does not support flushing directories without elevated privileges",
        ),
    ))
}

// ---------------------------------------------------------------------------
// Zeitstempel & interaktive Rechte/Eigentümer
// ---------------------------------------------------------------------------

pub(crate) fn set_mtime(path: &Path, mtime: i64) -> io::Result<()> {
    set_copy_mtime(
        None,
        path,
        FileTimestamp {
            seconds: mtime,
            nanoseconds: 0,
        },
    )
}

pub(crate) fn set_mtime_beneath(root: &RootHandle, path: &Path, mtime: i64) -> io::Result<()> {
    set_copy_mtime(
        Some(root),
        path,
        FileTimestamp {
            seconds: mtime,
            nanoseconds: 0,
        },
    )
}

pub(crate) fn read_copy_mtime(
    root: Option<&RootHandle>,
    path: &Path,
    expected: &Entry,
) -> io::Result<FileTimestamp> {
    let handle = open_entry_nofollow_from(root, path, FILE_READ_ATTRIBUTES | SYNCHRONIZE)?;
    let (id, _) = query_handle_identity(&handle)?;
    if !id.matches_entry(expected) {
        return Err(crate::real_mode::plan_drift(tr(
            "Quelldatei änderte sich vor dem Lesen der Änderungszeit",
            "The source file changed before its modification time could be read",
        )));
    }
    let basic = query_basic_info(&handle)?;
    filetime_ticks_to_timestamp(basic.LastWriteTime).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            tr(
                "Änderungszeit der Datei ist außerhalb des gültigen Bereichs",
                "The file modification time is out of range",
            ),
        )
    })
}

pub(crate) fn set_copy_mtime(
    root: Option<&RootHandle>,
    path: &Path,
    time: FileTimestamp,
) -> io::Result<()> {
    let ticks = timestamp_to_filetime_ticks(time)?;
    let handle = open_entry_nofollow_from(
        root,
        path,
        FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES | SYNCHRONIZE,
    )?;
    let basic = query_basic_info(&handle)?;
    if basic.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Zeitstempel eines Symlinks/Reparse-Points wird nicht verändert",
                "The timestamp of a symbolic link or reparse point cannot be changed",
            ),
        ));
    }
    let update = FILE_BASIC_INFO {
        CreationTime: 0,
        LastAccessTime: 0,
        LastWriteTime: ticks,
        ChangeTime: 0,
        FileAttributes: 0,
    };
    // SAFETY: Alle Zeiger, Handles und Pufferlängen sind für die Dauer des synchronen Win32-/NT-Aufrufs gültig.
    let ok = unsafe {
        SetFileInformationByHandle(
            handle.as_raw_handle() as HANDLE,
            FileBasicInfo,
            (&update as *const FILE_BASIC_INFO).cast(),
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub(crate) fn read_copy_creation_time(
    root: Option<&RootHandle>,
    path: &Path,
    expected: &Entry,
) -> io::Result<Option<FileTimestamp>> {
    let handle = open_entry_nofollow_from(root, path, FILE_READ_ATTRIBUTES | SYNCHRONIZE)?;
    let (id, _) = query_handle_identity(&handle)?;
    if !id.matches_entry(expected) {
        return Err(crate::real_mode::plan_drift(tr(
            "Quelldatei änderte sich vor dem Lesen der Erstellzeit",
            "The source file changed before its creation time could be read",
        )));
    }
    let basic = query_basic_info(&handle)?;
    Ok(filetime_ticks_to_timestamp(basic.CreationTime))
}

pub(crate) fn set_copy_creation_time(
    root: Option<&RootHandle>,
    path: &Path,
    time: FileTimestamp,
) -> io::Result<()> {
    let ticks = timestamp_to_filetime_ticks(time)?;
    let handle = open_entry_nofollow_from(
        root,
        path,
        FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES | SYNCHRONIZE,
    )?;
    let basic = query_basic_info(&handle)?;
    if basic.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Erstellzeit eines Symlinks/Reparse-Points wird nicht verändert",
                "The creation time of a symbolic link or reparse point cannot be changed",
            ),
        ));
    }
    let update = FILE_BASIC_INFO {
        CreationTime: ticks,
        LastAccessTime: 0,
        LastWriteTime: 0,
        ChangeTime: 0,
        FileAttributes: 0,
    };
    // SAFETY: Alle Zeiger, Handles und Pufferlängen sind für die Dauer des synchronen Win32-/NT-Aufrufs gültig.
    let ok = unsafe {
        SetFileInformationByHandle(
            handle.as_raw_handle() as HANDLE,
            FileBasicInfo,
            (&update as *const FILE_BASIC_INFO).cast(),
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn unsupported_posix_metadata(what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        if is_en() {
            format!("Windows does not manage {what} through POSIX mode bits or user and group IDs")
        } else {
            format!("{what} wird auf Windows nicht über POSIX-Modus/UID-GID verwaltet")
        },
    )
}

pub(crate) fn set_mode(_path: &Path, _mode: u32) -> io::Result<()> {
    Err(unsupported_posix_metadata(tr(
        "POSIX-Dateimodus",
        "POSIX file mode",
    )))
}

pub(crate) fn set_mode_beneath(_root: &RootHandle, _path: &Path, _mode: u32) -> io::Result<()> {
    Err(unsupported_posix_metadata(tr(
        "POSIX-Dateimodus",
        "POSIX file mode",
    )))
}

pub(crate) fn set_interactive_mode_beneath(
    _root: &RootHandle,
    _path: &Path,
    _expected: &Entry,
    _mode: u32,
) -> io::Result<Entry> {
    Err(unsupported_posix_metadata(tr(
        "POSIX-Rechte",
        "POSIX permissions",
    )))
}

pub(crate) fn set_interactive_owner_beneath(
    _root: &RootHandle,
    _path: &Path,
    _expected: &Entry,
    _uid: Option<u32>,
    _gid: Option<u32>,
) -> io::Result<(Entry, Owner, bool)> {
    Err(unsupported_posix_metadata(tr(
        "POSIX-Eigentümer",
        "POSIX ownership",
    )))
}

pub(crate) fn set_metadata_owner(_path: &Path, _owner: Owner) -> io::Result<()> {
    Err(unsupported_posix_metadata(tr(
        "POSIX-Eigentümer",
        "POSIX ownership",
    )))
}

pub(crate) fn set_metadata_owner_beneath(
    _root: &RootHandle,
    _path: &Path,
    _owner: Owner,
) -> io::Result<()> {
    Err(unsupported_posix_metadata(tr(
        "POSIX-Eigentümer",
        "POSIX ownership",
    )))
}

pub(crate) fn set_metadata_normal_mode(_path: &Path, _mode: u32) -> io::Result<()> {
    Err(unsupported_posix_metadata(tr(
        "POSIX-Dateimodus",
        "POSIX file mode",
    )))
}

pub(crate) fn set_metadata_normal_mode_beneath(
    _root: &RootHandle,
    _path: &Path,
    _mode: u32,
) -> io::Result<()> {
    Err(unsupported_posix_metadata(tr(
        "POSIX-Dateimodus",
        "POSIX file mode",
    )))
}

pub(crate) fn set_metadata_special_bits(_path: &Path, _bits: u32) -> io::Result<()> {
    Err(unsupported_posix_metadata(tr(
        "POSIX-Sonderbits",
        "special POSIX permission bits",
    )))
}

pub(crate) fn set_metadata_special_bits_beneath(
    _root: &RootHandle,
    _path: &Path,
    _bits: u32,
) -> io::Result<()> {
    Err(unsupported_posix_metadata(tr(
        "POSIX-Sonderbits",
        "special POSIX permission bits",
    )))
}

// ---------------------------------------------------------------------------
// Löschen (POSIX-Semantik per NtSetInformationFile(FileDispositionInfoEx = 64))
// ---------------------------------------------------------------------------

fn open_child_for_delete(
    parent: &OwnedHandle,
    name: &OsStr,
    expect_dir: bool,
) -> io::Result<OwnedHandle> {
    let opts = if expect_dir {
        FILE_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_FOR_BACKUP_INTENT
    } else {
        FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_FOR_BACKUP_INTENT
    };
    let handle = nt_open_relative(
        parent.as_raw_handle() as HANDLE,
        name,
        DELETE | FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES | SYNCHRONIZE,
        0,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        FILE_OPEN,
        opts,
    )?;
    let basic = query_basic_info(&handle)?;
    let is_reparse = basic.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0;
    let is_dir = !is_reparse && basic.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
    if expect_dir && !is_dir {
        return Err(io::Error::new(
            io::ErrorKind::NotADirectory,
            tr(
                "Ziel ist kein reguläres Verzeichnis",
                "The destination is not a regular directory",
            ),
        ));
    }
    if !expect_dir && is_dir {
        return Err(io::Error::new(
            io::ErrorKind::IsADirectory,
            tr("Ziel ist ein Verzeichnis", "The destination is a directory"),
        ));
    }
    Ok(handle)
}

fn delete_open_handle(handle: &OwnedHandle) -> io::Result<()> {
    let mut iosb = IoStatusBlock {
        status: 0,
        information: 0,
    };
    let ex_ignore_ro = FileDispositionInfoEx {
        flags: FILE_DISPOSITION_DELETE
            | FILE_DISPOSITION_POSIX_SEMANTICS
            | FILE_DISPOSITION_IGNORE_READONLY_ATTRIBUTE,
    };
    // SAFETY: ex_ignore_ro ist korrekt initialisiert und gültig.
    let status = unsafe {
        NtSetInformationFile(
            handle.as_raw_handle() as HANDLE,
            &mut iosb,
            (&ex_ignore_ro as *const FileDispositionInfoEx).cast(),
            std::mem::size_of::<FileDispositionInfoEx>() as u32,
            FILE_DISPOSITION_INFORMATION_EX,
        )
    };
    if status >= 0 {
        return Ok(());
    }
    // Fallback auf POSIX ohne IGNORE_READONLY oder klassisches FileDispositionInfo (FAT32/exFAT).
    if matches!(
        status,
        STATUS_INVALID_PARAMETER
            | STATUS_NOT_SUPPORTED
            | STATUS_ACCESS_DENIED
            | STATUS_CANNOT_DELETE
    ) {
        let update_readonly = |readonly: bool| -> io::Result<()> {
            // Fremde Attributänderungen erhalten. NORMAL ist nur allein gültig.
            let attributes =
                query_basic_info(handle)?.FileAttributes & !(FILE_ATTRIBUTE_READONLY | 0x80);
            let attributes = if readonly {
                attributes | FILE_ATTRIBUTE_READONLY
            } else {
                attributes
            };
            let update = FILE_BASIC_INFO {
                CreationTime: 0,
                LastAccessTime: 0,
                LastWriteTime: 0,
                ChangeTime: 0,
                FileAttributes: if attributes == 0 { 0x80 } else { attributes },
            };
            // SAFETY: Das gehaltene Handle und die Struktur bleiben während des Aufrufs gültig.
            let ok = unsafe {
                SetFileInformationByHandle(
                    handle.as_raw_handle() as HANDLE,
                    FileBasicInfo,
                    (&update as *const FILE_BASIC_INFO).cast(),
                    std::mem::size_of::<FILE_BASIC_INFO>() as u32,
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        };
        let readonly = query_basic_info(handle)?.FileAttributes & FILE_ATTRIBUTE_READONLY != 0;
        if readonly {
            update_readonly(false)?;
        }
        let legacy = FileDispositionInfo { delete_file: 1 };
        // SAFETY: Alle Zeiger, Handles und Pufferlängen sind für die Dauer des synchronen Win32-/NT-Aufrufs gültig.
        let legacy_status = unsafe {
            NtSetInformationFile(
                handle.as_raw_handle() as HANDLE,
                &mut iosb,
                (&legacy as *const FileDispositionInfo).cast(),
                std::mem::size_of::<FileDispositionInfo>() as u32,
                FILE_DISPOSITION_INFORMATION,
            )
        };
        if legacy_status >= 0 {
            return Ok(());
        }
        let failure = ntstatus_to_io_error(
            legacy_status,
            tr(
                "Löschen am geöffneten Handle fehlgeschlagen",
                "Deleting through the open handle failed",
            ),
        );
        if readonly {
            if let Err(restore) = update_readonly(true) {
                return Err(crate::coded_error(
                    io::ErrorKind::Other,
                    crate::ErrorCode::OutcomeUnclear,
                    if is_en() {
                        format!("{failure}. Could not restore read-only status: {restore}")
                    } else {
                        format!("{failure}. Schreibschutz konnte nicht wiederhergestellt werden: {restore}")
                    },
                ));
            }
        }
        return Err(failure);
    }
    Err(ntstatus_to_io_error(
        status,
        tr(
            "POSIX-Löschen am geöffneten Handle fehlgeschlagen",
            "POSIX deletion through the open handle failed",
        ),
    ))
}

pub(crate) fn remove_file(path: &Path) -> io::Result<()> {
    remove_file_from(None, path)
}

pub(crate) fn remove_file_beneath(root: &RootHandle, path: &Path) -> io::Result<()> {
    remove_file_from(Some(root), path)
}

fn remove_file_from(root: Option<&RootHandle>, path: &Path) -> io::Result<()> {
    let (parent, name) = open_parent_from(root, path)?;
    let handle = open_child_for_delete(&parent, &name, false)?;
    delete_open_handle(&handle)
}

pub(crate) fn remove_dir(path: &Path) -> io::Result<()> {
    remove_dir_from(None, path)
}

pub(crate) fn remove_dir_beneath(root: &RootHandle, path: &Path) -> io::Result<()> {
    remove_dir_from(Some(root), path)
}

fn remove_dir_from(root: Option<&RootHandle>, path: &Path) -> io::Result<()> {
    let (parent, name) = open_parent_from(root, path)?;
    let handle = open_child_for_delete(&parent, &name, true)?;
    delete_open_handle(&handle)
}

fn remove_dir_contents(dir: &OwnedHandle) -> io::Result<()> {
    // Frisches Enumerations-Handle über Re-Open des aktuellen Ordners vermeiden —
    // stattdessen iterativ mit einem Stack über Kindhandles arbeiten.
    // Hinweis: enumerate_dir_handle liest ab Position 0, solange das Handle noch
    // nicht enumeriert wurde. Daher für das Root-Verzeichnis ggf. per Re-Open
    // oder direktes Enumerieren auf einem frisch geöffneten Handle aufrufen.
    let items = enumerate_dir_handle(dir)?;
    for (name, _) in items {
        let child = match nt_open_relative(
            dir.as_raw_handle() as HANDLE,
            &name,
            FILE_LIST_DIRECTORY
                | FILE_TRAVERSE
                | DELETE
                | FILE_READ_ATTRIBUTES
                | FILE_WRITE_ATTRIBUTES
                | SYNCHRONIZE,
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            FILE_OPEN,
            FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_FOR_BACKUP_INTENT,
        ) {
            Ok(h) => h,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err),
        };
        let basic = query_basic_info(&child)?;
        let is_reparse = basic.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0;
        let is_dir = !is_reparse && basic.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
        if is_dir {
            remove_dir_contents(&child)?;
        }
        delete_open_handle(&child)?;
    }
    Ok(())
}

pub(crate) fn remove_dir_all(path: &Path) -> io::Result<()> {
    remove_dir_all_from(None, path)
}

pub(crate) fn remove_dir_all_beneath(root: &RootHandle, path: &Path) -> io::Result<()> {
    remove_dir_all_from(Some(root), path)
}

fn remove_dir_all_from(root: Option<&RootHandle>, path: &Path) -> io::Result<()> {
    let (parent, name) = open_parent_from(root, path)?;
    let handle = nt_open_relative(
        parent.as_raw_handle() as HANDLE,
        &name,
        FILE_LIST_DIRECTORY
            | FILE_TRAVERSE
            | DELETE
            | FILE_READ_ATTRIBUTES
            | FILE_WRITE_ATTRIBUTES
            | SYNCHRONIZE,
        0,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        FILE_OPEN,
        FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_FOR_BACKUP_INTENT,
    )?;
    let basic = query_basic_info(&handle)?;
    let is_reparse = basic.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0;
    let is_dir = !is_reparse && basic.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
    if is_dir {
        remove_dir_contents(&handle)?;
    }
    delete_open_handle(&handle)
}

// ---------------------------------------------------------------------------
// Handle-relatives atomares Rename & Hardlinks (NtSetInformationFile 65 / 72)
// ---------------------------------------------------------------------------

fn nt_rename_or_link(
    source_handle: &OwnedHandle,
    target_parent: &OwnedHandle,
    target_name: &OsStr,
    info_class: u32,
    flags: u32,
) -> io::Result<()> {
    let wide = validate_single_component(target_name)?;
    if let Some(s) = target_name.to_str() {
        validate_windows_file_name(s)?;
    }
    let name_bytes = wide
        .len()
        .checked_mul(2)
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                tr("Zielname ist zu lang", "Destination name is too long"),
            )
        })?;
    let header_size = std::mem::offset_of!(FileRenameOrLinkEx, file_name);
    let total_size = header_size + name_bytes as usize;
    let mut raw = vec![0u64; total_size.div_ceil(8)];
    let ptr = raw.as_mut_ptr() as *mut FileRenameOrLinkEx;
    // SAFETY: raw ist 8-Byte-aligned und mindestens total_size Bytes groß.
    unsafe {
        (*ptr).flags = flags;
        (*ptr).root_directory = target_parent.as_raw_handle() as HANDLE;
        (*ptr).file_name_length = name_bytes;
        std::ptr::copy_nonoverlapping(
            wide.as_ptr(),
            std::ptr::addr_of_mut!((*ptr).file_name) as *mut u16,
            wide.len(),
        );
    }
    let mut iosb = IoStatusBlock {
        status: 0,
        information: 0,
    };
    // SAFETY: Alle Zeiger, Handles und Pufferlängen sind für die Dauer des synchronen Win32-/NT-Aufrufs gültig.
    let status = unsafe {
        NtSetInformationFile(
            source_handle.as_raw_handle() as HANDLE,
            &mut iosb,
            raw.as_ptr().cast(),
            total_size as u32,
            info_class,
        )
    };
    if status < 0 {
        return Err(ntstatus_to_io_error(
            status,
            if info_class == FILE_LINK_INFORMATION_EX {
                tr(
                    "Handle-relativer Hardlink fehlgeschlagen",
                    "Creating a hard link relative to the handle failed",
                )
            } else {
                tr(
                    "Handle-relatives Rename fehlgeschlagen",
                    "Renaming relative to the handle failed",
                )
            },
        ));
    }
    Ok(())
}

fn open_source_for_rename(parent: &OwnedHandle, name: &OsStr) -> io::Result<OwnedHandle> {
    nt_open_relative(
        parent.as_raw_handle() as HANDLE,
        name,
        DELETE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
        0,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        FILE_OPEN,
        FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_FOR_BACKUP_INTENT,
    )
}

pub(crate) fn rename(from: &Path, to: &Path) -> io::Result<()> {
    rename_between(None, from, None, to, LocalRenameMode::Replace)
}

pub(crate) fn rename_beneath(root: &RootHandle, from: &Path, to: &Path) -> io::Result<()> {
    rename_between(Some(root), from, Some(root), to, LocalRenameMode::Replace)
}

pub(crate) fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    rename_between(None, from, None, to, LocalRenameMode::NoReplace)
}

pub(crate) fn rename_noreplace_beneath(
    root: &RootHandle,
    from: &Path,
    to: &Path,
) -> io::Result<()> {
    rename_between(Some(root), from, Some(root), to, LocalRenameMode::NoReplace)
}

pub(crate) fn rename_exchange(_left: &Path, _right: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        tr(
            "Windows NTFS bietet keinen atomaren Kernel-Namenstausch (RENAME_EXCHANGE)",
            "Windows NTFS does not support atomic name exchange in the kernel (RENAME_EXCHANGE)",
        ),
    ))
}

pub(crate) fn rename_exchange_beneath(
    _root: &RootHandle,
    left: &Path,
    right: &Path,
) -> io::Result<()> {
    rename_exchange(left, right)
}

pub(crate) fn rename_between(
    from_root: Option<&RootHandle>,
    from: &Path,
    to_root: Option<&RootHandle>,
    to: &Path,
    mode: LocalRenameMode,
) -> io::Result<()> {
    if mode == LocalRenameMode::Exchange {
        return rename_exchange(from, to);
    }
    let (from_parent, from_name) = open_parent_from(from_root, from)?;
    let (to_parent, to_name) = open_parent_from(to_root, to)?;
    let source = open_source_for_rename(&from_parent, &from_name)?;
    rename_open_source(&source, &to_parent, &to_name, mode)
}

pub(crate) fn history_entry_version(
    root: &RootHandle,
    path: &Path,
    expected: &Entry,
) -> io::Result<crate::os_io::FileVersionStamp> {
    let handle = open_entry_nofollow_from(Some(root), path, FILE_READ_ATTRIBUTES | SYNCHRONIZE)?;
    let entry = entry_from_handle(expected.name.clone(), &handle)?;
    if !crate::file_history::matches(&entry, expected) {
        return Err(crate::file_history::changed());
    }
    crate::os_io::file_version_stamp(&File::from(handle))
}

pub(crate) fn rename_history_entry(
    from_root: &RootHandle,
    from: &Path,
    to_root: &RootHandle,
    to: &Path,
    expected: &Entry,
    version: crate::os_io::FileVersionStamp,
) -> io::Result<()> {
    let (from_parent, from_name) = open_parent_from(Some(from_root), from)?;
    let (to_parent, to_name) = open_parent_from(Some(to_root), to)?;
    // Bis zum Rename weder einen offenen Writer/anderen Rename-Besitzer
    // akzeptieren noch einem neuen Schreibzugriff den geprüften Stand öffnen.
    let source = nt_open_relative(
        from_parent.as_raw_handle() as HANDLE,
        &from_name,
        DELETE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
        0,
        FILE_SHARE_READ,
        FILE_OPEN,
        FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_FOR_BACKUP_INTENT,
    )?;
    // Dieselbe Handle-Referenz prüfen und umbenennen. Ein nachträglicher
    // Austausch des Namens darf die Operation nicht auf ein Ersatzobjekt lenken.
    let actual = entry_from_handle(from_name.to_string_lossy().into_owned(), &source)?;
    if !crate::file_history::matches(&actual, expected)
        || crate::os_io::file_version_stamp(&File::from(source.try_clone()?))? != version
    {
        return Err(crate::file_history::changed());
    }
    rename_open_source(&source, &to_parent, &to_name, LocalRenameMode::NoReplace)
}

pub(crate) fn rename_type_entry(
    parent: &RootHandle,
    from: &Path,
    to: &Path,
    expected: &Entry,
) -> io::Result<()> {
    let from = strip_windows_verbatim_prefix(from);
    let to = strip_windows_verbatim_prefix(to);
    let parent_path = strip_windows_verbatim_prefix(parent.path());
    if from.parent() != Some(&parent_path) || to.parent() != Some(&parent_path) {
        return Err(invalid_path(&from));
    }
    let from_name = from.file_name().ok_or_else(|| invalid_path(&from))?;
    let to_name = to.file_name().ok_or_else(|| invalid_path(&to))?;
    validate_single_component(from_name)?;
    validate_single_component(to_name)?;
    let source = open_source_for_rename(parent.handle(), from_name)?;
    let attributes = query_basic_info(&source)?.FileAttributes;
    if !query_handle_identity(&source)?.0.matches_entry(expected)
        || attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || (attributes & FILE_ATTRIBUTE_DIRECTORY != 0) != expected.is_dir
    {
        return Err(crate::real_mode::plan_drift(tr(
            "Quelle des Typwechsels geändert",
            "Type change source changed",
        )));
    }
    rename_open_source(
        &source,
        parent.handle(),
        to_name,
        LocalRenameMode::NoReplace,
    )
}

fn rename_open_source(
    source: &OwnedHandle,
    to_parent: &OwnedHandle,
    to_name: &OsStr,
    mode: LocalRenameMode,
) -> io::Result<()> {
    let flags = match mode {
        LocalRenameMode::Replace => {
            FILE_RENAME_FLAG_REPLACE_IF_EXISTS | FILE_RENAME_FLAG_POSIX_SEMANTICS
        }
        LocalRenameMode::NoReplace => FILE_RENAME_FLAG_POSIX_SEMANTICS,
        LocalRenameMode::Exchange => unreachable!(),
    };
    match nt_rename_or_link(
        source,
        to_parent,
        to_name,
        FILE_RENAME_INFORMATION_EX,
        flags,
    ) {
        Ok(()) => Ok(()),
        // Auf FAT32/exFAT kann POSIX_SEMANTICS mit INVALID_PARAMETER/NOT_SUPPORTED
        // abgelehnt werden; dort für Replace/NoReplace ohne POSIX-Flag mit
        // expliziter Zielprüfung im NoReplace-Fall ausführen (Best-Effort).
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::InvalidInput | io::ErrorKind::Unsupported
            ) =>
        {
            let fallback_flags = match mode {
                LocalRenameMode::Replace => FILE_RENAME_FLAG_REPLACE_IF_EXISTS,
                LocalRenameMode::NoReplace => 0,
                LocalRenameMode::Exchange => unreachable!(),
            };
            nt_rename_or_link(
                source,
                to_parent,
                to_name,
                FILE_RENAME_INFORMATION_EX,
                fallback_flags,
            )
        }
        Err(err) => Err(err),
    }
}

pub(crate) fn create_hard_link_noreplace(existing: &Path, new: &Path) -> io::Result<()> {
    hard_link_between(None, existing, None, new)
}

pub(crate) fn create_hard_link_noreplace_beneath(
    root: &RootHandle,
    existing: &Path,
    new: &Path,
) -> io::Result<()> {
    hard_link_between(Some(root), existing, Some(root), new)
}

pub(crate) fn hard_link_between(
    existing_root: Option<&RootHandle>,
    existing: &Path,
    new_root: Option<&RootHandle>,
    new: &Path,
) -> io::Result<()> {
    let (existing_parent, existing_name) = open_parent_from(existing_root, existing)?;
    let (new_parent, new_name) = open_parent_from(new_root, new)?;
    let source = nt_open_relative(
        existing_parent.as_raw_handle() as HANDLE,
        &existing_name,
        FILE_WRITE_ATTRIBUTES | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
        0,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        FILE_OPEN,
        FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT,
    )?;
    let basic = query_basic_info(&source)?;
    if basic.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Hardlink auf Symlink/Reparse-Point abgelehnt",
                "Hard link to a symbolic link or reparse point was rejected",
            ),
        ));
    }
    nt_rename_or_link(
        &source,
        &new_parent,
        &new_name,
        FILE_LINK_INFORMATION_EX,
        FILE_LINK_FLAG_POSIX_SEMANTICS,
    )
}

// ---------------------------------------------------------------------------
// Gebundene Quarantäne-Operationen (Restore, Purge, Empty-Verify)
// ---------------------------------------------------------------------------

fn read_file_digest_bounded(
    file: &mut File,
    max_bytes: u64,
    too_large_msg: &str,
) -> io::Result<[u8; 32]> {
    let mut bytes = Vec::new();
    file.take(max_bytes + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_bytes {
        return Err(io::Error::new(io::ErrorKind::InvalidData, too_large_msg));
    }
    Ok(*blake3::hash(&bytes).as_bytes())
}

fn handle_matches_proof(handle: &OwnedHandle, expected: &ProofListEntry) -> io::Result<bool> {
    let basic = query_basic_info(handle)?;
    let (id, by_handle) = query_handle_identity(handle)?;
    let is_reparse = basic.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0;
    let is_dir = !is_reparse && basic.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
    let is_file = !is_reparse && !is_dir;
    let size = if is_file {
        (u64::from(by_handle.nFileSizeHigh) << 32) | u64::from(by_handle.nFileSizeLow)
    } else {
        0
    };
    Ok(id.matches_entry(&expected.entry)
        && is_file == expected.entry.is_file
        && is_dir == expected.entry.is_dir
        && is_reparse == expected.entry.is_symlink
        && (!is_file || size == expected.entry.size))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn restore_from_bound_quarantine_run(
    outer_root: Option<&RootHandle>,
    run_root: &Path,
    expected_run_root: &LocalRootIdentity,
    source: &Path,
    target_root: &Path,
    expected_target_root: &crate::real_mode::RootIdentity,
    target: &Path,
    expected_source: &ProofListEntry,
    intent_manifest: &Path,
    expected_intent_manifest: &ProofListEntry,
    expected_intent_digest: [u8; 32],
) -> Result<(), crate::vfs::MutationFailure> {
    use crate::vfs::MutationFailure;

    let run = match outer_root {
        Some(root) => RootHandle::open_beneath(root, run_root),
        None => RootHandle::open(run_root),
    }
    .map_err(MutationFailure::Unchanged)?;
    if !run.matches_root_identity(expected_run_root) {
        return Err(MutationFailure::Unchanged(io::Error::new(
            io::ErrorKind::AlreadyExists,
            tr(
                "Geclaimter Quarantänelauf wurde vor dem Restore ausgetauscht",
                "The claimed quarantine run was replaced before restore",
            ),
        )));
    }
    let crate::real_mode::RootIdentity::Local(expected_target_root) = expected_target_root else {
        return Err(MutationFailure::Unchanged(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Lokaler Quarantäne-Restore erhielt keine lokale Zielrootidentität",
                "Local quarantine restore received no local destination root identity",
            ),
        )));
    };
    let target_handle = match outer_root {
        Some(root) => RootHandle::open_beneath(root, target_root),
        None => RootHandle::open(target_root),
    }
    .map_err(MutationFailure::Unchanged)?;
    if !target_handle.matches_root_identity(expected_target_root) {
        return Err(MutationFailure::Unchanged(io::Error::new(
            io::ErrorKind::AlreadyExists,
            tr(
                "Restore-Zielroot wurde vor der handle-gebundenen Wirkung ausgetauscht",
                "The restore destination root was replaced before the handle-bound operation",
            ),
        )));
    }
    let (intent_parent, intent_name) =
        open_parent_from(outer_root, intent_manifest).map_err(MutationFailure::Unchanged)?;
    let intent_handle = nt_open_relative(
        intent_parent.as_raw_handle() as HANDLE,
        &intent_name,
        FILE_READ_DATA | FILE_READ_ATTRIBUTES | STANDARD_RIGHTS_READ | SYNCHRONIZE,
        0,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        FILE_OPEN,
        FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT,
    )
    .map_err(MutationFailure::Unchanged)?;
    if !handle_matches_proof(&intent_handle, expected_intent_manifest)
        .map_err(MutationFailure::Unchanged)?
    {
        return Err(MutationFailure::Unchanged(io::Error::new(
            io::ErrorKind::AlreadyExists,
            tr(
                "Quarantäne-Restore-Manifest änderte sich vor der Wirkung",
                "The quarantine restore manifest changed before the operation",
            ),
        )));
    }
    let mut intent_file = File::from(intent_handle);
    if read_file_digest_bounded(
        &mut intent_file,
        4 * 1024 * 1024,
        tr(
            "Quarantäne-Restore-Manifest überschreitet die Größenbegrenzung",
            "The quarantine restore manifest exceeds the size limit",
        ),
    )
    .map_err(MutationFailure::Unchanged)?
        != expected_intent_digest
    {
        return Err(MutationFailure::Unchanged(io::Error::new(
            io::ErrorKind::AlreadyExists,
            tr(
                "Quarantäne-Restore-Manifest änderte sich vor der Wirkung",
                "The quarantine restore manifest changed before the operation",
            ),
        )));
    }

    let (source_parent, source_name) =
        open_parent_from(Some(&run), source).map_err(MutationFailure::Unchanged)?;
    let source_handle =
        open_source_for_rename(&source_parent, &source_name).map_err(MutationFailure::Unchanged)?;
    if !handle_matches_proof(&source_handle, expected_source).map_err(MutationFailure::Unchanged)? {
        return Err(MutationFailure::Unchanged(io::Error::new(
            io::ErrorKind::AlreadyExists,
            tr(
                "Quarantäne-Eintrag wurde vor dem handle-gebundenen Restore ausgetauscht",
                "The quarantine item was replaced before the handle-bound restore",
            ),
        )));
    }

    let target_parent_path = target
        .parent()
        .ok_or_else(|| MutationFailure::Unchanged(invalid_path(target)))?;
    let target_name = target
        .file_name()
        .filter(|name| !name.is_empty())
        .ok_or_else(|| MutationFailure::Unchanged(invalid_path(target)))?
        .to_os_string();
    let mut created_parents = false;
    let target_parent =
        match open_dir_nofollow_from(Some(&target_handle), target_parent_path, false) {
            Ok(parent) => parent,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                created_parents = true;
                open_dir_nofollow_from(Some(&target_handle), target_parent_path, true)
                    .map_err(MutationFailure::OutcomeUnclear)?
            }
            Err(error) => return Err(MutationFailure::Unchanged(error)),
        };

    nt_rename_or_link(
        &source_handle,
        &target_parent,
        &target_name,
        FILE_RENAME_INFORMATION_EX,
        FILE_RENAME_FLAG_POSIX_SEMANTICS,
    )
    .map_err(|error| {
        if created_parents {
            MutationFailure::OutcomeUnclear(error)
        } else {
            MutationFailure::Unchanged(error)
        }
    })?;

    let restored_handle = nt_open_relative(
        target_parent.as_raw_handle() as HANDLE,
        &target_name,
        FILE_READ_ATTRIBUTES | SYNCHRONIZE,
        0,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        FILE_OPEN,
        FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_FOR_BACKUP_INTENT,
    )
    .map_err(MutationFailure::OutcomeUnclear)?;
    let (restored_id, _) =
        query_handle_identity(&restored_handle).map_err(MutationFailure::OutcomeUnclear)?;
    if !restored_id.matches_entry(&expected_source.entry) {
        return Err(MutationFailure::OutcomeUnclear(io::Error::other(
            tr("Restore-Ziel bezeichnet nach dem Rename nicht den bestätigten Quarantäneeintrag", "After renaming, the restore destination does not refer to the confirmed quarantine item"),
        )));
    }

    let visible_intent = nt_open_relative(
        intent_parent.as_raw_handle() as HANDLE,
        &intent_name,
        FILE_READ_ATTRIBUTES | SYNCHRONIZE,
        0,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        FILE_OPEN,
        FILE_SYNCHRONOUS_IO_NONALERT,
    )
    .map_err(MutationFailure::OutcomeUnclear)?;
    intent_file
        .seek(SeekFrom::Start(0))
        .map_err(MutationFailure::OutcomeUnclear)?;
    if !handle_matches_proof(&visible_intent, expected_intent_manifest)
        .map_err(MutationFailure::OutcomeUnclear)?
        || read_file_digest_bounded(
            &mut intent_file,
            4 * 1024 * 1024,
            tr(
                "Quarantäne-Restore-Manifest überschreitet die Größenbegrenzung",
                "The quarantine restore manifest exceeds the size limit",
            ),
        )
        .map_err(MutationFailure::OutcomeUnclear)?
            != expected_intent_digest
    {
        return Err(MutationFailure::OutcomeUnclear(io::Error::other(tr(
            "Quarantäne-Restore-Manifest wurde während der Wirkung ausgetauscht oder verändert",
            "The quarantine restore manifest was replaced or changed during the operation",
        ))));
    }
    if !run.is_current().map_err(MutationFailure::OutcomeUnclear)?
        || !target_handle
            .is_current()
            .map_err(MutationFailure::OutcomeUnclear)?
    {
        return Err(MutationFailure::OutcomeUnclear(io::Error::other(tr(
            "Quarantäne- oder Zielroot wurde während des Restore ausgetauscht",
            "The quarantine root or destination root was replaced during restore",
        ))));
    }
    Ok(())
}

pub(crate) fn purge_bound_quarantine_run_contents(
    outer_root: Option<&RootHandle>,
    run_root: &Path,
    expected_run_root: &LocalRootIdentity,
    intent: &Path,
    expected_intent: &ProofListEntry,
    expected_intent_digest: [u8; 32],
) -> Result<(), crate::vfs::MutationFailure> {
    use crate::vfs::MutationFailure;

    let run = match outer_root {
        Some(root) => RootHandle::open_beneath(root, run_root),
        None => RootHandle::open(run_root),
    }
    .map_err(MutationFailure::Unchanged)?;
    if !run.matches_root_identity(expected_run_root) {
        return Err(MutationFailure::Unchanged(io::Error::new(
            io::ErrorKind::AlreadyExists,
            tr(
                "Geclaimter Quarantänelauf wurde vor dem Leeren ausgetauscht",
                "The claimed quarantine run was replaced before it could be emptied",
            ),
        )));
    }
    let (intent_parent, intent_name) =
        open_parent_from(outer_root, intent).map_err(MutationFailure::Unchanged)?;
    let intent_handle = nt_open_relative(
        intent_parent.as_raw_handle() as HANDLE,
        &intent_name,
        FILE_READ_DATA | FILE_READ_ATTRIBUTES | STANDARD_RIGHTS_READ | SYNCHRONIZE,
        0,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        FILE_OPEN,
        FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT,
    )
    .map_err(MutationFailure::Unchanged)?;
    if !handle_matches_proof(&intent_handle, expected_intent).map_err(MutationFailure::Unchanged)? {
        return Err(MutationFailure::Unchanged(io::Error::new(
            io::ErrorKind::AlreadyExists,
            tr(
                "Quarantäne-Purge-Intent wurde vor dem Leeren ausgetauscht",
                "The quarantine purge intent was replaced before emptying the run",
            ),
        )));
    }
    let mut intent_file = File::from(intent_handle);
    if read_file_digest_bounded(
        &mut intent_file,
        64 * 1024,
        tr(
            "Quarantäne-Purge-Intent überschreitet die Größenbegrenzung",
            "The quarantine purge intent exceeds the size limit",
        ),
    )
    .map_err(MutationFailure::Unchanged)?
        != expected_intent_digest
    {
        return Err(MutationFailure::Unchanged(io::Error::new(
            io::ErrorKind::AlreadyExists,
            tr(
                "Quarantäne-Purge-Intent wurde vor dem Leeren verändert",
                "The quarantine purge intent changed before emptying the run",
            ),
        )));
    }

    // Frisches Handle für saubere Enumeration öffnen, Identität gegen run prüfen.
    let enum_handle =
        open_dir_nofollow_from(outer_root, run_root, false).map_err(MutationFailure::Unchanged)?;
    let (enum_id, _) = query_handle_identity(&enum_handle).map_err(MutationFailure::Unchanged)?;
    if enum_id.device != run.device
        || enum_id.inode != run.inode
        || enum_id.inode_high != run.inode_high
    {
        return Err(MutationFailure::Unchanged(io::Error::new(
            io::ErrorKind::AlreadyExists,
            tr(
                "Quarantänelauf wurde vor dem Leeren ausgetauscht",
                "The quarantine run was replaced before it could be emptied",
            ),
        )));
    }
    remove_dir_contents(&enum_handle).map_err(MutationFailure::OutcomeUnclear)?;
    drop(enum_handle);

    let check_handle = open_dir_nofollow_from(outer_root, run_root, false)
        .map_err(MutationFailure::OutcomeUnclear)?;
    let (check_id, _) =
        query_handle_identity(&check_handle).map_err(MutationFailure::OutcomeUnclear)?;
    if check_id.device != run.device
        || check_id.inode != run.inode
        || check_id.inode_high != run.inode_high
    {
        return Err(MutationFailure::OutcomeUnclear(io::Error::other(tr(
            "Quarantänelauf wurde während des Leerens ausgetauscht",
            "The quarantine run was replaced while being emptied",
        ))));
    }
    let remaining = enumerate_dir_handle(&check_handle).map_err(MutationFailure::OutcomeUnclear)?;
    if !remaining.is_empty() {
        return Err(MutationFailure::OutcomeUnclear(io::Error::other(tr(
            "Geclaimter Quarantänelauf ist nach dem Leeren nicht leer geblieben",
            "The claimed quarantine run did not stay empty after purging",
        ))));
    }

    let visible_intent = nt_open_relative(
        intent_parent.as_raw_handle() as HANDLE,
        &intent_name,
        FILE_READ_ATTRIBUTES | SYNCHRONIZE,
        0,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        FILE_OPEN,
        FILE_SYNCHRONOUS_IO_NONALERT,
    )
    .map_err(MutationFailure::OutcomeUnclear)?;
    intent_file
        .seek(SeekFrom::Start(0))
        .map_err(MutationFailure::OutcomeUnclear)?;
    if !handle_matches_proof(&visible_intent, expected_intent)
        .map_err(MutationFailure::OutcomeUnclear)?
        || read_file_digest_bounded(
            &mut intent_file,
            64 * 1024,
            tr(
                "Quarantäne-Purge-Intent überschreitet die Größenbegrenzung",
                "The quarantine purge intent exceeds the size limit",
            ),
        )
        .map_err(MutationFailure::OutcomeUnclear)?
            != expected_intent_digest
    {
        return Err(MutationFailure::OutcomeUnclear(io::Error::other(tr(
            "Quarantäne-Purge-Intent wurde während des Leerens ausgetauscht oder verändert",
            "The quarantine purge intent was replaced or changed while the run was being emptied",
        ))));
    }
    if !run.is_current().map_err(MutationFailure::OutcomeUnclear)? {
        return Err(MutationFailure::OutcomeUnclear(io::Error::other(tr(
            "Quarantänelauf wurde während des Leerens ausgetauscht",
            "The quarantine run was replaced while being emptied",
        ))));
    }
    Ok(())
}

pub(crate) fn verify_bound_quarantine_run_empty(
    outer_root: Option<&RootHandle>,
    run_root: &Path,
    expected_run_root: &LocalRootIdentity,
    intent: &Path,
    expected_intent: &ProofListEntry,
    expected_intent_digest: [u8; 32],
) -> Result<(), crate::vfs::MutationFailure> {
    use crate::vfs::MutationFailure;

    let run = match outer_root {
        Some(root) => RootHandle::open_beneath(root, run_root),
        None => RootHandle::open(run_root),
    }
    .map_err(MutationFailure::Unchanged)?;
    if !run.matches_root_identity(expected_run_root) {
        return Err(MutationFailure::Unchanged(io::Error::new(
            io::ErrorKind::AlreadyExists,
            tr(
                "Geclaimter Quarantänelauf wurde vor dem Leerheitsbeleg ausgetauscht",
                "The claimed quarantine run was replaced before checking that it was empty",
            ),
        )));
    }
    let remaining = enumerate_dir_handle(&run.directory).map_err(MutationFailure::Unchanged)?;
    if !remaining.is_empty() {
        return Err(MutationFailure::Unchanged(io::Error::new(
            io::ErrorKind::DirectoryNotEmpty,
            tr(
                "Quarantänelauf enthält noch Einträge",
                "The quarantine run still contains items",
            ),
        )));
    }
    let (intent_parent, intent_name) =
        open_parent_from(outer_root, intent).map_err(MutationFailure::Unchanged)?;
    let intent_handle = nt_open_relative(
        intent_parent.as_raw_handle() as HANDLE,
        &intent_name,
        FILE_READ_DATA | FILE_READ_ATTRIBUTES | STANDARD_RIGHTS_READ | SYNCHRONIZE,
        0,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        FILE_OPEN,
        FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT,
    )
    .map_err(MutationFailure::Unchanged)?;
    if !handle_matches_proof(&intent_handle, expected_intent).map_err(MutationFailure::Unchanged)? {
        return Err(MutationFailure::Unchanged(io::Error::new(
            io::ErrorKind::AlreadyExists,
            tr(
                "Quarantäne-Purge-Intent wurde vor dem Leerheitsbeleg ausgetauscht",
                "The quarantine purge intent was replaced before checking that the run was empty",
            ),
        )));
    }
    let mut intent_file = File::from(intent_handle);
    if read_file_digest_bounded(
        &mut intent_file,
        64 * 1024,
        tr(
            "Quarantäne-Purge-Intent überschreitet die Größenbegrenzung",
            "The quarantine purge intent exceeds the size limit",
        ),
    )
    .map_err(MutationFailure::Unchanged)?
        != expected_intent_digest
    {
        return Err(MutationFailure::Unchanged(io::Error::new(
            io::ErrorKind::AlreadyExists,
            tr(
                "Quarantäne-Purge-Intent wurde vor dem Leerheitsbeleg verändert",
                "The quarantine purge intent changed before checking that the run was empty",
            ),
        )));
    }
    if !run.is_current().map_err(MutationFailure::Unchanged)? {
        return Err(MutationFailure::Unchanged(io::Error::new(
            io::ErrorKind::AlreadyExists,
            tr(
                "Quarantänelauf wurde während des Leerheitsbelegs ausgetauscht",
                "The quarantine run was replaced while checking that it was empty",
            ),
        )));
    }
    Ok(())
}

#[allow(dead_code)]
fn _status_anchor() {
    let _ = (
        ERROR_ACCESS_DENIED,
        ERROR_ALREADY_EXISTS,
        ERROR_DIR_NOT_EMPTY,
        ERROR_FILE_EXISTS,
        ERROR_PATH_NOT_FOUND,
        ERROR_SHARING_VIOLATION,
        STATUS_SHARING_VIOLATION,
    );
}
