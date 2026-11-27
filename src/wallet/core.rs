//! Core wallet functionality.
//!
//! This module defines abstractions to implement common methods across different wallet types.

use super::*;

// BDK file store of wallets created before the changeset moved into the rgb-lib DB
#[cfg(feature = "bdk_file_store_migration")]
pub(crate) const BDK_DB_NAME: &str = "bdk_db";
// BDK changes that have been applied in memory but whose transaction has not committed yet
pub(crate) const BDK_PENDING_FILE: &str = "bdk_pending.json";

pub(crate) const NUM_KNOWN_SCHEMAS: usize = 5;

pub(crate) const RGB_LIB_DB_NAME: &str = "rgb_lib_db";

// extension received consignment files were saved with before RGB_BIN_EXTENSION
const LEGACY_RGB_BIN_EXTENSION: &str = "rgbc";
// name sent consignment files were saved with before CONSIGNMENT_FILE
const LEGACY_CONSIGNMENT_FILE: &str = "consignment_out";

pub(crate) const ASSETS_DIR: &str = "assets";
pub(crate) const MEDIA_DIR: &str = "media_files";

pub(crate) const WALLET_MANIFEST_FILE: &str = "wallet_manifest.json";
pub(crate) const DATABASE_MARKER_FILE: &str = "database.json";

/// The database a wallet directory belongs to, for wallets without a manifest (multisig).
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct DatabaseMarker {
    pub(crate) database_type: DatabaseType,
}

impl DatabaseMarker {
    /// Record the database, or fail if the directory was opened with a different one.
    pub(crate) fn check_and_write(
        wallet_dir: &Path,
        database_type: &DatabaseType,
    ) -> Result<(), Error> {
        let path = wallet_dir.join(DATABASE_MARKER_FILE);
        if path.exists() {
            let json = fs::read_to_string(&path)?;
            let marker: Self = serde_json::from_str(&json).map_err(InternalError::from)?;
            if &marker.database_type != database_type {
                return Err(Error::WalletSettingMismatch {
                    setting: "database_type".to_string(),
                    expected: format!("{:?}", marker.database_type),
                    provided: format!("{:?}", database_type),
                });
            }
            return Ok(());
        }
        let json = serde_json::to_string_pretty(&Self {
            database_type: database_type.clone(),
        })
        .map_err(InternalError::from)?;
        atomic_write(&path, json.as_bytes())
    }
}
pub(crate) const WALLET_MANIFEST_VERSION: u8 = 1;

// Only the version field, so an unsupported manifest reports its version instead of failing to
// deserialize.
#[derive(Deserialize)]
struct WalletManifestVersion {
    version: u8,
}

// The non-secret parts of a WalletData and a SinglesigKeys, persisted inside the wallet
// directory so the wallet can be re-opened via Wallet::load without re-supplying them.
//
// The mnemonic must never be stored here: it's the wallet's only secret and the manifest sits in
// plaintext next to the databases.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub(crate) struct WalletManifest {
    pub(crate) version: u8,
    pub(crate) bitcoin_network: BitcoinNetwork,
    pub(crate) database_type: DatabaseType,
    pub(crate) max_allocations_per_utxo: u32,
    pub(crate) supported_schemas: Vec<AssetSchema>,
    // defaulted, so manifests written before this setting existed keep loading (as not reckless,
    // which is what a wallet created without the setting was)
    #[serde(default)]
    pub(crate) allow_reckless_schemas: bool,
    // defaulted, so manifests written before these settings existed keep loading (as not reusing
    // addresses, which is what a wallet created without the settings did)
    #[serde(default)]
    pub(crate) address_reuse_vanilla: bool,
    #[serde(default)]
    pub(crate) address_reuse_colored_auto: bool,
    pub(crate) account_xpub_vanilla: String,
    pub(crate) account_xpub_colored: String,
    pub(crate) vanilla_keychain: u8,
    pub(crate) master_fingerprint: String,
    pub(crate) witness_version: WitnessVersion,
}

impl WalletManifest {
    pub(crate) fn new(wallet_data: &WalletData, keys: &SinglesigKeys) -> Self {
        Self {
            version: WALLET_MANIFEST_VERSION,
            bitcoin_network: wallet_data.bitcoin_network,
            database_type: wallet_data.database_type.clone(),
            max_allocations_per_utxo: wallet_data.max_allocations_per_utxo,
            supported_schemas: wallet_data.supported_schemas.clone(),
            allow_reckless_schemas: wallet_data.allow_reckless_schemas,
            address_reuse_vanilla: wallet_data.address_reuse_vanilla,
            address_reuse_colored_auto: wallet_data.address_reuse_colored_auto,
            account_xpub_vanilla: keys.account_xpub_vanilla.clone(),
            account_xpub_colored: keys.account_xpub_colored.clone(),
            vanilla_keychain: keys.vanilla_keychain.unwrap_or(KEYCHAIN_BTC),
            master_fingerprint: keys.master_fingerprint.clone(),
            witness_version: keys.witness_version,
        }
    }

    fn path(wallet_dir: &Path) -> PathBuf {
        wallet_dir.join(WALLET_MANIFEST_FILE)
    }

    pub(crate) fn exists(wallet_dir: &Path) -> bool {
        Self::path(wallet_dir).exists()
    }

    pub(crate) fn write(&self, wallet_dir: &Path) -> Result<(), Error> {
        let json = serde_json::to_string_pretty(self).map_err(InternalError::from)?;
        atomic_write(&Self::path(wallet_dir), json.as_bytes())?;
        Ok(())
    }

    pub(crate) fn read(wallet_dir: &Path) -> Result<Self, Error> {
        let manifest_path = Self::path(wallet_dir);
        if !manifest_path.exists() {
            return Err(Error::InexistentWalletManifest {
                path: manifest_path.to_string_lossy().to_string(),
            });
        }
        let json = fs::read_to_string(&manifest_path)?;
        let manifest_version: WalletManifestVersion =
            serde_json::from_str(&json).map_err(InternalError::from)?;
        if manifest_version.version != WALLET_MANIFEST_VERSION {
            return Err(Error::UnsupportedWalletManifestVersion {
                version: manifest_version.version.to_string(),
            });
        }
        serde_json::from_str(&json).map_err(|e| InternalError::from(e).into())
    }

    // Fail if wallet_data or keys disagree with settings fixed at wallet creation. Settings that
    // are allowed to change are not checked on purpose.
    pub(crate) fn check_settings_unchanged(
        wallet_dir: &Path,
        wallet_data: &WalletData,
        keys: &SinglesigKeys,
    ) -> Result<(), Error> {
        if !Self::exists(wallet_dir) {
            // skip when no manifest exists (legacy directory or first creation)
            return Ok(());
        }
        let created_with = Self::read(wallet_dir)?;
        let requested = Self::new(wallet_data, keys);

        if created_with.bitcoin_network != requested.bitcoin_network {
            return Err(Error::BitcoinNetworkMismatch);
        }

        macro_rules! check {
            ($($field:ident),+ $(,)?) => {
                $(if created_with.$field != requested.$field {
                    return Err(Error::WalletSettingMismatch {
                        setting: stringify!($field).to_string(),
                        expected: format!("{:?}", created_with.$field),
                        provided: format!("{:?}", requested.$field),
                    });
                })+
            };
        }

        // ordered so the root cause is reported ahead of what it derives: a changed witness
        // version also changes the account xpubs it produces
        check!(
            master_fingerprint,
            witness_version,
            vanilla_keychain,
            account_xpub_colored,
            account_xpub_vanilla,
            address_reuse_vanilla,
            address_reuse_colored_auto,
            database_type,
        );
        Ok(())
    }

    pub(crate) fn into_parts(
        self,
        data_dir: String,
        mnemonic: Option<String>,
    ) -> (WalletData, SinglesigKeys) {
        (
            WalletData {
                data_dir,
                bitcoin_network: self.bitcoin_network,
                database_type: self.database_type,
                max_allocations_per_utxo: self.max_allocations_per_utxo,
                supported_schemas: self.supported_schemas,
                allow_reckless_schemas: self.allow_reckless_schemas,
                address_reuse_vanilla: self.address_reuse_vanilla,
                address_reuse_colored_auto: self.address_reuse_colored_auto,
            },
            SinglesigKeys {
                account_xpub_vanilla: self.account_xpub_vanilla,
                account_xpub_colored: self.account_xpub_colored,
                vanilla_keychain: Some(self.vanilla_keychain),
                master_fingerprint: self.master_fingerprint,
                mnemonic,
                witness_version: self.witness_version,
            },
        )
    }
}

/// Which keychain contributes SPKs to the sync request.
#[cfg(feature = "_online")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncKeychain {
    /// Sync the colored keychain
    Colored,
    /// Sync the vanilla keychain
    Vanilla {
        /// Number of addresses preceding the lookback anchor (last used or, if none, last
        /// revealed) to scan
        lookback: u32,
    },
}

#[cfg(feature = "_online")]
impl SyncKeychain {
    #[cfg(any(feature = "electrum", feature = "esplora"))]
    fn keychain(&self) -> KeychainKind {
        match self {
            SyncKeychain::Colored => KeychainKind::External,
            SyncKeychain::Vanilla { .. } => KeychainKind::Internal,
        }
    }
}

/// Strategy used to build the indexer sync request.
#[cfg(feature = "_online")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncStrategy {
    /// BIP44 stop-gap full scan
    FullScan,
    /// Sync all revealed SPKs
    FullSync,
    /// Sync only SPKs we strictly need to observe:
    /// - colored: SPKs used in pending transfers or unconfirmed transactions
    /// - vanilla: a tail of recently revealed SPKs
    FastSync,
}

/// Options driving a single sync invocation.
#[cfg(feature = "_online")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncOptions {
    /// Which keychain to sync
    pub keychain: SyncKeychain,
    /// Sync strategy
    pub strategy: SyncStrategy,
}

pub struct WalletInternals {
    pub(crate) wallet_data: WalletData,
    pub(crate) logger: Logger,
    pub(crate) _logger_guard: AsyncGuard,
    pub(crate) database: Arc<RgbLibDatabase>,
    pub(crate) wallet_dir: PathBuf,
    pub(crate) bdk_wallet: BdkWallet,
    pub(crate) bdk_pending: Arc<Mutex<ChangeSet>>,
    #[cfg(feature = "_online")]
    pub(crate) online_data: Option<OnlineData>,
}

impl WalletInternals {
    /// Borrow the bitcoind client and the BDK wallet at the same time, when the wallet is online
    /// via a bitcoind indexer. The wallet accessor methods borrow the whole struct, so callers
    /// needing both use this field-level split borrow instead.
    #[cfg(feature = "bitcoind")]
    pub(crate) fn bitcoind_and_bdk_mut(&mut self) -> Option<(&BitcoindClient, &mut BdkWallet)> {
        match &self.online_data.as_ref().expect("wallet is online").indexer {
            Indexer::Bitcoind(client) => Some((client, &mut self.bdk_wallet)),
            #[cfg(any(feature = "electrum", feature = "esplora"))]
            _ => None,
        }
    }
}

pub(crate) fn setup_rgb(
    database: &RgbLibDatabase,
    supported_schemas: Vec<AssetSchema>,
    bitcoin_network: BitcoinNetwork,
    allow_reckless_schemas: bool,
    logger: &Logger,
) -> Result<(), Error> {
    if supported_schemas.is_empty() {
        return Err(Error::NoSupportedSchemas);
    }
    if bitcoin_network == BitcoinNetwork::Mainnet
        && let Some(asset_schema) = supported_schemas.iter().find(|s| !s.allowed_on_mainnet())
    {
        if !allow_reckless_schemas {
            return Err(Error::CannotUseSchemaOnMainnet {
                asset_schema: *asset_schema,
            });
        }
        // the caller has opted out of the mainnet schema check: leave a trace of it in the
        // wallet log, since from here on the wallet can operate such schemas on mainnet
        warn!(
            logger,
            "Reckless schemas allowed: supporting the {asset_schema} schema on mainnet"
        );
    }
    let txn = database.begin_transaction()?;
    let mut stock = RgbStock::new(&txn);
    let known_schemas = stock.schemata()?;
    if known_schemas.len() < NUM_KNOWN_SCHEMAS {
        let known: HashSet<_> = known_schemas.iter().map(|s| s.id).collect();
        for schema in supported_schemas {
            if !known.contains(&SchemaId::from(schema)) {
                schema.import_schema_definition(&mut stock)?;
            }
        }
    }
    txn.commit()?;
    Ok(())
}

/// Whether the wallet directory already holds the wallet DB, i.e. the wallet already exists.
pub(crate) fn db_exists(wallet_dir: &Path) -> bool {
    wallet_dir.join(RGB_LIB_DB_NAME).exists()
}

pub(crate) fn setup_db<P: AsRef<Path>>(
    wallet_dir: P,
    database_type: &DatabaseType,
) -> Result<RgbLibDatabase, Error> {
    match database_type {
        DatabaseType::Sqlite => setup_sqlite_db(wallet_dir),
        #[cfg(feature = "postgres")]
        DatabaseType::Postgres(config) => setup_postgres_db(config, wallet_dir.as_ref()),
    }
}

fn setup_sqlite_db<P: AsRef<Path>>(wallet_dir: P) -> Result<RgbLibDatabase, Error> {
    let db_path = wallet_dir.as_ref().join(RGB_LIB_DB_NAME);
    let display_db_path = adjust_canonicalization(db_path);
    let connection_string = format!("sqlite:{display_db_path}?mode=rwc");
    let mut opt = ConnectOptions::new(connection_string);
    opt.max_connections(1)
        .min_connections(0)
        .connect_timeout(Duration::from_secs(8))
        .idle_timeout(Duration::from_secs(8))
        .max_lifetime(Duration::from_secs(8));
    let db_cnn = block_on(Database::connect(opt));
    let connection = db_cnn?;
    let rename_legacy_consignments = block_on(Migrator::get_pending_migrations(&connection))?
        .iter()
        .any(|m| m.name() == ConsignmentExtensionMigration.name());
    if rename_legacy_consignments {
        rename_legacy_consignment_files(wallet_dir.as_ref())?;
    }
    block_on(Migrator::up(&connection, None))?;
    // a restored Postgres backup leaves its logical dump in the wallet directory
    let dump_path = wallet_dir.as_ref().join(crate::database::dump::DUMP_FILE);
    if dump_path.exists() {
        fs::remove_file(dump_path)?;
    }
    Ok(RgbLibDatabase::new(connection))
}

/// Give the consignment files saved before [`RGB_BIN_EXTENSION`] that extension: the issued
/// contracts, named after their asset ID, and the sent consignments, which had none, plus the
/// received consignments and their validated copies, which had the legacy one.
///
/// This runs before [`ConsignmentExtensionMigration`] is applied, which then records it as done:
/// each rename is atomic and synced to disk before the migration is committed, so a crash in
/// between just has the next run rename what's left.
fn rename_legacy_consignment_files(wallet_dir: &Path) -> Result<(), Error> {
    // skipping the leftovers of an interrupted atomic write, which have an extension
    rename_files(&wallet_dir.join(ASSETS_DIR), |path| {
        path.extension()
            .is_none()
            .then(|| path.with_extension(RGB_BIN_EXTENSION))
    })?;
    for transfer_dir in subdirs(&wallet_dir.join(TRANSFERS_DIR))? {
        rename_files(&transfer_dir, |path| {
            (path.extension() == Some(LEGACY_RGB_BIN_EXTENSION.as_ref()))
                .then(|| path.with_extension(RGB_BIN_EXTENSION))
        })?;
        // the sent consignments are in a dir per asset
        for asset_transfer_dir in subdirs(&transfer_dir)? {
            rename_files(&asset_transfer_dir, |path| {
                path.ends_with(LEGACY_CONSIGNMENT_FILE)
                    .then(|| path.with_file_name(CONSIGNMENT_FILE.as_str()))
            })?;
        }
    }
    Ok(())
}

/// The dirs directly inside `dir`, none if it doesn't exist.
///
/// Symlinks are skipped, never followed, as in a tampered-with wallet dir they could lead anywhere.
fn subdirs(dir: &Path) -> Result<Vec<PathBuf>, Error> {
    let mut dirs = vec![];
    if !dir.is_dir() {
        return Ok(dirs);
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            dirs.push(entry.path());
        }
    }
    Ok(dirs)
}

/// Rename the regular files directly inside `dir` that `new_path` gives a new path, syncing `dir`
/// if any is.
fn rename_files(dir: &Path, new_path: impl Fn(&Path) -> Option<PathBuf>) -> Result<(), Error> {
    if !dir.is_dir() {
        return Ok(());
    }
    let mut renamed = false;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_file()
            && let Some(new_path) = new_path(&path)
        {
            fs::rename(&path, new_path)?;
            renamed = true;
        }
    }
    if renamed {
        sync_dir(dir)?;
    }
    Ok(())
}

/// Set up the wallet database in its own Postgres schema. The single pooled connection holds a
/// session advisory lock, so a wallet has one writer: BDK and RGB updates cannot interleave.
#[cfg(feature = "postgres")]
fn setup_postgres_db(config: &PostgresConfig, wallet_dir: &Path) -> Result<RgbLibDatabase, Error> {
    let schema = &config.schema;
    if config.url.trim().is_empty() {
        return Err(Error::InvalidPostgresConfig {
            details: "empty connection url".to_string(),
        });
    }
    let parsed_url = url::Url::parse(&config.url).map_err(|e| Error::InvalidPostgresConfig {
        details: format!("invalid connection url: {e}"),
    })?;
    if parsed_url.password().is_some()
        || parsed_url
            .query_pairs()
            .any(|(key, _)| key.eq_ignore_ascii_case("password"))
    {
        return Err(Error::InvalidPostgresConfig {
            details: "the connection url must not contain a password; use PGPASSWORD or .pgpass"
                .to_string(),
        });
    }
    if schema.is_empty()
        || schema.len() > 63
        || !schema
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Err(Error::InvalidPostgresConfig {
            details: format!("invalid schema name: {schema}"),
        });
    }
    let mut opt = ConnectOptions::new(config.url.clone());
    opt.sqlx_logging(false)
        .set_schema_search_path(schema.clone())
        .map_sqlx_postgres_pool_opts(|opts| {
            // one connection holds the session lock, and never times out
            opts.max_connections(1)
                .idle_timeout(None)
                .max_lifetime(None)
        });
    let connection = block_on(Database::connect(opt))?;
    // let the server drop a dead client's session (and its lock) within a minute
    for setting in [
        "SET tcp_keepalives_idle = 60",
        "SET tcp_keepalives_interval = 10",
        "SET tcp_keepalives_count = 3",
    ] {
        block_on(connection.execute_unprepared(setting))?;
    }
    if !try_advisory_lock(&connection, schema)? {
        return Err(Error::WalletInUse {
            schema: schema.clone(),
        });
    }
    let schema_exists = block_on(connection.query_one_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT 1 AS present FROM pg_namespace WHERE nspname = $1",
        [schema.clone().into()],
    )))?;
    if schema_exists.is_none() {
        block_on(connection.execute_unprepared(&format!("CREATE SCHEMA \"{schema}\"")))?;
    }
    block_on(Migrator::up(&connection, None))?;
    let database = RgbLibDatabase::new(connection);
    import_database_dump(&database, wallet_dir)?;
    Ok(database)
}

/// Restore a logical dump left in the wallet directory by a restored backup.
#[cfg(feature = "postgres")]
fn import_database_dump(database: &RgbLibDatabase, wallet_dir: &Path) -> Result<(), Error> {
    let path = wallet_dir.join(crate::database::dump::DUMP_FILE);
    if !path.exists() {
        return Ok(());
    }
    let json = fs::read(&path)?;
    let dump: serde_json::Value = serde_json::from_slice(&json).map_err(InternalError::from)?;
    let txn = database.begin_transaction()?;
    crate::database::dump::restore(&txn, &dump)?;
    txn.commit()?;
    fs::remove_file(path)?;
    Ok(())
}
#[cfg(feature = "postgres")]
fn try_advisory_lock(connection: &DatabaseConnection, schema: &str) -> Result<bool, Error> {
    let digest = Sha256::digest(schema.as_bytes());
    let key = i64::from_be_bytes(digest[..8].try_into().expect("8 bytes"));
    let row = block_on(connection.query_one_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT pg_try_advisory_lock($1) AS locked",
        [key.into()],
    )))?;
    let row = row.ok_or_else(|| Error::Database {
        details: "advisory lock query returned no row".to_string(),
    })?;
    Ok(row.try_get("", "locked")?)
}

/// Import the BDK data of a wallet created before the changeset moved into the rgb-lib DB.
///
/// Such wallets keep their data in `bdk_file_store` files inside the wallet directory. Chain data
/// could be rebuilt by a rescan, but the revealed-address indices could not: a rescan only
/// restores up to the last *used* index, so an address that was revealed and never paid would be
/// handed out again. The signing and watch-only wallets had a store each, so both are imported;
/// `last_revealed` is persisted monotonically, so the higher of the two wins regardless of order.
///
/// A store that was read in full is added to `migrated`, for the caller to remove once the import
/// has been durably committed, so the stale copy cannot be picked up again by an older rgb-lib. A
/// truncated one is left in place, since the entries past the truncation were never imported.
/// Keeping it costs nothing at load time: this runs only while the stored changeset is empty, and
/// by the end of the first setup it no longer is (either the import filled it or the freshly
/// created wallet wrote its descriptors) so a left-behind store is never read a second time.
///
/// Returns whether anything was imported.
#[cfg(feature = "bdk_file_store_migration")]
fn import_legacy_bdk_store(
    txn: &DbTxn,
    wallet_dir: &Path,
    migrated: &mut Vec<PathBuf>,
) -> Result<bool, Error> {
    let mut imported = false;
    for name in [BDK_DB_NAME.to_string(), format!("{BDK_DB_NAME}_watch_only")] {
        let path = wallet_dir.join(name);
        if !path.exists() {
            continue;
        }
        // a truncated trailing entry still leaves the earlier ones usable, so take the partial
        // dump rather than failing the whole import
        let (changeset, complete) = match Store::<ChangeSet>::load(BDK_DB_NAME.as_bytes(), &path) {
            Ok((_, changeset)) => (changeset.map(Box::new), true),
            Err(e) => {
                if e.changeset.is_none() {
                    return Err(Error::Internal {
                        details: format!("cannot read legacy BDK store {path:?}: {}", e.error),
                    });
                }
                (e.changeset, false)
            }
        };
        if let Some(changeset) = changeset {
            txn.update_bdk_changeset(&changeset)?;
            imported = true;
        }
        // the file is the caller's to drop, once its contents are durably in the DB
        if complete {
            migrated.push(path);
        }
    }
    Ok(imported)
}

/// Without the `bdk_file_store_migration` feature there is nothing to import from.
#[cfg(not(feature = "bdk_file_store_migration"))]
fn import_legacy_bdk_store(
    _txn: &DbTxn,
    _wallet_dir: &Path,
    _migrated: &mut Vec<PathBuf>,
) -> Result<bool, Error> {
    Ok(false)
}

/// Load (or create) the BDK wallet whose data lives in the rgb-lib DB.
///
/// Owns the transaction that the load needs, so that the files whose contents it takes over - a
/// legacy file store, the crash-recovery copy of the pending changes - are deleted only once that
/// transaction has committed. Were one deleted first, a rollback would lose the data it held.
pub(crate) fn setup_bdk<P: AsRef<Path>>(
    database: &RgbLibDatabase,
    wallet_dir: P,
    desc_colored: String,
    desc_vanilla: String,
    bitcoin_network: BitcoinNetwork,
) -> Result<BdkWallet, Error> {
    let txn = database.begin_transaction()?;
    let chain_net: ChainNet = bitcoin_network.into();
    let wallet_params = BdkWallet::load()
        .descriptor(KeychainKind::External, Some(desc_colored.clone()))
        .descriptor(KeychainKind::Internal, Some(desc_vanilla.clone()))
        .use_spk_cache(false)
        .check_genesis_hash(BlockHash::from_byte_array(
            chain_net.chain_hash().to_bytes(),
        ));
    let mut changeset = txn.get_bdk_changeset()?;
    // files this transaction takes the contents of, to be dropped once it has committed
    let mut migrated = Vec::new();
    // an empty changeset means either a brand-new wallet or one whose data still lives in the
    // legacy file store
    let mut reload =
        changeset.is_empty() && import_legacy_bdk_store(&txn, wallet_dir.as_ref(), &mut migrated)?;
    // a crash between the temporary write and the rename leaves the newer changeset in the .tmp
    // file, so fold both in; the pending buffer only ever grows, so applying them in this order
    // ends on the newest state
    let pending_path = wallet_dir.as_ref().join(BDK_PENDING_FILE);
    let pending_tmp_path = atomic_tmp_path(&pending_path)?;
    for pending_file in [pending_path, pending_tmp_path] {
        if !pending_file.exists() {
            continue;
        }
        // a file that fails to parse was still being written when the crash happened, so its
        // contents were never complete: drop it rather than refusing to open the wallet
        if let Ok(pending) = serde_json::from_slice::<ChangeSet>(&fs::read(&pending_file)?) {
            txn.update_bdk_changeset(&pending)?;
            reload = true;
        }
        migrated.push(pending_file);
    }
    if reload {
        changeset = txn.get_bdk_changeset()?;
    }
    let bdk_wallet = match wallet_params.load_wallet_no_persist(changeset)? {
        Some(wallet) => wallet,
        None => {
            let mut wallet = BdkWallet::create(desc_colored, desc_vanilla)
                .network(BdkNetwork::from(bitcoin_network))
                .use_spk_cache(false)
                .create_wallet_no_persist()
                .map_err(InternalError::from)?;
            if let Some(changeset) = wallet.take_staged() {
                txn.update_bdk_changeset(&changeset)?;
            }
            wallet
        }
    };
    txn.commit()?;
    // only now that their contents are durably in the DB
    for path in migrated {
        let _ = fs::remove_file(path);
    }
    Ok(bdk_wallet)
}

pub(crate) fn setup_new_wallet(
    wallet_data: &WalletData,
    fingerprint: &str,
) -> Result<(PathBuf, Logger, AsyncGuard), Error> {
    if wallet_data.max_allocations_per_utxo == 0 {
        return Err(Error::NoMaxAllocationsPerUtxo);
    }
    let data_dir_path = Path::new(&wallet_data.data_dir);
    if !data_dir_path.exists() {
        return Err(Error::InexistentDataDir);
    }
    let data_dir_path = fs::canonicalize(data_dir_path)?;
    let wallet_dir = data_dir_path.join(fingerprint);
    if !wallet_dir.exists() {
        fs::create_dir(&wallet_dir)?;
        fs::create_dir(wallet_dir.join(ASSETS_DIR))?;
        fs::create_dir(wallet_dir.join(MEDIA_DIR))?;
    }
    let (logger, logger_guard) = setup_logger(&wallet_dir, None)?;
    info!(logger.clone(), "New wallet in '{:?}'", wallet_dir);
    let panic_logger = logger.clone();
    let prev_hook = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        error!(panic_logger.clone(), "PANIC: {:?}", info);
        prev_hook(info);
    }));
    Ok((wallet_dir, logger, logger_guard))
}

pub trait WalletCore {
    fn internals(&self) -> &WalletInternals;

    fn internals_mut(&mut self) -> &mut WalletInternals;

    fn bdk_wallet(&self) -> &BdkWallet {
        &self.internals().bdk_wallet
    }

    fn bdk_wallet_mut(&mut self) -> &mut BdkWallet {
        &mut self.internals_mut().bdk_wallet
    }

    /// Add the full previous transaction to each PSBT input missing it.
    ///
    /// BDK never sets it for taproot inputs, but its signer refuses to sign without it unless it
    /// already knows the previous transaction, which a separate signer (e.g. for a watch-only or
    /// multisig wallet) doesn't.
    fn add_non_witness_utxos(&self, psbt: &mut Psbt) {
        let tx_graph = self.bdk_wallet().tx_graph();
        for (input, txin) in psbt.inputs.iter_mut().zip(&psbt.unsigned_tx.input) {
            if input.non_witness_utxo.is_none()
                && let Some(prev_tx) = tx_graph.get_tx(txin.previous_output.txid)
            {
                input.non_witness_utxo = Some(prev_tx.as_ref().clone());
            }
        }
    }

    /// Persist the BDK wallet's staged changes through the given rgb-lib transaction.
    ///
    /// The changes are moved out of BDK's stage into `bdk_pending` and only dropped once `txn`
    /// commits, so neither a failed write nor a rollback can lose them: the next `persist_bdk`
    /// writes them again (the mapping is made of upserts, so re-writing is idempotent). This
    /// mirrors [`PersistedWallet::persist`](bdk_wallet::PersistedWallet), where the persister
    /// write is itself the commit.
    fn persist_bdk(&mut self, txn: &DbTxn) -> Result<(), Error> {
        let staged = self.bdk_wallet_mut().take_staged();
        let pending = Arc::clone(&self.internals().bdk_pending);
        {
            let mut guard = pending.lock().expect("bdk_pending is never poisoned");
            if let Some(staged) = staged {
                guard.merge(staged);
            }
            if guard.is_empty() {
                return Ok(());
            }
            txn.update_bdk_changeset(&guard)?;
        }
        let pending_file = self.wallet_dir().join(BDK_PENDING_FILE);
        txn.on_commit(move || {
            pending
                .lock()
                .expect("bdk_pending is never poisoned")
                .take();
            // the changes are in the DB now, so the crash-recovery copy is no longer needed
            let _ = fs::remove_file(pending_file);
        });
        Ok(())
    }

    /// Write the pending BDK changes to disk, outside the rgb-lib transaction.
    ///
    /// The file is read back by [`setup_bdk`] and removed once its contents reach the DB. So is
    /// the temporary file, in case a crash landed between the write and the rename.
    fn flush_bdk_pending(&mut self) -> Result<(), Error> {
        let staged = self.bdk_wallet_mut().take_staged();
        let pending = Arc::clone(&self.internals().bdk_pending);
        let serialized = {
            let mut guard = pending.lock().expect("bdk_pending is never poisoned");
            if let Some(staged) = staged {
                guard.merge(staged);
            }
            if guard.is_empty() {
                return Ok(());
            }
            serde_json::to_vec(&*guard).map_err(InternalError::from)?
        };
        // a crash mid-write cannot leave a half-written file, which would fail to parse on reload
        // and leave the wallet unopenable
        atomic_write(&self.wallet_dir().join(BDK_PENDING_FILE), &serialized)
    }

    /// Persist any pending BDK changes and commit the transaction.
    ///
    /// This is an operation's single persist point: BDK changes accumulate in memory while the
    /// operation runs and reach the DB once, in the same commit as the rgb-lib changes they belong
    /// to. Operations that cannot touch BDK take `&self` and commit the transaction directly.
    fn persist_and_commit(&mut self, txn: DbTxn) -> Result<(), Error> {
        self.persist_bdk(&txn)?;
        txn.commit()
    }

    fn database(&self) -> &RgbLibDatabase {
        &self.internals().database
    }

    fn logger(&self) -> &Logger {
        &self.internals().logger
    }

    fn wallet_data(&self) -> &WalletData {
        &self.internals().wallet_data
    }

    /// Whether the wallet reuses the first address of the keychain instead of deriving a new one:
    /// for every vanilla address (see [`WalletData::address_reuse_vanilla`]) or for the colored
    /// outputs whose address it picks automatically (see
    /// [`WalletData::address_reuse_colored_auto`]).
    fn reuses_address(&self, keychain: KeychainKind) -> bool {
        match keychain {
            KeychainKind::Internal => self.wallet_data().address_reuse_vanilla,
            KeychainKind::External => self.wallet_data().address_reuse_colored_auto,
        }
    }

    fn wallet_dir(&self) -> &PathBuf {
        &self.internals().wallet_dir
    }

    #[cfg(feature = "_online")]
    fn online_data(&self) -> &Option<OnlineData> {
        &self.internals().online_data
    }

    #[cfg(feature = "_online")]
    fn online_data_mut(&mut self) -> &mut Option<OnlineData> {
        &mut self.internals_mut().online_data
    }

    #[cfg(feature = "_online")]
    fn indexer(&self) -> &Indexer {
        &self.online_data().as_ref().unwrap().indexer
    }

    fn spv_resolver(&self) -> Option<&dyn ResolveSpvProof> {
        #[cfg(feature = "_online")]
        {
            self.online_data()
                .as_ref()
                .map(|d| &d.resolver as &dyn ResolveSpvProof)
        }
        #[cfg(not(feature = "_online"))]
        {
            None
        }
    }

    #[cfg(feature = "_online")]
    fn vanilla_sync_lookback(&self) -> u32 {
        self.online_data().as_ref().unwrap().vanilla_sync_lookback
    }

    #[cfg(feature = "_online")]
    fn failed_witness_receive_grace_secs(&self) -> u32 {
        self.online_data()
            .as_ref()
            .unwrap()
            .failed_witness_receive_grace_secs
    }

    #[cfg(feature = "_online")]
    /// The configured EVM RPC URLs, keyed by chain ID
    fn evm_rpc_urls(&self) -> &HashMap<u64, String> {
        &self.online_data().as_ref().unwrap().evm_rpc_urls
    }

    #[cfg(feature = "_online")]
    /// The configured EVM RPC URL for the given chain ID, if any
    fn evm_rpc_url(&self, chain_id: u64) -> Option<&str> {
        self.evm_rpc_urls().get(&chain_id).map(String::as_str)
    }

    #[cfg(feature = "_online")]
    /// The configured EVM chain with the given chain ID, if any
    fn evm_chain(&self, chain_id: u64) -> Option<&EvmChain> {
        self.online_data()
            .as_ref()
            .unwrap()
            .evm_chains
            .get(&chain_id)
    }

    #[cfg(feature = "_online")]
    fn check_online(&self, online: Online) -> Result<(), Error> {
        if let Some(online_data) = &self.online_data() {
            if online_data.id != online.id {
                error!(self.logger(), "Cannot change online object");
                return Err(Error::CannotChangeOnline);
            }
        } else {
            error!(self.logger(), "Wallet is offline");
            return Err(Error::Offline);
        }
        Ok(())
    }

    /// Reconcile the pending witness state with the status of the witness receives it belongs to.
    ///
    /// A witness receive registers its script as pending witness and, once its consignment is
    /// accepted, a TXO flagged as pending witness. Both are meant to live only while the receive is
    /// pending, but the receive may end in ways that leave them behind (e.g. it is failed, or the
    /// counterparty broadcasts despite a refusal), so they are checked against the receive status
    /// on every colored sync:
    /// - the script of a pending receive is kept and a payment to it is a pending witness UTXO
    /// - the script of a failed receive is kept for a grace time (see
    ///   [`OnlineOptions::failed_witness_receive_grace_secs`]), so that a payment the counterparty
    ///   broadcasts anyway is still detected by fast sync, but as an ordinary UTXO
    /// - any other script (failed receive past its grace time, settled receive, or unknown one, e.g.
    ///   deleted) is dropped
    /// - a TXO flagged as pending witness whose receive is not pending anymore gets unflagged
    ///
    /// The script of a receive that gets paid is instead dropped once the TXO paying it is
    /// registered, by [`Self::update_db_colored_txos_from_bdk`].
    ///
    /// Returns the kept scripts, mapped to whether their receive is still pending.
    #[cfg(feature = "_online")]
    fn reconcile_pending_witness(
        &self,
        txn: &DbTxn,
    ) -> Result<HashMap<String, WatchedWitnessScript>, Error> {
        let pending_witness_scripts = txn.iter_pending_witness_scripts()?;
        let pending_witness_txos = txn.iter_pending_witness_txos()?;
        if pending_witness_scripts.is_empty() && pending_witness_txos.is_empty() {
            return Ok(HashMap::new());
        }

        // incoming witness receives that are pending or failed within the grace time, by script
        // and by asset transfer: any other receive is not pending (outgoing transfers can pay one
        // of this wallet's scripts too, when sending to oneself)
        let now = now().unix_timestamp();
        let failed_since = now - self.failed_witness_receive_grace_secs() as i64;
        // a script can be paid by several transfers (reusable invoice or reused address), so it is
        // pending if any of them is
        let mut receives: HashMap<String, WatchedWitnessScript> = HashMap::new();
        // the script of a reusable invoice that can still receive transfers is pending whatever
        // the state of the transfers known so far, as a later one can pay it before its
        // consignment has been accepted
        for invoice in txn.iter_invoices()?.into_iter().filter(|i| i.live(now)) {
            let Some(recipient_id) = txn
                .get_invoice_transfers(invoice.idx)?
                .into_iter()
                .filter(|t| matches!(t.recipient_type, Some(RecipientTypeFull::Witness { .. })))
                .find_map(|t| t.recipient_id)
            else {
                continue;
            };
            let Some(script) = script_buf_from_recipient_id(recipient_id)? else {
                continue;
            };
            receives.insert(
                script.to_hex_string(),
                WatchedWitnessScript {
                    pending: true,
                    shared: true,
                },
            );
        }
        let mut receives_by_asset_transfer: HashMap<i32, DbBatchTransfer> = HashMap::new();
        for (transfer, batch_transfer) in
            txn.get_pending_or_recently_failed_incoming_transfers(failed_since)?
        {
            if !matches!(
                transfer.recipient_type,
                Some(RecipientTypeFull::Witness { .. })
            ) {
                continue;
            }
            let Some(recipient_id) = transfer.recipient_id else {
                continue;
            };
            let Some(script) = script_buf_from_recipient_id(recipient_id)? else {
                continue;
            };
            let entry = receives.entry(script.to_hex_string()).or_default();
            entry.pending |= batch_transfer.status.pending();
            entry.shared |= transfer.receive_dir.is_some();
            receives_by_asset_transfer.insert(transfer.asset_transfer_idx, batch_transfer);
        }

        let mut kept_scripts = HashMap::new();
        for pws in pending_witness_scripts {
            match receives.get(&pws.script) {
                Some(r) => {
                    kept_scripts.insert(pws.script, *r);
                }
                None => {
                    debug!(
                        self.logger(),
                        "Dropping stale pending witness script {}", pws.script
                    );
                    txn.del_pending_witness_script(pws.script)?;
                }
            }
        }

        let receive_colorings = txn.get_receive_colorings_by_txo_idxs(
            pending_witness_txos.iter().map(|t| t.idx).collect(),
        )?;
        for txo in pending_witness_txos {
            // the receive the TXO belongs to: via its receive coloring once the consignment has
            // been accepted, via the script it pays otherwise (detected by a sync before that)
            let receive_pending = match receive_colorings
                .iter()
                .filter(|c| c.txo_idx == txo.idx)
                .find_map(|c| receives_by_asset_transfer.get(&c.asset_transfer_idx))
            {
                Some(batch_transfer) => batch_transfer.status.pending(),
                None => self
                    .bdk_wallet()
                    .tx_graph()
                    .get_txout(txo.outpoint().into())
                    .and_then(|txout| receives.get(&txout.script_pubkey.to_hex_string()))
                    .is_some_and(|r| r.pending),
            };
            if receive_pending {
                continue;
            }
            debug!(
                self.logger(),
                "Clearing pending witness flag of TXO {}, its receive is not pending",
                txo.outpoint()
            );
            let mut txo: DbTxoActMod = txo.into();
            txo.pending_witness = ActiveValue::Set(false);
            txn.update_txo(txo)?;
        }

        Ok(kept_scripts)
    }

    #[cfg(feature = "_online")]
    fn fast_sync_vanilla_spks(&self, lookback: u32) -> HashSet<ScriptBuf> {
        let spk_index = self.bdk_wallet().spk_index();
        let Some(last_revealed) = spk_index.last_revealed_index(KeychainKind::Internal) else {
            return HashSet::new();
        };
        let lookback_anchor = spk_index
            .last_used_index(KeychainKind::Internal)
            .unwrap_or(last_revealed);
        let start = lookback_anchor.saturating_sub(lookback);
        spk_index
            .revealed_keychain_spks(KeychainKind::Internal)
            .filter(|(i, _)| *i >= start && *i <= last_revealed)
            .map(|(_, spk)| spk)
            .collect()
    }

    #[cfg(feature = "_online")]
    fn unconfirmed_colored_spks(&self) -> HashSet<ScriptBuf> {
        let spk_index = self.bdk_wallet().spk_index();
        let mut spks: HashSet<ScriptBuf> = HashSet::new();
        for tx in self
            .bdk_wallet()
            .transactions()
            .filter(|tx| matches!(tx.chain_position, ChainPosition::Unconfirmed { .. }))
        {
            // first input is enough for the indexer's to return the TX info
            for input in tx.tx_node.tx.input.iter() {
                if let Some(((kc, _), txout)) = spk_index.txout(input.previous_output)
                    && kc == KeychainKind::External
                {
                    spks.insert(txout.script_pubkey.clone());
                    break;
                }
            }
        }
        spks
    }

    #[cfg(feature = "_online")]
    fn sync_bdk_and_db_txos(
        &mut self,
        txn: &DbTxn,
        options: SyncOptions,
        include_spent: bool,
    ) -> Result<(), Error> {
        debug!(self.logger(), "Syncing {:?}...", options);

        let pending_witness_scripts = match options.keychain {
            SyncKeychain::Colored => self.reconcile_pending_witness(txn)?,
            SyncKeychain::Vanilla { .. } => HashMap::new(),
        };

        #[cfg(feature = "bitcoind")]
        if let Some((client, bdk_wallet)) = self.internals_mut().bitcoind_and_bdk_mut() {
            // a node has no address index, so there is no per-SPK request to make: whatever the
            // strategy, the wallet is brought up to date by applying every block since its last
            // checkpoint (the first sync scans the whole chain) plus the mempool
            client.sync_bdk_wallet(bdk_wallet)?;
            return self.finish_sync(txn, options, include_spent, &pending_witness_scripts);
        }

        #[cfg(not(any(feature = "electrum", feature = "esplora")))]
        unreachable!("without electrum/esplora the indexer can only be bitcoind");

        #[cfg(any(feature = "electrum", feature = "esplora"))]
        {
            self.sync_bdk_via_requests(options, &pending_witness_scripts)?;
            self.finish_sync(txn, options, include_spent, &pending_witness_scripts)
        }
    }

    /// DB-side bookkeeping shared by both sync paths, run after the BDK wallet has been synced.
    #[cfg(feature = "_online")]
    fn finish_sync(
        &mut self,
        txn: &DbTxn,
        options: SyncOptions,
        include_spent: bool,
        pending_witness_scripts: &HashMap<String, WatchedWitnessScript>,
    ) -> Result<(), Error> {
        if matches!(options.keychain, SyncKeychain::Colored) {
            self.update_db_colored_txos_from_bdk(txn, include_spent, pending_witness_scripts)?;
        }
        debug!(self.logger(), "Synced");
        Ok(())
    }

    /// Sync the BDK wallet via SPK-based requests to an electrum/esplora indexer.
    #[cfg(any(feature = "electrum", feature = "esplora"))]
    fn sync_bdk_via_requests(
        &mut self,
        options: SyncOptions,
        pending_witness_scripts: &HashMap<String, WatchedWitnessScript>,
    ) -> Result<(), Error> {
        let kc = options.keychain.keychain();
        let latest_checkpoint = self.bdk_wallet().latest_checkpoint();
        let update: Update = match options.strategy {
            SyncStrategy::FullScan => {
                let mut iters = self.bdk_wallet().spk_index().all_unbounded_spk_iters();
                let iter = iters.remove(&kc).expect("keychain must exist");
                let request = FullScanRequest::builder()
                    .chain_tip(latest_checkpoint)
                    .spks_for_keychain(kc, iter);
                self.indexer().full_scan(request)?.into()
            }
            SyncStrategy::FullSync => {
                let spks: Vec<ScriptBuf> = self
                    .bdk_wallet()
                    .spk_index()
                    .revealed_keychain_spks(kc)
                    .map(|(_, spk)| spk)
                    .collect();
                let request = SyncRequest::builder()
                    .chain_tip(latest_checkpoint)
                    .spks(spks);
                self.indexer().sync(request)?.into()
            }
            SyncStrategy::FastSync => {
                let mut spks: HashSet<ScriptBuf> = HashSet::new();
                match options.keychain {
                    SyncKeychain::Colored => {
                        spks.extend(
                            pending_witness_scripts
                                .keys()
                                .map(|s| ScriptBuf::from_hex(s).expect("valid script")),
                        );
                        spks.extend(self.unconfirmed_colored_spks());
                    }
                    SyncKeychain::Vanilla { lookback } => {
                        spks.extend(self.fast_sync_vanilla_spks(lookback));
                    }
                }
                let request = SyncRequest::builder()
                    .chain_tip(latest_checkpoint)
                    .spks(spks);
                self.indexer().sync(request)?.into()
            }
        };
        self.bdk_wallet_mut()
            .apply_update(update)
            .map_err(|e| Error::FailedBdkSync {
                details: e.to_string(),
            })?;
        Ok(())
    }

    /// Register in the DB the colored TXOs known to BDK but not to the DB yet.
    ///
    /// `pending_witness_scripts` are the pending witness scripts returned by
    /// [`Self::reconcile_pending_witness`]: a TXO paying one of them is flagged as pending witness
    /// only if its receive is still pending, and the script is dropped as it has been paid, unless
    /// it can be paid by more than one transfer (reusable invoice or reused address), in which
    /// case every new TXO paying it is flagged. The outputs the wallet created for itself, which
    /// it registered before broadcasting them, are neither flagged nor taken as paying the script,
    /// as they can be on an address that also receives transfers (see
    /// [`WalletData::address_reuse_colored_auto`]).
    #[cfg(feature = "_online")]
    fn update_db_colored_txos_from_bdk(
        &mut self,
        txn: &DbTxn,
        include_spent: bool,
        pending_witness_scripts: &HashMap<String, WatchedWitnessScript>,
    ) -> Result<(), Error> {
        let db_txos = txn.iter_txos()?;

        let db_outpoints: HashSet<String> = db_txos
            .iter()
            .filter(|t| t.exists && (include_spent || !t.spent))
            .map(|u| u.outpoint().to_string())
            .collect();
        // registered before being broadcast, not as the payment of a witness receive (which gets
        // a receive coloring when its consignment is accepted, kept if the receive then fails)
        let unbroadcast_txos: Vec<&DbTxo> = db_txos.iter().filter(|t| !t.exists).collect();
        let received_txo_idxs: HashSet<i32> = txn
            .get_receive_colorings_by_txo_idxs(unbroadcast_txos.iter().map(|t| t.idx).collect())?
            .into_iter()
            .map(|c| c.txo_idx)
            .collect();
        let own_outpoints: HashSet<String> = unbroadcast_txos
            .into_iter()
            .filter(|t| !received_txo_idxs.contains(&t.idx))
            .map(|u| u.outpoint().to_string())
            .collect();

        let iter: Box<dyn Iterator<Item = LocalOutput>> = if include_spent {
            Box::new(self.bdk_wallet().list_output())
        } else {
            Box::new(self.bdk_wallet().list_unspent())
        };

        for new_utxo in iter
            .filter(|u| u.keychain == KeychainKind::External)
            .filter(|u| !db_outpoints.contains(&u.outpoint.to_string()))
        {
            let mut new_db_utxo: DbTxoActMod = new_utxo.clone().into();
            let script = new_utxo.txout.script_pubkey.to_hex_string();
            if own_outpoints.contains(&new_utxo.outpoint.to_string()) {
                txn.set_txo(new_db_utxo)?;
                continue;
            }
            if let Some(pws) = pending_witness_scripts.get(&script) {
                new_db_utxo.pending_witness = ActiveValue::Set(pws.pending);
                if !pws.shared {
                    txn.del_pending_witness_script(script)?;
                }
            }
            txn.set_txo(new_db_utxo.clone())?;
        }

        Ok(())
    }

    #[cfg(feature = "_online")]
    fn sync_wallet(
        &mut self,
        txn: &DbTxn,
        options: SyncOptions,
        include_spent: bool,
    ) -> Result<(), Error> {
        self.sync_bdk_and_db_txos(txn, options, include_spent)
    }
}
