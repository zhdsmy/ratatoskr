//! Private files written atomically: a temporary file in the same
//! directory, fsync, rename. Readers never see a half-written file.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

/// Numbers the temporary files of this process.
static SEQ: AtomicU64 = AtomicU64::new(0);

/// Writes `data` to `path` with `mode`, atomically. Each call writes its
/// own temporary file, so concurrent writers never share one.
///
/// # Errors
/// Any I/O failure; the old file stays in place.
pub fn write_atomic(path: &Path, data: &[u8], mode: u32) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no parent directory"))?;
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?;
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(".{}.tmp{}.{seq}", name.to_string_lossy(), std::process::id()));
    let result = (|| {
        let mut file = OpenOptions::new().write(true).create_new(true).mode(mode).open(&tmp)?;
        // `mode` passes through the umask on creation.
        file.set_permissions(fs::Permissions::from_mode(mode))?;
        file.write_all(data)?;
        file.sync_all()?;
        fs::rename(&tmp, path)?;
        if let Ok(d) = File::open(dir) {
            let _ = d.sync_all();
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Creates `path` and its missing parents, all with `mode`; sets `mode` on
/// `path` even when it exists.
///
/// # Errors
/// Creation or chmod failed.
pub fn ensure_dir(path: &Path, mode: u32) -> io::Result<()> {
    // Missing parents get `mode` too. `create_dir_all` would leave them to
    // the umask, which is 0 in a router shell and under the software center.
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty() && !p.exists()) {
        ensure_dir(parent, mode)?;
    }
    match fs::create_dir(path) {
        Err(e) if !(e.kind() == io::ErrorKind::AlreadyExists && path.is_dir()) => return Err(e),
        _ => {}
    }
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

/// Creates a directory shared with other software (`/tmp/upload`) with
/// `mode` when it is missing. An existing one keeps its owner and mode:
/// it is only checked to be a directory we can write into.
///
/// # Errors
/// Creation failed, or the existing path is no writable directory.
pub fn ensure_shared_dir(path: &Path, mode: u32) -> io::Result<()> {
    match fs::create_dir(path) {
        Ok(()) => return fs::set_permissions(path, fs::Permissions::from_mode(mode)),
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
        Err(_) => {}
    }
    if !path.is_dir() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, "not a directory"));
    }
    use rustix::fs::Access;
    rustix::fs::access(path, Access::WRITE_OK | Access::EXEC_OK).map_err(io::Error::from)
}

/// Reads a file that may be missing: `Ok(None)` then.
///
/// # Errors
/// Any error other than "not found".
pub fn read_optional(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(data) => Ok(Some(data)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_private_write() {
        let dir = std::env::temp_dir().join(format!("ratatoskr-fsx-{}", std::process::id()));
        ensure_dir(&dir, 0o700).unwrap();
        let path = dir.join("config.json");
        write_atomic(&path, b"one", 0o600).unwrap();
        write_atomic(&path, b"two", 0o600).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(read_optional(&dir.join("missing")).unwrap(), None);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1, "no temporary file left");
        let nested = dir.join("home/.ssh");
        ensure_dir(&nested, 0o700).unwrap();
        ensure_dir(&nested, 0o700).unwrap();
        for d in [dir.join("home"), nested] {
            assert_eq!(
                fs::metadata(&d).unwrap().permissions().mode() & 0o777,
                0o700,
                "{}",
                d.display()
            );
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_shared_dir_keeps_its_mode() {
        let dir = std::env::temp_dir().join(format!("ratatoskr-fsx-shared-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        ensure_shared_dir(&dir, 0o755).unwrap();
        assert_eq!(fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o755);
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o777)).unwrap();
        ensure_shared_dir(&dir, 0o755).unwrap();
        assert_eq!(
            fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o777,
            "an existing shared directory is not chmodded"
        );
        let file = dir.join("file");
        fs::write(&file, b"x").unwrap();
        assert!(ensure_shared_dir(&file, 0o755).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn concurrent_writers_publish_whole_files() {
        let dir = std::env::temp_dir().join(format!("ratatoskr-fsx-race-{}", std::process::id()));
        ensure_dir(&dir, 0o700).unwrap();
        let path = dir.join("status.json");
        let payloads: Vec<Vec<u8>> = (1..=4u8).map(|i| vec![b'a' + i; usize::from(i) * 4096]).collect();
        write_atomic(&path, &payloads[0], 0o644).unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reader = {
            let (path, payloads, stop) = (path.clone(), payloads.clone(), std::sync::Arc::clone(&stop));
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let data = fs::read(&path).unwrap();
                    assert!(payloads.contains(&data), "torn read of {} bytes", data.len());
                }
            })
        };
        let writers: Vec<_> = payloads
            .iter()
            .cloned()
            .map(|data| {
                let path = path.clone();
                std::thread::spawn(move || {
                    for _ in 0..200 {
                        write_atomic(&path, &data, 0o644).unwrap();
                    }
                })
            })
            .collect();
        for w in writers {
            w.join().unwrap();
        }
        stop.store(true, Ordering::Relaxed);
        reader.join().unwrap();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1, "no temporary file left");
        fs::remove_dir_all(&dir).unwrap();
    }
}
