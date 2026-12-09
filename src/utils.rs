//! Utilities.
//!
//! This module defines the atomic file write every file the crate materializes goes through,
//! which is the only utility not needing a wallet: the wallet ones are in
//! [`crate::wallet::utils`].

use super::*;

/// Make a newly created file's directory entry durable.
///
/// [`File::sync_all`](fs::File::sync_all) covers a file's own data and metadata but not the entry
/// that names it, so without this a freshly created file can still vanish on power loss.
#[cfg(not(target_os = "windows"))]
pub(crate) fn sync_dir<P: AsRef<Path>>(dir: P) -> Result<(), io::Error> {
    fs::File::open(dir)?.sync_all()
}

/// Windows cannot open a directory as a file and offers no portable equivalent, so the directory
/// entry is left to the filesystem's own ordering there.
#[cfg(target_os = "windows")]
pub(crate) fn sync_dir<P: AsRef<Path>>(_dir: P) -> Result<(), io::Error> {
    Ok(())
}

/// Create one directory and sync its entry in an existing, durable parent.
///
/// Existing entries are synced again so retries cannot skip a failed sync. Directories are
/// left in place on failure, as another caller may already be using them.
#[cfg(feature = "wallet")]
pub(crate) fn create_dir_synced(dir: &Path) -> Result<(), io::Error> {
    let parent = dir.parent().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "directory must have a parent")
    })?;
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    match fs::create_dir(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists && dir.is_dir() => {}
        Err(e) => return Err(e),
    }
    sync_dir(parent)
}

/// Atomically materialize a file at `path`.
///
/// The `write` closure writes to a temporary file in the same directory, which
/// is then fsynced and renamed into place. Since `rename` is atomic on a
/// single filesystem, a reader (or a crash) never observes a partially-written
/// file. File and directory syncs make the result durable across a power loss on platforms
/// supporting directory syncs. The caller must have already created and made the parent
/// directory durable.
/// A `path` which is a symlink is followed, so the file it points to is the one replaced, and the
/// new file is given the permissions of the one it replaces, as a caller may be writing a file of
/// its own, with its own mode, through a path of its choosing.
/// A file that replaces none keeps the permissions `write` gave to the temporary file, except on
/// Windows, where it's never left read-only (e.g. when copied from a read-only file), as a
/// read-only file may not be replaceable there.
pub(crate) fn atomic_write_with<F>(path: &Path, write: F) -> Result<(), Error>
where
    F: FnOnce(&Path) -> Result<(), Error>,
{
    // canonicalizing resolves a symlink (and only works on an existing file, so a new one is
    // written at the path as given)
    let resolved = fs::canonicalize(path).ok();
    let path = resolved.as_deref().unwrap_or(path);
    let parent = file_parent(path)?;
    let permissions = fs::metadata(path).ok().map(|m| m.permissions());
    let tmp = atomic_tmp_path(path)?;
    // drop any temp file leaked by an earlier crash
    let _ = fs::remove_file(&tmp);
    if let Err(e) = write(&tmp) {
        // don't leave a partial temp file behind (best-effort)
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    #[cfg(target_os = "windows")]
    {
        // a temporary file copied from a read-only one (fs::copy) is read-only as well, which
        // prevents the writable open needed for sync_all. The flag is not put back on a new file:
        // Windows may refuse to replace a read-only file, so the next write to the same path
        // could fail
        let mut tmp_permissions = fs::metadata(&tmp)?.permissions();
        if tmp_permissions.readonly() {
            tmp_permissions.set_readonly(false);
            fs::set_permissions(&tmp, tmp_permissions)?;
        }
    }
    // Windows requires write access for sync_all. Open before restoring the permissions of the
    // replaced file, which may remove write access; elsewhere read access also allows syncing
    // read-only copies
    let tmp_file = fs::OpenOptions::new()
        .read(true)
        .write(cfg!(target_os = "windows"))
        .open(&tmp)?;
    if let Some(permissions) = permissions {
        fs::set_permissions(&tmp, permissions)?;
    }
    // fsync the temp file contents before making them visible
    tmp_file.sync_all()?;
    drop(tmp_file);
    fs::rename(&tmp, path)?;
    // fsync the parent directory so the rename entry itself is durable (a no-op on Windows, where
    // a directory can't be opened as a file: the data is already fsynced and only the durability
    // of the rename across a power loss is left to the filesystem)
    sync_dir(parent)?;
    Ok(())
}

/// The directory the file at `path` is in, which is the current one if `path` names a file with no
/// directory part (`path.parent()` is empty then, which no file operation accepts).
fn file_parent(path: &Path) -> Result<&Path, Error> {
    match path.parent() {
        Some(parent) if parent.as_os_str().is_empty() => Ok(Path::new(".")),
        Some(parent) => Ok(parent),
        None => Err(Error::Internal {
            details: format!("cannot atomically write {path:?}: no parent directory"),
        }),
    }
}

/// The temporary file `atomic_write_with` stages `path` in before renaming it into place.
///
/// Exposed so a loader can recover a temp file left behind by a crash between the write and the
/// rename.
pub(crate) fn atomic_tmp_path(path: &Path) -> Result<PathBuf, Error> {
    let parent = file_parent(path)?;
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| Error::Internal {
            details: format!("cannot atomically write {path:?}: invalid file name"),
        })?;
    Ok(parent.join(format!(".{file_name}.tmp")))
}

/// Atomically write `bytes` to `path`.
#[cfg(feature = "wallet")]
pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    atomic_write_with(path, |tmp| Ok(fs::write(tmp, bytes)?))
}

#[cfg(all(test, feature = "wallet"))]
mod tests {
    use super::*;

    #[test]
    fn test_atomic_write() {
        let dir = tempfile::tempdir().unwrap();
        // directory initialization is separate from writing files into it
        let path = dir.path().join("sub/f.bin");
        create_dir_synced(path.parent().unwrap()).unwrap();
        atomic_write(&path, b"hello").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"hello");
        // overwrites cleanly
        atomic_write(&path, b"world!!").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"world!!");
        // no temp file is left behind
        let tmp = path.parent().unwrap().join(".f.bin.tmp");
        assert!(!tmp.exists());
        // a failing write leaves the previous file intact and no partial temp file behind
        let res = atomic_write_with(&path, |tmp| {
            fs::write(tmp, b"partial")?;
            Err(Error::Internal {
                details: s!("write failed"),
            })
        });
        assert!(matches!(res, Err(Error::Internal { .. })));
        assert_eq!(fs::read(&path).unwrap(), b"world!!");
        assert!(!tmp.exists());
    }

    #[cfg(unix)]
    #[test]
    fn atomic_write_follows_symlink_and_preserves_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        fs::write(&target, b"before").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();
        let links = dir.path().join("links");
        fs::create_dir(&links).unwrap();
        let link = links.join("link");
        symlink("../target", &link).unwrap();

        atomic_write(&link, b"after").unwrap();

        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read(&target).unwrap(), b"after");
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o640
        );
    }

    #[test]
    fn atomic_write_from_read_only_file() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        fs::write(&source, b"after").unwrap();
        let permissions = fs::metadata(&source).unwrap().permissions();
        // read-only files may not be deletable on Windows, so restore the permissions for the
        // cleanup of the directory, whatever the outcome of the test
        let _guard = RestorePermissions(&source, permissions.clone());
        let mut read_only = permissions.clone();
        read_only.set_readonly(true);
        fs::set_permissions(&source, read_only).unwrap();
        let copy_source = |path: &Path| {
            atomic_write_with(path, |tmp| {
                fs::copy(&source, tmp)?;
                Ok(())
            })
        };

        // a new file: the temp file is a read-only copy. Windows may refuse to replace a read-only
        // file, so there the new file is writable, while elsewhere it keeps the permissions of the
        // copy
        let path = dir.path().join("f.bin");
        let _path_guard = RestorePermissions(&path, permissions.clone());
        copy_source(&path).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"after");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().readonly(),
            cfg!(not(target_os = "windows"))
        );
        // the same path can be written again (e.g. the same media file copied twice)
        copy_source(&path).unwrap();
        atomic_write(&path, b"updated").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"updated");
        // the file keeps the permissions of the one it replaces
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().readonly(),
            cfg!(not(target_os = "windows"))
        );
        assert!(!atomic_tmp_path(&path).unwrap().exists());

        // an existing writable file: its permissions take precedence over the ones of the
        // read-only temp file
        let writable = dir.path().join("writable.bin");
        fs::write(&writable, b"before").unwrap();
        copy_source(&writable).unwrap();
        assert_eq!(fs::read(&writable).unwrap(), b"after");
        assert!(!fs::metadata(&writable).unwrap().permissions().readonly());

        // a temp file that is writable already (the only case on Windows needing no change to
        // its permissions) gives a writable file
        let plain = dir.path().join("plain.bin");
        atomic_write(&plain, b"data").unwrap();
        atomic_write(&plain, b"more data").unwrap();
        assert_eq!(fs::read(&plain).unwrap(), b"more data");
        assert!(!fs::metadata(&plain).unwrap().permissions().readonly());
    }

    #[test]
    fn writes_require_an_initialized_parent() {
        let dir = tempfile::tempdir().unwrap();
        let missing_parent = dir.path().join("missing");
        assert_eq!(
            create_dir_synced(&missing_parent.join("child"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
        assert!(matches!(
            atomic_write(&missing_parent.join("f.bin"), b"data"),
            Err(Error::IO { .. })
        ));
        assert!(!missing_parent.exists());
    }

    #[cfg(unix)]
    #[test]
    fn existing_directory_is_synced() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("existing");
        fs::create_dir(&existing).unwrap();
        let permissions = fs::metadata(dir.path()).unwrap().permissions();
        let _guard = RestorePermissions(dir.path(), permissions);
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o311)).unwrap();
        // privileged users can still read directories without read permission
        if fs::File::open(dir.path()).is_ok() {
            return;
        }
        let result = create_dir_synced(&existing);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    }
}
