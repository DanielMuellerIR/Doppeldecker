use super::{Cancel, COPY_BUFFER_BYTES, DELTA_WRITTEN_BYTES, MIN_DELTA_BYTES};
use crate::{LocalRealRun, OperationQueue, SyncMode, SyncOptions};
use std::fs::{self, File, Permissions};
use std::os::unix::fs::{FileExt, MetadataExt, PermissionsExt};
use std::path::PathBuf;
use tempfile::TempDir;

thread_local! {
    static READBACK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = std::cell::RefCell::new(None);
    static FLUSH: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = std::cell::RefCell::new(None);
}

pub(super) fn during_readback() {
    if let Some(hook) = READBACK.take() {
        hook();
    }
}

pub(super) fn during_flush() {
    if let Some(hook) = FLUSH.take() {
        hook();
    }
}

struct Fixture {
    area: TempDir,
    source: PathBuf,
    target: PathBuf,
    queue: OperationQueue,
}

impl Fixture {
    fn new() -> Self {
        let area = tempfile::Builder::new()
            .permissions(Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        let root = area.path().canonicalize().unwrap();
        let source = root.join("quelle/image");
        let target = root.join("ziel/image");
        fs::create_dir(source.parent().unwrap()).unwrap();
        fs::create_dir(target.parent().unwrap()).unwrap();
        fs::set_permissions(target.parent().unwrap(), Permissions::from_mode(0o700)).unwrap();
        let payload = vec![0x4c; MIN_DELTA_BYTES as usize];
        fs::write(&source, &payload).unwrap();
        fs::write(&target, &payload).unwrap();
        fs::set_permissions(&source, Permissions::from_mode(0o640)).unwrap();
        filetime::set_file_mtime(
            &target,
            filetime::FileTime::from_unix_time(1_600_000_000, 0),
        )
        .unwrap();
        let source_file = File::options().write(true).open(&source).unwrap();
        source_file.write_all_at(b"neu", 13).unwrap();
        source_file
            .write_all_at(b"neu", MIN_DELTA_BYTES / 2 + 19)
            .unwrap();
        let queue = OperationQueue::open(root.join("operations-queue.json")).unwrap();
        DELTA_WRITTEN_BYTES.set(0);
        Self {
            area,
            source,
            target,
            queue,
        }
    }

    fn prepare(&self) -> LocalRealRun {
        let prepared = crate::prepare_local_sync_run_for_queue(
            &self.queue,
            self.source.parent().unwrap(),
            self.target.parent().unwrap(),
            SyncOptions {
                mode: SyncMode::Update,
                ..SyncOptions::default()
            },
            None,
        )
        .unwrap();
        assert_eq!(prepared.preview().plan.update_count, 1);
        prepared.confirm(true).unwrap()
    }

    fn assert_only_target(&self) {
        let entries = fs::read_dir(self.target.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<Vec<_>>();
        assert_eq!(entries.as_slice(), std::slice::from_ref(&self.target));
    }
}

#[test]
fn delta_sync_schreibt_nur_abweichende_bloecke_und_sichert_alte_version() {
    let fixture = Fixture::new();
    let area = fixture.area.path().canonicalize().unwrap();
    let mount = crate::local_fs::RootHandle::open(&area)
        .unwrap()
        .current_mount_identity()
        .unwrap();
    let previous = fs::read(&fixture.target).unwrap();
    let old_inode = fs::metadata(&fixture.target).unwrap().ino();
    let stats = fixture
        .prepare()
        .execute(&Cancel::new(), &mut |_| {})
        .unwrap();

    let writes = DELTA_WRITTEN_BYTES.get();
    match mount.fs_type.as_str() {
        "apfs" | "0x9123683e" => assert_eq!(writes, 2 * COPY_BUFFER_BYTES as u64),
        // XFS kann mit oder ohne Reflink formatiert sein.
        "0x58465342" => assert!(writes == 0 || writes == 2 * COPY_BUFFER_BYTES as u64),
        _ => assert_eq!(writes, 0),
    }
    eprintln!(
        "Dateisystem {}: {writes} Delta-Datenwrites für {MIN_DELTA_BYTES} Dateibytes",
        mount.fs_type
    );
    let saved = PathBuf::from(stats.quarantine.unwrap()).join("image");
    assert_eq!(fs::read(&saved).unwrap(), previous);
    assert_eq!(fs::metadata(&saved).unwrap().ino(), old_inode);
    let target = fs::metadata(&fixture.target).unwrap();
    let source = fs::metadata(&fixture.source).unwrap();
    assert_ne!(target.ino(), old_inode);
    assert_eq!(target.mode() & 0o777, source.mode() & 0o777);
    assert_eq!(target.mtime(), source.mtime());
    #[cfg(target_os = "macos")]
    assert!(target.created().unwrap() > fs::metadata(&saved).unwrap().created().unwrap());
    assert_eq!(
        fs::read(&fixture.target).unwrap(),
        fs::read(&fixture.source).unwrap()
    );
    assert!(stats.temp_recovery_paths.is_empty());
    fixture.assert_only_target();
}

#[test]
#[cfg(target_os = "macos")]
fn apfs_delta_sync_verwendet_vollkopie_bei_alten_xattrs() {
    let fixture = Fixture::new();
    let name = "user.doppeldecker-test";
    let target = File::open(&fixture.target).unwrap();
    rustix::fs::fsetxattr(&target, name, b"alt", rustix::fs::XattrFlags::empty()).unwrap();
    let previous_attributes = crate::local_fs::read_xattrs(&fixture.target).unwrap();
    let stats = fixture
        .prepare()
        .execute(&Cancel::new(), &mut |_| {})
        .unwrap();
    assert_eq!(DELTA_WRITTEN_BYTES.get(), 0);
    assert_eq!(
        fs::read(&fixture.target).unwrap(),
        fs::read(&fixture.source).unwrap()
    );
    assert!(crate::local_fs::read_xattrs(&fixture.target)
        .unwrap()
        .iter()
        .all(|attribute| attribute.name != name.as_bytes()));
    let saved = PathBuf::from(stats.quarantine.unwrap()).join("image");
    assert_eq!(
        crate::local_fs::read_xattrs(&saved).unwrap(),
        previous_attributes
    );
    fixture.assert_only_target();
}

#[test]
fn delta_sync_abbruch_erhaelt_zieldatei_und_entfernt_temp() {
    let fixture = Fixture::new();
    let previous = fs::read(&fixture.target).unwrap();
    let cancel = Cancel::new();
    let stats = fixture
        .prepare()
        .execute(&cancel, &mut |progress| {
            if progress.bytes_done >= COPY_BUFFER_BYTES as u64 {
                cancel.cancel();
            }
        })
        .unwrap();
    assert!(stats.cancelled);
    assert!(stats.quarantine.is_none());
    assert!(stats.temp_recovery_paths.is_empty());
    assert_eq!(fs::read(&fixture.target).unwrap(), previous);
    fixture.assert_only_target();
}

#[test]
fn delta_sync_stoppt_bei_zieldrift_waehrend_der_uebertragung() {
    let fixture = Fixture::new();
    let original = fs::metadata(&fixture.target).unwrap();
    let mut changed = false;
    let error = fixture
        .prepare()
        .execute(&Cancel::new(), &mut |progress| {
            if !changed && progress.bytes_done >= COPY_BUFFER_BYTES as u64 {
                let file = File::options().write(true).open(&fixture.target).unwrap();
                file.write_all_at(b"extern", 0).unwrap();
                filetime::set_file_mtime(
                    &fixture.target,
                    filetime::FileTime::from_unix_time(original.mtime() + 1, 0),
                )
                .unwrap();
                changed = true;
            }
        })
        .unwrap_err();
    assert!(changed);
    assert_eq!(crate::error_code(&error), crate::ErrorCode::PlanDrift);
    assert_eq!(fs::metadata(&fixture.target).unwrap().ino(), original.ino());
    assert_eq!(&fs::read(&fixture.target).unwrap()[..6], b"extern");
    fixture.assert_only_target();
}

#[test]
#[cfg(target_os = "macos")]
fn delta_quellwachstum_beim_ruecklesen_erhaelt_ziel() {
    let fixture = Fixture::new();
    if crate::local_fs::RootHandle::open(fixture.area.path())
        .unwrap()
        .current_mount_identity()
        .unwrap()
        .fs_type
        != "apfs"
    {
        return;
    }
    let previous = fs::read(&fixture.target).unwrap();
    let source = fixture.source.clone();
    READBACK.set(Some(Box::new(move || {
        File::options()
            .write(true)
            .open(source)
            .unwrap()
            .set_len(MIN_DELTA_BYTES + 1)
            .unwrap();
    })));
    let error = fixture
        .prepare()
        .execute(&Cancel::new(), &mut |_| {})
        .unwrap_err();
    assert_eq!(crate::error_code(&error), crate::ErrorCode::PlanDrift);
    assert_eq!(fs::read(&fixture.target).unwrap(), previous);
    fixture.assert_only_target();
}

#[test]
#[cfg(target_os = "macos")]
fn delta_abbruch_beim_flush_erhaelt_ziel() {
    let fixture = Fixture::new();
    if crate::local_fs::RootHandle::open(fixture.area.path())
        .unwrap()
        .current_mount_identity()
        .unwrap()
        .fs_type
        != "apfs"
    {
        return;
    }
    let previous = fs::read(&fixture.target).unwrap();
    let cancel = Cancel::new();
    let trigger = cancel.clone();
    FLUSH.set(Some(Box::new(move || trigger.cancel())));
    let stats = fixture.prepare().execute(&cancel, &mut |_| {}).unwrap();
    assert!(stats.cancelled);
    assert!(stats.quarantine.is_none());
    assert_eq!(fs::read(&fixture.target).unwrap(), previous);
    fixture.assert_only_target();
}
