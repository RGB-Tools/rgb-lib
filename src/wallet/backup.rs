use super::*;

const BACKUP_BUFFER_LEN_ENCRYPT: usize = 239; // 255 max, leaving 16 for the checksum
const BACKUP_BUFFER_LEN_DECRYPT: usize = BACKUP_BUFFER_LEN_ENCRYPT + 16;
const BACKUP_KEY_LENGTH: usize = 32;
const BACKUP_NONCE_LENGTH: usize = 19;
const BACKUP_VERSION: u8 = 1;

pub(crate) struct BackupPaths {
    encrypted: PathBuf,
    pub(crate) backup_pub_data: PathBuf,
    pub(crate) tempdir: TempDir,
    zip: PathBuf,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ScryptParams {
    log_n: u8,
    r: u32,
    p: u32,
    len: usize,
}

impl ScryptParams {
    pub(crate) fn new(log_n: Option<u8>, r: Option<u32>, p: Option<u32>) -> ScryptParams {
        ScryptParams {
            log_n: log_n.unwrap_or(Params::RECOMMENDED_LOG_N),
            r: r.unwrap_or(Params::RECOMMENDED_R),
            p: p.unwrap_or(Params::RECOMMENDED_P),
            len: BACKUP_KEY_LENGTH,
        }
    }
}

impl Default for ScryptParams {
    fn default() -> ScryptParams {
        ScryptParams::new(None, None, None)
    }
}

impl TryInto<Params> for ScryptParams {
    type Error = Error;

    fn try_into(self: ScryptParams) -> Result<Params, Error> {
        Params::new_with_output_len(self.log_n, self.r, self.p, self.len).map_err(|e| {
            Error::Internal {
                details: format!("invalid params {e}"),
            }
        })
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct BackupPubData {
    scrypt_params: ScryptParams,
    salt: String,
    nonce: String,
    pub(crate) version: u8,
}

impl BackupPubData {
    fn nonce(&self) -> Result<[u8; BACKUP_NONCE_LENGTH], InternalError> {
        let nonce_bytes = self.nonce.as_bytes();
        nonce_bytes[0..BACKUP_NONCE_LENGTH]
            .try_into()
            .map_err(|_| InternalError::Unexpected)
    }
}

pub trait WalletBackup: WalletCore {
    /// For now setting the scrypt params is done only for testing purposes,
    /// a few details should be refined before allowing to set this in the public API:
    /// - Which parameters should we allow users to change? Should we set sensible minimums?
    /// - Can we guarantee old backups can always be recovered in the future?
    fn backup_customize(
        &self,
        backup_path: &str,
        password: &str,
        scrypt_params: Option<ScryptParams>,
    ) -> Result<(), Error> {
        let txn = self.database().begin_transaction()?;
        let prev_backup_info = self.update_backup_info(&txn, true)?;
        txn.commit()?;
        match self.backup_raw(backup_path, password, scrypt_params) {
            Ok(()) => Ok(()),
            Err(e) => {
                error!(self.logger(), "Error during backup: {e:?}");
                let txn = self.database().begin_transaction()?;
                if let Some(prev_backup_info) = prev_backup_info {
                    let mut prev_backup_info: DbBackupInfoActMod = prev_backup_info.into();
                    // Model conversion marks fields unchanged; force the timestamp to be restored.
                    prev_backup_info.last_backup_timestamp.reset();
                    txn.update_backup_info(&mut prev_backup_info)?;
                } else {
                    txn.del_backup_info()?;
                }
                txn.commit()?;
                Err(e)
            }
        }
    }

    fn backup_raw(
        &self,
        backup_path: &str,
        password: &str,
        scrypt_params: Option<ScryptParams>,
    ) -> Result<(), Error> {
        // setup
        info!(self.logger(), "starting backup...");
        let backup_file = PathBuf::from(&backup_path);
        if backup_file.exists() {
            Err(Error::FileAlreadyExists {
                path: backup_path.to_string(),
            })?;
        }
        let tmp_base_path = get_parent_path(&backup_file)?;
        let files = get_backup_paths(&tmp_base_path)?;
        let scrypt_params = scrypt_params.unwrap_or_default();
        let salt: String = rand::rng()
            .sample_iter(&Alphanumeric)
            .take(24)
            .map(char::from)
            .collect();
        let str_params = serde_json::to_string(&scrypt_params).map_err(InternalError::from)?;
        debug!(
            self.logger(),
            "using generated scrypt params: {}", str_params
        );
        let nonce: String = rand::rng()
            .sample_iter(&Alphanumeric)
            .take(BACKUP_NONCE_LENGTH)
            .map(char::from)
            .collect();
        debug!(self.logger(), "using generated nonce: {}", &nonce);
        let backup_pub_data = BackupPubData {
            scrypt_params,
            salt,
            nonce,
            version: BACKUP_VERSION,
        };

        // create zip archive of wallet data
        debug!(
            self.logger(),
            "\nzipping {:?} to {:?}",
            &self.wallet_dir(),
            &files.zip
        );
        zip_dir(self.wallet_dir(), &files.zip, true, self.logger())?;

        // encrypt the backup file
        debug!(
            self.logger(),
            "\nencrypting {:?} to {:?}", &files.zip, &files.encrypted
        );
        encrypt_file(&files.zip, &files.encrypted, password, &backup_pub_data)?;

        // add backup nonce + salt + version to final zip file
        fs::write(
            files.backup_pub_data,
            serde_json::to_string(&backup_pub_data).unwrap(),
        )?;
        debug!(
            self.logger(),
            "\nzipping {:?} to {:?}", &files.tempdir, &backup_file
        );
        zip_dir(
            &PathBuf::from(files.tempdir.path()),
            &backup_file,
            false,
            self.logger(),
        )?;

        info!(self.logger(), "backup completed");
        Ok(())
    }

    fn get_backup_info(&self, txn: &DbTxn) -> Result<bool, Error> {
        Ok(if let Some(backup_info) = txn.get_backup_info()? {
            backup_info
                .last_operation_timestamp
                .parse::<i128>()
                .unwrap()
                > backup_info.last_backup_timestamp.parse::<i128>().unwrap()
        } else {
            false
        })
    }

    fn update_backup_info_with_op_idx(
        &self,
        txn: &DbTxn,
        doing_backup: bool,
        last_processed_operation_idx: Option<i32>,
    ) -> Result<Option<DbBackupInfo>, Error> {
        let now = ActiveValue::Set(now().unix_timestamp_nanos().to_string());
        let last_processed_operation_idx = if last_processed_operation_idx.is_some() {
            ActiveValue::Set(last_processed_operation_idx)
        } else {
            ActiveValue::NotSet
        };
        Ok(if let Some(backup_info) = txn.get_backup_info()? {
            let prev_backup_info = backup_info.clone();
            let mut backup_info: DbBackupInfoActMod = backup_info.into();
            if doing_backup {
                backup_info.last_backup_timestamp = now;
            } else {
                backup_info.last_operation_timestamp = now;
            }
            backup_info.last_processed_operation_idx = last_processed_operation_idx;
            txn.update_backup_info(&mut backup_info)?;
            Some(prev_backup_info)
        } else {
            let (last_backup_timestamp, last_operation_timestamp) = if doing_backup {
                (now, ActiveValue::Set(s!("0")))
            } else {
                (ActiveValue::Set(s!("0")), now)
            };
            let backup_info = DbBackupInfoActMod {
                last_backup_timestamp,
                last_operation_timestamp,
                last_processed_operation_idx,
                ..Default::default()
            };
            txn.set_backup_info(backup_info)?;
            None
        })
    }

    fn update_backup_info(
        &self,
        txn: &DbTxn,
        doing_backup: bool,
    ) -> Result<Option<DbBackupInfo>, Error> {
        self.update_backup_info_with_op_idx(txn, doing_backup, None)
    }
}

/// Restore a backup from the given file and password to the provided target directory.
///
/// Failed extractions are discarded. If the restoring process exits before completion, restoring
/// again recovers the interrupted work. This does not guarantee durability after power loss.
///
/// Returns [`Error::WalletAlreadyOpen`] if another instance owns the destination wallet directory,
/// even if it already contains wallet data. An unlocked destination containing wallet data returns
/// [`Error::WalletDirAlreadyExists`].
/// Returns [`Error::FingerprintMismatch`] if an archived manifest names a different wallet.
pub fn restore_backup(backup_path: &str, password: &str, target_dir: &str) -> Result<(), Error> {
    // setup
    fs::create_dir_all(target_dir)?;
    let log_dir = Path::new(&target_dir);
    let log_name = format!("restore_{}", now().unix_timestamp());
    let (logger, _logger_guard) = setup_logger(log_dir, Some(&log_name))?;
    info!(logger, "starting restore...");
    let backup_file = PathBuf::from(backup_path);
    let tmp_base_path = get_parent_path(&backup_file)?;
    let files = get_backup_paths(&tmp_base_path)?;
    let target_dir_path = PathBuf::from(&target_dir);

    // unpack given zip file and retrieve backup data
    info!(logger, "unzipping {:?}", backup_file);
    unzip(&backup_file, &PathBuf::from(files.tempdir.path()), &logger)?;
    let json_pub_data = fs::read_to_string(files.backup_pub_data)?;
    debug!(logger, "using retrieved backup_pub_data: {}", json_pub_data);
    let backup_pub_data: BackupPubData =
        serde_json::from_str(json_pub_data.as_str()).map_err(InternalError::from)?;
    let version = backup_pub_data.version;
    debug!(logger, "retrieved version: {}", &version);
    if version != BACKUP_VERSION {
        return Err(Error::UnsupportedBackupVersion {
            version: version.to_string(),
        });
    }

    // decrypt backup
    info!(
        logger.clone(),
        "decrypting {:?} to {:?}", files.encrypted, files.zip
    );
    decrypt_file(&files.encrypted, &files.zip, password, &backup_pub_data)?;

    let fingerprint = get_fingerprint_from_zip(&files.zip)?;
    validate_restore_archive(&files.zip, &fingerprint)?;

    // restore files
    info!(
        logger.clone(),
        "unzipping {:?} to {:?}", &files.zip, &target_dir_path
    );
    with_restore_dir(target_dir, &fingerprint, |staging_dir| {
        unzip(&files.zip, staging_dir, &logger)
    })?;

    info!(logger, "restore completed");
    Ok(())
}

fn validate_restore_archive(zip_path: &PathBuf, fingerprint: &str) -> Result<(), Error> {
    #[derive(Deserialize)]
    struct ManifestFingerprint {
        master_fingerprint: String,
    }

    let invalid = || Error::InvalidFilePath {
        file_path: zip_path.to_string_lossy().into_owned(),
    };
    let root = Path::new(fingerprint);
    let mut components = root.components();
    if !matches!(components.next(), Some(std::path::Component::Normal(_)))
        || components.next().is_some()
    {
        return Err(invalid());
    }
    let mut archive = get_zip_archive(zip_path)?;
    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(InternalError::from)?;
        let path = entry.enclosed_name().ok_or_else(invalid)?;
        let Ok(relative) = path.strip_prefix(root) else {
            return Err(invalid());
        };
        if (relative.as_os_str().is_empty() && !entry.is_dir())
            || relative
                .components()
                .any(|c| c == std::path::Component::ParentDir)
            || relative.components().next().is_some_and(|c| {
                c.as_os_str().eq_ignore_ascii_case(WALLET_LOCK_FILE)
                    || c.as_os_str()
                        .eq_ignore_ascii_case(core::WALLET_RESTORE_MARKER)
            })
        {
            return Err(invalid());
        }
        // Older backups may have no manifest. If present, it must identify the directory we lock.
        if path.parent() == Some(root)
            && path
                .file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case(core::WALLET_MANIFEST_FILE))
        {
            let manifest: ManifestFingerprint =
                serde_json::from_reader(entry).map_err(InternalError::from)?;
            if manifest.master_fingerprint != fingerprint {
                return Err(Error::FingerprintMismatch);
            }
        }
    }
    Ok(())
}

fn lock_empty_restore_dir(target_dir: &str, fingerprint: &str) -> Result<fs::File, Error> {
    let (wallet_dir, lock) = core::lock_wallet_dir_for_restore(target_dir, fingerprint, false)?;
    if wallet_dir.join(core::WALLET_RESTORE_MARKER).try_exists()? {
        cleanup_incomplete_restore(&wallet_dir)?;
    }
    // A constructor may have acquired and released the lock after we created the directory.
    for entry in fs::read_dir(&wallet_dir)? {
        if entry?.file_name() != WALLET_LOCK_FILE {
            return Err(Error::WalletDirAlreadyExists {
                path: wallet_dir.to_string_lossy().into_owned(),
            });
        }
    }
    Ok(lock)
}

// Called only under the directory lock, with a marker proving restore began in an empty wallet.
// Keep the marker until all payload files are gone, so failed cleanup still blocks constructors.
fn cleanup_incomplete_restore(wallet_dir: &Path) -> Result<(), Error> {
    for entry in fs::read_dir(wallet_dir)? {
        let entry = entry?;
        if entry.file_name() == WALLET_LOCK_FILE || entry.file_name() == core::WALLET_RESTORE_MARKER
        {
            continue;
        }
        if entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())?;
        } else {
            fs::remove_file(entry.path())?;
        }
    }
    fs::remove_file(wallet_dir.join(core::WALLET_RESTORE_MARKER))?;
    Ok(())
}

fn with_restore_dir(
    target_dir: &str,
    fingerprint: &str,
    restore: impl FnOnce(&Path) -> Result<(), Error>,
) -> Result<(), Error> {
    let wallet_dir = Path::new(target_dir).join(fingerprint);
    create_dir_synced(&wallet_dir)?;
    // Reuse a directory holding nothing or only wallet.lock, after recovering an incomplete
    // restore if necessary. Never remove wallet.lock: another opener could lock a different inode.
    let _lock = lock_empty_restore_dir(target_dir, fingerprint)?;
    let marker = wallet_dir.join(core::WALLET_RESTORE_MARKER);
    fs::File::create_new(&marker)?;
    let result = (|| {
        // Stage inside the locked directory to guarantee the same filesystem, including when
        // the wallet directory is a symlink or mount point. The marker guards recovery if the
        // process exits during extraction or publication; it does not ensure power-loss durability.
        let staging_dir = tempfile::tempdir_in(&wallet_dir)?;
        restore(staging_dir.path())?;
        let staged_wallet = staging_dir.path().join(fingerprint);
        // Preserve the destination lockfile's inode by publishing entries, not the directory.
        for entry in fs::read_dir(&staged_wallet)? {
            let entry = entry?;
            let destination = wallet_dir.join(entry.file_name());
            fs::rename(entry.path(), &destination)?;
        }
        staging_dir.close()?;
        // persist the published names before clearing the incomplete-restore marker
        sync_dir(&wallet_dir)?;
        Ok(())
    })();
    if result.is_err() {
        // Preserve the restore error. If cleanup fails, the marker still blocks constructors and
        // allows a later restore to retry cleanup under the lock.
        let _ = cleanup_incomplete_restore(&wallet_dir);
    } else {
        fs::remove_file(marker)?;
        sync_dir(&wallet_dir)?;
    }
    result
}

pub(crate) fn get_backup_paths(tmp_base_path: &Path) -> Result<BackupPaths, Error> {
    fs::create_dir_all(tmp_base_path)?;
    let tempdir = tempfile::tempdir_in(tmp_base_path)?;
    let encrypted = tempdir.path().join("backup.enc");
    let backup_pub_data = tempdir.path().join("backup.pub_data");
    let zip = tempdir.path().join("backup.zip");
    Ok(BackupPaths {
        encrypted,
        backup_pub_data,
        tempdir,
        zip,
    })
}

fn get_parent_path(file: &Path) -> Result<PathBuf, Error> {
    if let Some(parent) = file.parent() {
        Ok(parent.to_path_buf())
    } else {
        Err(Error::IO {
            details: "provided file path has no parent".to_string(),
        })
    }
}

pub(crate) fn zip_dir(
    path_in: &PathBuf,
    path_out: &PathBuf,
    keep_last_path_component: bool,
    logger: &Logger,
) -> Result<(), Error> {
    // setup
    let writer = fs::File::create(path_out)?;
    let mut zip = ZipWriter::new(writer);
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Zstd);
    let mut buffer = [0u8; 4096];

    // archive
    let prefix = if keep_last_path_component {
        if let Some(parent) = path_in.parent() {
            parent
        } else {
            return Err(Error::Internal {
                details: "no parent directory".to_string(),
            });
        }
    } else {
        path_in
    };
    // a legacy RGB store migration that crashed between retiring the legacy store and deleting it
    // can leave the retired copy behind: skip its whole subtree, the DB holds its data
    let entry_iterator = WalkDir::new(path_in)
        .into_iter()
        .filter_entry(|e| !e.path().ends_with(RGB_RUNTIME_DELETING_DIR));
    for entry in entry_iterator {
        let entry = entry.map_err(std::io::Error::from)?;
        let path = entry.path();
        let name = path.strip_prefix(prefix).map_err(InternalError::from)?;
        let name_str = name.to_str().ok_or_else(|| InternalError::Unexpected)?;
        if path.is_file() {
            if path.ends_with(LOG_FILE)
                || (path.parent() == Some(path_in.as_path())
                    && path.file_name().is_some_and(|n| {
                        n.eq_ignore_ascii_case(WALLET_LOCK_FILE)
                            || n.eq_ignore_ascii_case(core::WALLET_RESTORE_MARKER)
                    }))
            {
                continue;
            }; // skip runtime-only files
            debug!(logger, "adding file {path:?} as {name:?}");
            zip.start_file(name_str, options)
                .map_err(InternalError::from)?;
            let mut f = fs::File::open(path)?;
            loop {
                let read_count = f.read(&mut buffer)?;
                if read_count != 0 {
                    zip.write_all(&buffer[..read_count])?;
                } else {
                    break;
                }
            }
        } else if !name.as_os_str().is_empty() {
            debug!(logger, "adding directory {path:?} as {name:?}");
            zip.add_directory(name_str, options)
                .map_err(InternalError::from)?;
        }
    }

    // finalize
    let mut file = zip.finish().map_err(InternalError::from)?;
    file.flush()?;
    file.sync_all()?;

    Ok(())
}

fn get_zip_archive(zip_path: &PathBuf) -> Result<ZipArchive<fs::File>, Error> {
    let file = fs::File::open(zip_path).map_err(|_| Error::InvalidFilePath {
        file_path: zip_path.to_string_lossy().to_string(),
    })?;
    ZipArchive::new(file).map_err(|_| Error::InvalidFilePath {
        file_path: zip_path.to_string_lossy().to_string(),
    })
}

fn get_fingerprint_from_zip(zip_path: &PathBuf) -> Result<String, Error> {
    let archive = get_zip_archive(zip_path)?;
    let fingerprint = archive
        .name_for_index(0)
        .transpose()
        .map_err(InternalError::from)?
        .unwrap_or_default();
    Ok(fingerprint.to_string().replace("/", ""))
}

pub(crate) fn unzip(zip_path: &PathBuf, path_out: &Path, logger: &Logger) -> Result<(), Error> {
    let mut archive = get_zip_archive(zip_path)?;
    for i in 0..archive.len() {
        let mut file = archive.by_index(i).map_err(InternalError::from)?;
        let outpath = match file.enclosed_name() {
            Some(path) => path_out.join(path),
            None => continue,
        };
        if file.is_dir() {
            debug!(logger, "creating directory {i} as {}", outpath.display());
            fs::create_dir_all(&outpath)?;
        } else {
            debug!(
                logger,
                "extracting file {i} to {} ({} bytes)",
                outpath.display(),
                file.size()
            );
            if let Some(p) = outpath.parent()
                && !p.exists()
            {
                debug!(logger, "creating parent dir {}", p.display());
                fs::create_dir_all(p)?;
            }
            let mut outfile = fs::File::create(&outpath)?;
            io::copy(&mut file, &mut outfile)?;
        }
    }

    Ok(())
}

fn get_cypher_secrets(password: &str, backup_pub_data: &BackupPubData) -> Result<Key, Error> {
    // hash password using scrypt with the provided salt
    let password_bytes = password.as_bytes();
    let salt = Salt::from_b64(&backup_pub_data.salt).map_err(InternalError::from)?;
    let params = backup_pub_data.scrypt_params.clone().try_into()?;
    let mut hash = [0u8; BACKUP_KEY_LENGTH];
    scrypt(password_bytes, salt.as_ref(), &params, &mut hash).map_err(|_| Error::Internal {
        details: s!("failed to derive backup encryption key"),
    })?;

    // get key from password hash
    let key =
        Key::try_from(hash.as_slice()).expect("scrypt output length matches XChaCha20 key size");

    Ok(key)
}

fn stream_be32_nonce(
    prefix: &[u8; BACKUP_NONCE_LENGTH],
    position: u32,
    last_block: bool,
) -> XNonce {
    let mut nonce = [0u8; 24];
    nonce[..BACKUP_NONCE_LENGTH].copy_from_slice(prefix);
    nonce[BACKUP_NONCE_LENGTH..(BACKUP_NONCE_LENGTH + 4)].copy_from_slice(&position.to_be_bytes());
    nonce[BACKUP_NONCE_LENGTH + 4] = u8::from(last_block);
    nonce.into()
}

// A short chunk must mean EOF, not a short read, since it is authenticated as the last chunk.
fn read_backup_chunk(reader: &mut impl Read, buffer: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buffer.len() {
        match reader.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(count) => filled += count,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

fn encrypt_file(
    path_cleartext: &PathBuf,
    path_encrypted: &PathBuf,
    password: &str,
    backup_pub_data: &BackupPubData,
) -> Result<(), Error> {
    let mut source = io::BufReader::new(fs::File::open(path_cleartext)?);
    let mut destination = io::BufWriter::new(fs::File::create(path_encrypted)?);
    encrypt_stream(&mut source, &mut destination, password, backup_pub_data)?;
    destination.flush()?;

    // remove the cleartext source only after all ciphertext has been written successfully
    fs::remove_file(path_cleartext)?;
    Ok(())
}

fn encrypt_stream(
    source: &mut impl Read,
    destination: &mut impl Write,
    password: &str,
    backup_pub_data: &BackupPubData,
) -> Result<(), Error> {
    let key = get_cypher_secrets(password, backup_pub_data)?;

    // - XChacha20Poly1305 is fast and requires no special hardware
    // - files are encrypted chunk-by-chunk to avoid buffering large backups in memory

    // setup
    let aead = XChaCha20Poly1305::new(&key);
    let nonce_prefix = backup_pub_data.nonce()?;
    let mut position: u32 = 0;
    let mut buffer = [0u8; BACKUP_BUFFER_LEN_ENCRYPT];

    // encrypt stream
    loop {
        let read_count = read_backup_chunk(source, &mut buffer)?;
        let is_last = read_count != BACKUP_BUFFER_LEN_ENCRYPT;
        if !is_last && position == u32::MAX {
            return Err(Error::Internal {
                details: s!("backup file too large"),
            });
        }

        let nonce = stream_be32_nonce(&nonce_prefix, position, is_last);
        let ciphertext = aead
            .encrypt(&nonce, &buffer[..read_count])
            .expect("chunk size is within XChaCha20Poly1305 limits");
        destination.write_all(&ciphertext)?;

        if is_last {
            break;
        }
        position += 1;
    }

    Ok(())
}

fn decrypt_file(
    path_encrypted: &PathBuf,
    path_cleartext: &PathBuf,
    password: &str,
    backup_pub_data: &BackupPubData,
) -> Result<(), Error> {
    let mut source = io::BufReader::new(fs::File::open(path_encrypted)?);
    let mut destination = io::BufWriter::new(fs::File::create(path_cleartext)?);
    decrypt_stream(&mut source, &mut destination, password, backup_pub_data)?;
    destination.flush()?;
    Ok(())
}

fn decrypt_stream(
    source: &mut impl Read,
    destination: &mut impl Write,
    password: &str,
    backup_pub_data: &BackupPubData,
) -> Result<(), Error> {
    let key = get_cypher_secrets(password, backup_pub_data)?;

    // setup
    let aead = XChaCha20Poly1305::new(&key);
    let nonce_prefix = backup_pub_data.nonce()?;
    let mut position: u32 = 0;
    let mut buffer = [0u8; BACKUP_BUFFER_LEN_DECRYPT];

    // decrypt stream
    loop {
        let read_count = read_backup_chunk(source, &mut buffer)?;
        if read_count == BACKUP_BUFFER_LEN_DECRYPT {
            if position == u32::MAX {
                return Err(Error::Internal {
                    details: s!("backup file too large"),
                });
            }
            let nonce = stream_be32_nonce(&nonce_prefix, position, false);
            let cleartext = aead
                .decrypt(&nonce, buffer.as_slice())
                .map_err(|_| Error::WrongPassword)?;
            destination.write_all(&cleartext)?;
        } else if read_count == 0 {
            // A valid stream always ends with a chunk flagged as last, even if empty.
            return Err(Error::WrongPassword);
        } else {
            let nonce = stream_be32_nonce(&nonce_prefix, position, true);
            let cleartext = aead
                .decrypt(&nonce, &buffer[..read_count])
                .map_err(|_| Error::WrongPassword)?;
            destination.write_all(&cleartext)?;
            break;
        }
        position += 1;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::generate_keys;
    use crate::wallet::test::PrivateDataDir;

    fn test_pub_data() -> BackupPubData {
        BackupPubData {
            scrypt_params: ScryptParams::new(Some(1), Some(1), Some(1)),
            salt: "abcdefghijklmnopqrstuvwx".to_string(),
            nonce: "abcdefghijklmnopqrs".to_string(),
            version: BACKUP_VERSION,
        }
    }

    fn package_backup(archive_path: &PathBuf, backup_path: &PathBuf) {
        let files = get_backup_paths(backup_path.parent().unwrap()).unwrap();
        let pub_data = test_pub_data();
        encrypt_file(archive_path, &files.encrypted, "password", &pub_data).unwrap();
        fs::write(
            &files.backup_pub_data,
            serde_json::to_vec(&pub_data).unwrap(),
        )
        .unwrap();
        let logger = Logger::root(slog::Discard, slog::o!());
        zip_dir(
            &files.tempdir.path().to_path_buf(),
            backup_path,
            false,
            &logger,
        )
        .unwrap();
    }

    #[test]
    fn restore_excludes_wallet_creation_and_another_restore() {
        let data_dir = PrivateDataDir::new();
        let keys = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot);
        let wallet_keys = SinglesigKeys::from_keys(&keys, None);
        let marker = data_dir.sub_path(&keys.master_fingerprint).join("restored");
        with_restore_dir(
            &data_dir.string(),
            &keys.master_fingerprint,
            |staging_dir| {
                let staged_wallet = staging_dir.join(&keys.master_fingerprint);
                fs::create_dir(&staged_wallet)?;
                fs::write(staged_wallet.join("restored"), b"restored state")?;
                std::thread::scope(|scope| {
                    let open =
                        scope.spawn(|| Wallet::new(data_dir.wallet_data(), wallet_keys.clone()));
                    let restore = scope.spawn(|| {
                        with_restore_dir(&data_dir.string(), &keys.master_fingerprint, |_| {
                            panic!("a second restore must not extract files")
                        })
                    });
                    let error = open.join().unwrap().err().unwrap();
                    assert_matches!(error, Error::WalletAlreadyOpen { .. });
                    let result: Result<(), Error> = restore.join().unwrap();
                    assert_matches!(result, Err(Error::WalletAlreadyOpen { .. }));
                });
                assert!(!marker.exists());
                Ok(())
            },
        )
        .unwrap();
        let _wallet = Wallet::new(data_dir.wallet_data(), wallet_keys).unwrap();
        assert_eq!(fs::read(marker).unwrap(), b"restored state");
    }

    #[test]
    fn restore_reuses_empty_or_lock_only_directory() {
        for existing_lock in [false, true] {
            let data_dir = PrivateDataDir::new();
            let fingerprint = "abcd1234";
            let wallet_dir = data_dir.sub_path(fingerprint);
            fs::create_dir(&wallet_dir).unwrap();
            let lock_path = wallet_dir.join(WALLET_LOCK_FILE);
            if existing_lock {
                fs::write(&lock_path, b"persistent lockfile").unwrap();
            }
            with_restore_dir(&data_dir.string(), fingerprint, |staging_dir| {
                let staged_wallet = staging_dir.join(fingerprint);
                fs::create_dir(&staged_wallet)?;
                fs::write(staged_wallet.join("restored"), b"restored state")?;
                Ok(())
            })
            .unwrap();
            assert_eq!(
                fs::read(wallet_dir.join("restored")).unwrap(),
                b"restored state"
            );
            if existing_lock {
                assert_eq!(fs::read(lock_path).unwrap(), b"persistent lockfile");
            }
        }
    }

    #[test]
    fn constructor_wins_between_restore_directory_creation_and_lock() {
        let data_dir = PrivateDataDir::new();
        let keys = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot);
        let wallet_dir = data_dir.sub_path(&keys.master_fingerprint);
        fs::create_dir(&wallet_dir).unwrap();
        let wallet = Wallet::new(
            data_dir.wallet_data(),
            SinglesigKeys::from_keys(&keys, None),
        )
        .unwrap();
        let manifest = fs::read(wallet_dir.join(core::WALLET_MANIFEST_FILE)).unwrap();
        let result = lock_empty_restore_dir(&data_dir.string(), &keys.master_fingerprint);
        assert_matches!(result, Err(Error::WalletAlreadyOpen { .. }));
        drop(wallet);
        let result = with_restore_dir(&data_dir.string(), &keys.master_fingerprint, |_| {
            panic!("an existing wallet must not be overwritten")
        });
        assert_matches!(result, Err(Error::WalletDirAlreadyExists { .. }));
        assert_eq!(
            fs::read(wallet_dir.join(core::WALLET_MANIFEST_FILE)).unwrap(),
            manifest
        );
    }

    #[test]
    fn failed_restore_discards_partial_files_and_allows_retry() {
        let data_dir = PrivateDataDir::new();
        let fingerprint = "abcd1234";
        let marker = data_dir.sub_path(fingerprint).join("partial");
        let result = with_restore_dir(&data_dir.string(), fingerprint, |staging_dir| {
            let staged_wallet = staging_dir.join(fingerprint);
            fs::create_dir(&staged_wallet)?;
            fs::write(staged_wallet.join("partial"), b"partial restore")?;
            Err(Error::Internal {
                details: s!("restore failed"),
            })
        });
        assert_matches!(result, Err(Error::Internal { .. }));
        assert!(!marker.exists());
        assert_eq!(fs::read_dir(data_dir.path()).unwrap().count(), 1);
        let (wallet_dir, lock) = lock_wallet_dir(&data_dir.string(), fingerprint, false).unwrap();
        assert_eq!(fs::read_dir(wallet_dir).unwrap().count(), 1);
        drop(lock);
        with_restore_dir(&data_dir.string(), fingerprint, |staging_dir| {
            let staged_wallet = staging_dir.join(fingerprint);
            fs::create_dir(&staged_wallet)?;
            fs::write(staged_wallet.join("restored"), b"complete restore")?;
            Ok(())
        })
        .unwrap();
        assert_eq!(
            fs::read(data_dir.sub_path(fingerprint).join("restored")).unwrap(),
            b"complete restore"
        );
    }

    #[test]
    fn failed_cleanup_preserves_restore_error_and_blocks_opening() {
        let data_dir = PrivateDataDir::new();
        let fingerprint = "abcd1234";
        let wallet_dir = data_dir.sub_path(fingerprint);
        let marker = wallet_dir.join(core::WALLET_RESTORE_MARKER);
        let result = with_restore_dir(&data_dir.string(), fingerprint, |_| {
            // Inject a cleanup error without relying on platform permissions or file sharing.
            // remove_file cannot remove a directory, so cleanup cannot remove this marker.
            fs::remove_file(&marker)?;
            fs::create_dir(&marker)?;
            Err(Error::Internal {
                details: s!("original restore failure"),
            })
        });
        assert_matches!(result, Err(Error::Internal { details }) if details == "original restore failure");
        assert!(marker.exists());
        let error = Wallet::load(&data_dir.string(), fingerprint, None)
            .err()
            .unwrap();
        assert_matches!(error, Error::WalletRestoreIncomplete { .. });

        // Remove the injected obstruction; the next restore can recover using the marker.
        fs::remove_dir(&marker).unwrap();
        fs::write(&marker, b"").unwrap();
        with_restore_dir(&data_dir.string(), fingerprint, |staging_dir| {
            fs::create_dir(staging_dir.join(fingerprint))?;
            Ok(())
        })
        .unwrap();
        assert!(!marker.exists());
        assert_eq!(fs::read_dir(&wallet_dir).unwrap().count(), 1);
    }

    #[test]
    fn failed_restore_lock_allows_retry() {
        let data_dir = PrivateDataDir::new();
        let fingerprint = "abcd1234";
        let lock_path = data_dir.sub_path(fingerprint).join(WALLET_LOCK_FILE);
        fs::create_dir_all(&lock_path).unwrap();
        let result = with_restore_dir(&data_dir.string(), fingerprint, |_| {
            panic!("failed locking must not extract files")
        });
        assert_matches!(result, Err(Error::IO { .. }));
        // Repair the invalid lockfile, leaving the directory created by the failed attempt.
        fs::remove_dir(&lock_path).unwrap();
        with_restore_dir(&data_dir.string(), fingerprint, |staging_dir| {
            fs::create_dir(staging_dir.join(fingerprint))?;
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn interrupted_publication_blocks_constructors_and_allows_retry() {
        let data_dir = PrivateDataDir::new();
        let keys = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot);
        let wallet_keys = SinglesigKeys::from_keys(&keys, None);
        let wallet_dir = data_dir.sub_path(&keys.master_fingerprint);
        fs::create_dir_all(wallet_dir.join("partial/nested")).unwrap();
        // Simulate process exit after moving only part of the staged wallet into place.
        fs::write(wallet_dir.join(core::WALLET_RESTORE_MARKER), b"").unwrap();
        fs::write(wallet_dir.join(WALLET_LOCK_FILE), b"persistent lockfile").unwrap();
        let manifest_path = wallet_dir.join(core::WALLET_MANIFEST_FILE);
        fs::write(&manifest_path, b"must not be read").unwrap();
        let error = Wallet::new(data_dir.wallet_data(), wallet_keys.clone())
            .err()
            .unwrap();
        assert_matches!(error, Error::WalletRestoreIncomplete { .. });
        let error = Wallet::load(&data_dir.string(), &keys.master_fingerprint, None)
            .err()
            .unwrap();
        assert_matches!(error, Error::WalletRestoreIncomplete { .. });
        assert_eq!(fs::read(&manifest_path).unwrap(), b"must not be read");

        with_restore_dir(
            &data_dir.string(),
            &keys.master_fingerprint,
            |staging_dir| {
                assert!(!manifest_path.exists());
                assert!(!wallet_dir.join("partial").exists());
                let staged_wallet = staging_dir.join(&keys.master_fingerprint);
                fs::create_dir(&staged_wallet)?;
                fs::write(staged_wallet.join("restored"), b"complete restore")?;
                Ok(())
            },
        )
        .unwrap();
        assert!(!wallet_dir.join(core::WALLET_RESTORE_MARKER).exists());
        assert_eq!(
            fs::read(wallet_dir.join(WALLET_LOCK_FILE)).unwrap(),
            b"persistent lockfile"
        );
        let _wallet = Wallet::new(data_dir.wallet_data(), wallet_keys).unwrap();
        assert_eq!(
            fs::read(wallet_dir.join("restored")).unwrap(),
            b"complete restore"
        );
    }

    #[test]
    fn failed_publication_cleans_destination_and_allows_retry() {
        let data_dir = PrivateDataDir::new();
        let fingerprint = "abcd1234";
        let wallet_dir = data_dir.sub_path(fingerprint);
        let result = with_restore_dir(&data_dir.string(), fingerprint, |staging_dir| {
            let staged_wallet = staging_dir.join(fingerprint);
            fs::create_dir(&staged_wallet)?;
            fs::write(staged_wallet.join("payload"), b"restored data")?;
            fs::create_dir(staged_wallet.join("conflict"))?;
            // Inject an I/O failure: rename cannot replace a nonempty directory.
            fs::create_dir(wallet_dir.join("conflict"))?;
            fs::write(wallet_dir.join("conflict/child"), b"rename must fail")?;
            Ok(())
        });
        assert_matches!(result, Err(Error::IO { .. }));
        assert_eq!(fs::read_dir(&wallet_dir).unwrap().count(), 1);
        assert!(wallet_dir.join(WALLET_LOCK_FILE).exists());
        with_restore_dir(&data_dir.string(), fingerprint, |staging_dir| {
            fs::create_dir(staging_dir.join(fingerprint))?;
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn failed_unzip_does_not_publish_a_partial_wallet() {
        let data_dir = PrivateDataDir::new();
        let wallet = data_dir.wallet(true, None);
        let fingerprint = wallet.get_keys().master_fingerprint;
        let manifest = fs::read(wallet.get_wallet_dir().join(core::WALLET_MANIFEST_FILE)).unwrap();
        let archive_path = data_dir.sub_path("backup.zip");
        let backup_path = data_dir.sub_path("backup.rgb-lib_backup");
        let target_dir = data_dir.sub_path("restore");

        for fail in [true, false] {
            let mut archive = ZipWriter::new(fs::File::create(&archive_path).unwrap());
            archive
                .add_directory(format!("{fingerprint}/"), SimpleFileOptions::default())
                .unwrap();
            archive
                .start_file(
                    format!("{fingerprint}/{}", core::WALLET_MANIFEST_FILE),
                    SimpleFileOptions::default(),
                )
                .unwrap();
            archive.write_all(&manifest).unwrap();
            archive
                .start_file(
                    format!("{fingerprint}/payload"),
                    SimpleFileOptions::default(),
                )
                .unwrap();
            archive.write_all(b"restored data").unwrap();
            if fail {
                // This passes archive validation but fails extraction after writing the manifest.
                archive
                    .start_file(
                        format!("{fingerprint}/payload/child"),
                        SimpleFileOptions::default(),
                    )
                    .unwrap();
                archive
                    .write_all(b"cannot create a child of a file")
                    .unwrap();
            }
            archive.finish().unwrap();
            package_backup(&archive_path, &backup_path);
            let result = restore_backup(
                backup_path.to_str().unwrap(),
                "password",
                target_dir.to_str().unwrap(),
            );
            let wallet_dir = target_dir.join(&fingerprint);
            if fail {
                assert_matches!(result, Err(Error::IO { .. }));
                assert_eq!(fs::read_dir(&wallet_dir).unwrap().count(), 1);
                assert!(wallet_dir.join(WALLET_LOCK_FILE).exists());
                let error = Wallet::load(target_dir.to_str().unwrap(), &fingerprint, None)
                    .err()
                    .unwrap();
                assert_matches!(error, Error::InexistentWalletManifest { .. });
            } else {
                result.unwrap();
                assert_eq!(
                    fs::read(wallet_dir.join(core::WALLET_MANIFEST_FILE)).unwrap(),
                    manifest
                );
                assert_eq!(
                    fs::read(wallet_dir.join("payload")).unwrap(),
                    b"restored data"
                );
            }
            // Apart from restore logs, only the destination wallet remains.
            assert!(fs::read_dir(&target_dir).unwrap().all(|entry| {
                let entry = entry.unwrap();
                !entry.file_type().unwrap().is_dir() || entry.file_name() == fingerprint.as_str()
            }));
        }
    }

    #[test]
    fn restore_archive_must_stay_inside_the_locked_wallet() {
        let dir = tempfile::tempdir().unwrap();
        let archive_path = dir.path().join("backup.zip");
        for name in [
            "other/file",
            "abcd1234x/file",
            "abcd1234",
            "abcd1234/../other/file",
            "abcd1234/wallet.lock",
            "abcd1234/wallet.lock/child",
            "abcd1234/WALLET.LOCK",
            "abcd1234/Wallet.Lock/child",
            "abcd1234/restore.in_progress",
            "abcd1234/RESTORE.IN_PROGRESS/child",
        ] {
            let mut archive = ZipWriter::new(fs::File::create(&archive_path).unwrap());
            archive
                .add_directory("abcd1234/", SimpleFileOptions::default())
                .unwrap();
            archive
                .start_file(name, SimpleFileOptions::default())
                .unwrap();
            archive.write_all(b"must not be restored").unwrap();
            archive.finish().unwrap();
            let result = validate_restore_archive(&archive_path, "abcd1234");
            assert_matches!(result, Err(Error::InvalidFilePath { .. }));
        }
    }

    #[test]
    fn restore_archive_only_requires_manifest_fingerprint() {
        let dir = tempfile::tempdir().unwrap();
        let archive_path = dir.path().join("backup.zip");
        for fingerprint in ["abcd1234", "different"] {
            let mut archive = ZipWriter::new(fs::File::create(&archive_path).unwrap());
            archive
                .add_directory("abcd1234/", SimpleFileOptions::default())
                .unwrap();
            archive
                .start_file(
                    "abcd1234/wallet_manifest.json",
                    SimpleFileOptions::default(),
                )
                .unwrap();
            // A future manifest can rename settings without changing its wallet identity.
            serde_json::to_writer(
                &mut archive,
                &serde_json::json!({
                    "version": u8::MAX,
                    "master_fingerprint": fingerprint,
                    "future_setting": true,
                }),
            )
            .unwrap();
            archive.finish().unwrap();

            let result = validate_restore_archive(&archive_path, "abcd1234");
            if fingerprint == "abcd1234" {
                result.unwrap();
            } else {
                assert_matches!(result, Err(Error::FingerprintMismatch));
            }
        }
    }

    #[test]
    fn restore_checks_manifest_before_extracting() {
        let data_dir = PrivateDataDir::new();
        let keys = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot);
        let mut manifest = core::WalletManifest::new(
            &data_dir.wallet_data(),
            &SinglesigKeys::from_keys(&keys, None),
        );
        let archive_path = data_dir.sub_path("backup.zip");
        for fingerprint in [&keys.master_fingerprint, "different"] {
            manifest.master_fingerprint = fingerprint.to_string();
            let mut archive = ZipWriter::new(fs::File::create(&archive_path).unwrap());
            archive
                .add_directory(
                    format!("{}/", keys.master_fingerprint),
                    SimpleFileOptions::default(),
                )
                .unwrap();
            archive
                .start_file(
                    format!("{}/{}", keys.master_fingerprint, core::WALLET_MANIFEST_FILE),
                    SimpleFileOptions::default(),
                )
                .unwrap();
            serde_json::to_writer(&mut archive, &manifest).unwrap();
            archive.finish().unwrap();

            let result = validate_restore_archive(&archive_path, &keys.master_fingerprint);
            if fingerprint == keys.master_fingerprint {
                result.unwrap();
            } else {
                assert_matches!(result, Err(Error::FingerprintMismatch));
            }
        }

        // Package the mismatched archive as a real backup and check the public restore path.
        let backup_path = data_dir.sub_path("backup.rgb-lib_backup");
        package_backup(&archive_path, &backup_path);
        let target_dir = data_dir.sub_path("restore");
        let result = restore_backup(
            backup_path.to_str().unwrap(),
            "password",
            target_dir.to_str().unwrap(),
        );
        assert_matches!(result, Err(Error::FingerprintMismatch));
        assert!(!target_dir.join(&keys.master_fingerprint).exists());
    }

    #[test]
    fn zip_dir_missing_source() {
        let tempdir = tempfile::tempdir().unwrap();
        let source = tempdir.path().join("missing");
        let archive = tempdir.path().join("backup.zip");
        let logger = slog::Logger::root(slog::Discard, slog::o!());
        let result = zip_dir(&source, &archive, false, &logger);
        assert!(matches!(result, Err(Error::IO { details }) if details.contains("missing")));
    }

    #[cfg(unix)]
    #[test]
    fn zip_dir_unreadable_directory() {
        let tempdir = tempfile::tempdir().unwrap();
        let source = tempdir.path().join("source");
        let unreadable = source.join("unreadable");
        fs::create_dir_all(&unreadable).unwrap();
        fs::write(unreadable.join("contents"), b"must not be silently omitted").unwrap();
        let permissions = fs::metadata(&unreadable).unwrap().permissions();
        let _guard = RestorePermissions(&unreadable, permissions);
        fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000)).unwrap();

        // Permission bits are not enforced for privileged users (root or CAP_DAC_OVERRIDE).
        if fs::read_dir(&unreadable).is_ok() {
            return;
        }

        let logger = slog::Logger::root(slog::Discard, slog::o!());
        let result = zip_dir(&source, &tempdir.path().join("backup.zip"), false, &logger);
        assert!(matches!(result, Err(Error::IO { details }) if details.contains("unreadable")));
    }

    #[test]
    fn zip_zstd_round_trip() {
        let tempdir = tempfile::tempdir().unwrap();
        let source = tempdir.path().join("wallet-fingerprint");
        fs::create_dir_all(source.join("nested/empty")).unwrap();
        // larger than the zip_dir copy buffer, so it gets written in multiple chunks
        let payload: Vec<u8> = (0..10_000u32).map(|i| (i % 251) as u8).collect();
        fs::write(source.join("nested/payload"), &payload).unwrap();
        fs::write(source.join(LOG_FILE), b"must not be archived").unwrap();
        fs::write(source.join(WALLET_LOCK_FILE), b"runtime ownership only").unwrap();
        fs::write(source.join("WALLET.LOCK"), b"runtime ownership only").unwrap();
        fs::write(
            source.join(core::WALLET_RESTORE_MARKER),
            b"runtime state only",
        )
        .unwrap();
        fs::write(source.join("RESTORE.IN_PROGRESS"), b"runtime state only").unwrap();
        let archive_path = tempdir.path().join("backup.zip");
        let logger = slog::Logger::root(slog::Discard, slog::o!());

        zip_dir(&source, &archive_path, true, &logger).unwrap();
        // Legacy backups without a manifest can still be restored.
        validate_restore_archive(&archive_path, "wallet-fingerprint").unwrap();

        // archive contains the wallet dir (empty dirs included), without the log file
        {
            let mut archive = ZipArchive::new(fs::File::open(&archive_path).unwrap()).unwrap();
            let mut names = archive
                .file_names()
                .map(|n| n.unwrap().into_owned())
                .collect::<Vec<_>>();
            names.sort();
            assert_eq!(
                names,
                [
                    "wallet-fingerprint/",
                    "wallet-fingerprint/nested/",
                    "wallet-fingerprint/nested/empty/",
                    "wallet-fingerprint/nested/payload",
                ]
            );
            let entry = archive
                .by_name("wallet-fingerprint/nested/payload")
                .unwrap();
            assert_eq!(entry.compression(), zip::CompressionMethod::Zstd);
        }
        assert_eq!(
            get_fingerprint_from_zip(&archive_path).unwrap(),
            "wallet-fingerprint"
        );

        let output = tempdir.path().join("restored");
        unzip(&archive_path, &output, &logger).unwrap();
        assert_eq!(
            fs::read(output.join("wallet-fingerprint/nested/payload")).unwrap(),
            payload
        );
        assert!(output.join("wallet-fingerprint/nested/empty").is_dir());
        assert!(!output.join("wallet-fingerprint").join(LOG_FILE).exists());
        assert!(
            !output
                .join("wallet-fingerprint")
                .join(WALLET_LOCK_FILE)
                .exists()
        );
    }

    #[test]
    fn unzip_stays_inside_output_dir() {
        let tempdir = tempfile::tempdir().unwrap();
        let archive_path = tempdir.path().join("malicious.zip");
        let mut zip = ZipWriter::new(fs::File::create(&archive_path).unwrap());
        for name in [
            "../escaped",
            "safe/../../escaped_nested",
            "/absolute",
            "safe/file",
        ] {
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
            zip.write_all(name.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        let logger = slog::Logger::root(slog::Discard, slog::o!());

        let output = tempdir.path().join("restored");
        unzip(&archive_path, &output, &logger).unwrap();

        // entries escaping the output dir are skipped
        assert!(!tempdir.path().join("escaped").exists());
        assert!(!tempdir.path().join("escaped_nested").exists());
        // absolute paths are made relative to the output dir
        assert_eq!(fs::read(output.join("absolute")).unwrap(), b"/absolute");
        assert_eq!(fs::read(output.join("safe/file")).unwrap(), b"safe/file");
    }

    #[cfg(unix)]
    #[test]
    fn restore_publication_sync_failure_leaves_recoverable_marker() {
        let data_dir = PrivateDataDir::new();
        let fingerprint = "abcd1234";
        let wallet_dir = data_dir.sub_path(fingerprint);
        fs::create_dir(&wallet_dir).unwrap();
        let permissions = fs::metadata(&wallet_dir).unwrap().permissions();
        let guard = RestorePermissions(&wallet_dir, permissions.clone());
        let restricted_permissions = fs::Permissions::from_mode(0o311);
        fs::set_permissions(&wallet_dir, restricted_permissions.clone()).unwrap();
        // privileged users can still read directories without read permission
        if fs::File::open(&wallet_dir).is_ok() {
            return;
        }
        fs::set_permissions(&wallet_dir, permissions).unwrap();

        let result = with_restore_dir(&data_dir.string(), fingerprint, |staging_dir| {
            let staged_wallet = staging_dir.join(fingerprint);
            fs::create_dir(&staged_wallet)?;
            fs::write(staged_wallet.join("published"), b"restore payload")?;
            // allow publication, but prevent opening the wallet directory for its final sync
            fs::set_permissions(&wallet_dir, restricted_permissions)?;
            Ok(())
        });
        assert_matches!(result, Err(Error::IO { .. }));
        assert_eq!(
            fs::read(wallet_dir.join("published")).unwrap(),
            b"restore payload"
        );
        assert!(wallet_dir.join(core::WALLET_RESTORE_MARKER).is_file());

        drop(guard);
        with_restore_dir(&data_dir.string(), fingerprint, |staging_dir| {
            let staged_wallet = staging_dir.join(fingerprint);
            fs::create_dir(&staged_wallet)?;
            fs::write(staged_wallet.join("retried"), b"complete restore")?;
            Ok(())
        })
        .unwrap();
        assert!(!wallet_dir.join("published").exists());
        assert_eq!(
            fs::read(wallet_dir.join("retried")).unwrap(),
            b"complete restore"
        );
        assert!(!wallet_dir.join(core::WALLET_RESTORE_MARKER).exists());
    }

    struct ShortReads<'a> {
        data: &'a [u8],
        interrupted: bool,
    }

    impl Read for ShortReads<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.interrupted = !self.interrupted;
            if self.interrupted {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let len = buffer.len().min(7);
            self.data.read(&mut buffer[..len])
        }
    }

    #[test]
    fn backup_chunk_handles_short_and_interrupted_reads() {
        for chunk_len in [BACKUP_BUFFER_LEN_ENCRYPT, BACKUP_BUFFER_LEN_DECRYPT] {
            for len in [0, 1, chunk_len - 1, chunk_len, chunk_len + 1, 2 * chunk_len] {
                let data: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
                let mut reader = ShortReads {
                    data: &data,
                    interrupted: false,
                };
                let mut buffer = vec![0u8; chunk_len];
                for chunk in data.chunks_exact(chunk_len) {
                    assert_eq!(
                        read_backup_chunk(&mut reader, &mut buffer).unwrap(),
                        chunk_len
                    );
                    assert_eq!(buffer, chunk);
                }
                let remainder = data.chunks_exact(chunk_len).remainder();
                assert_eq!(
                    read_backup_chunk(&mut reader, &mut buffer).unwrap(),
                    remainder.len()
                );
                assert_eq!(&buffer[..remainder.len()], remainder);
                assert_eq!(read_backup_chunk(&mut reader, &mut buffer).unwrap(), 0);
            }
        }
    }

    #[test]
    fn backup_chunk_propagates_read_errors() {
        struct FailingReader;

        impl Read for FailingReader {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::other("read failed"))
            }
        }

        let mut reader = b"partial chunk".as_slice().chain(FailingReader);
        let mut buffer = [0u8; BACKUP_BUFFER_LEN_ENCRYPT];
        let error = read_backup_chunk(&mut reader, &mut buffer).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Other);
        assert_eq!(error.to_string(), "read failed");
    }

    #[test]
    fn backup_encryption_roundtrip_at_chunk_boundaries() {
        let dir = tempfile::tempdir().unwrap();
        let cleartext_path = dir.path().join("backup.zip");
        let encrypted_path = dir.path().join("backup.enc");
        let pub_data = test_pub_data();
        for len in [
            0,
            1,
            BACKUP_BUFFER_LEN_ENCRYPT - 1,
            BACKUP_BUFFER_LEN_ENCRYPT,
            BACKUP_BUFFER_LEN_ENCRYPT + 1,
            2 * BACKUP_BUFFER_LEN_ENCRYPT,
            2 * BACKUP_BUFFER_LEN_ENCRYPT + 1,
            10_000,
        ] {
            let data: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
            let mut source = ShortReads {
                data: &data,
                interrupted: false,
            };
            let mut encrypted = Vec::new();
            encrypt_stream(&mut source, &mut encrypted, "password", &pub_data).unwrap();
            // Full chunks are followed by a final chunk, even when the latter is empty.
            let chunk_count = len / BACKUP_BUFFER_LEN_ENCRYPT + 1;
            assert_eq!(encrypted.len(), len + chunk_count * 16);
            let mut source = ShortReads {
                data: &encrypted,
                interrupted: false,
            };
            let mut decrypted = Vec::new();
            decrypt_stream(&mut source, &mut decrypted, "password", &pub_data).unwrap();
            assert_eq!(decrypted, data);

            fs::write(&cleartext_path, &data).unwrap();
            encrypt_file(&cleartext_path, &encrypted_path, "password", &pub_data).unwrap();
            assert!(!cleartext_path.exists());
            assert_eq!(fs::read(&encrypted_path).unwrap(), encrypted);
            decrypt_file(&encrypted_path, &cleartext_path, "password", &pub_data).unwrap();
            assert_eq!(fs::read(&cleartext_path).unwrap(), data);
        }
    }

    #[test]
    fn backup_decryption_rejects_missing_last_chunk() {
        let dir = tempfile::tempdir().unwrap();
        let encrypted_path = dir.path().join("backup.enc");
        let cleartext_path = dir.path().join("backup.zip");
        let pub_data = test_pub_data();
        let data = vec![42u8; 2 * BACKUP_BUFFER_LEN_ENCRYPT];
        let mut encrypted = Vec::new();
        encrypt_stream(&mut data.as_slice(), &mut encrypted, "password", &pub_data).unwrap();

        for chunk_count in 0..=2 {
            let truncated = &encrypted[..chunk_count * BACKUP_BUFFER_LEN_DECRYPT];
            let mut source = ShortReads {
                data: truncated,
                interrupted: false,
            };
            let result = decrypt_stream(&mut source, &mut Vec::new(), "password", &pub_data);
            assert_matches!(result, Err(Error::WrongPassword));

            fs::write(&encrypted_path, truncated).unwrap();
            let result = decrypt_file(&encrypted_path, &cleartext_path, "password", &pub_data);
            assert_matches!(result, Err(Error::WrongPassword));
        }
    }
}
