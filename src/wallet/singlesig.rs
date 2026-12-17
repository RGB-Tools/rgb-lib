//! RGB singlesig wallet module.
//!
//! This module defines the methods of the [`Wallet`] structure.

use super::*;

/// Max size, in bytes, of a contract consignment file accepted by
/// [`import_contract`](Wallet::import_contract), so that a hostile one, which could be arbitrarily
/// big, is refused before being loaded into memory and validated. The current schemas allow a
/// genesis of about 8MB (IFA), so this covers them with room for bigger future ones.
pub(crate) const MAX_CONTRACT_SIZE: u64 = 16 * 1024 * 1024;

/// Keys for the singlesig wallet.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "camel_case", serde(rename_all = "camelCase"))]
pub struct SinglesigKeys {
    /// Wallet account-level xPub for the vanilla side of the wallet
    pub account_xpub_vanilla: String,
    /// Wallet account-level xPub for the colored side of the wallet
    pub account_xpub_colored: String,
    /// Keychain index for the vanilla-side of the wallet (default: 0)
    #[serde(deserialize_with = "from_str_or_number_optional")]
    pub vanilla_keychain: Option<u8>,
    /// Wallet master fingerprint
    pub master_fingerprint: String,
    /// Wallet mnemonic phrase
    pub mnemonic: Option<String>,
    /// Witness version these keys were derived with
    #[serde(default)]
    pub witness_version: WitnessVersion,
}

impl SinglesigKeys {
    pub(crate) fn build_descriptors(
        &self,
        bitcoin_network: &BitcoinNetwork,
    ) -> Result<(WalletDescriptors, bool), Error> {
        let network_kind = bitcoin_network.network_kind();
        let xpub_rgb = str_to_xpub(&self.account_xpub_colored, &network_kind)?;
        let xpub_btc = str_to_xpub(&self.account_xpub_vanilla, &network_kind)?;
        Ok(if let Some(mnemonic) = &self.mnemonic {
            let descs = get_descriptors(
                bitcoin_network,
                mnemonic,
                self.vanilla_keychain,
                &xpub_btc,
                &xpub_rgb,
                self.witness_version,
            )?;
            // check master fingerprint derived from mnemonic matches provided one
            let mnemonic = Mnemonic::parse_in(Language::English, mnemonic)?;
            let master_xprv = Xpriv::new_master(*bitcoin_network, &mnemonic.to_seed("")).unwrap();
            let master_xpub = Xpub::from_priv(&Secp256k1::new(), &master_xprv);
            let master_fp = master_xpub.fingerprint();
            if master_fp
                != Fingerprint::from_str(&self.master_fingerprint)
                    .map_err(|_| Error::InvalidFingerprint)?
            {
                return Err(Error::FingerprintMismatch);
            }
            (descs, false)
        } else {
            let descs = get_descriptors_from_xpubs(
                bitcoin_network,
                &self.master_fingerprint,
                &xpub_rgb,
                &xpub_btc,
                self.vanilla_keychain,
                self.witness_version,
            )?;
            (descs, true)
        })
    }

    /// Create a new [`SinglesigKeys`] from a [`Keys`] object.
    pub fn from_keys(keys: &Keys, vanilla_keychain: Option<u8>) -> Self {
        Self {
            account_xpub_vanilla: keys.account_xpub_vanilla.clone(),
            account_xpub_colored: keys.account_xpub_colored.clone(),
            vanilla_keychain,
            master_fingerprint: keys.master_fingerprint.clone(),
            mnemonic: Some(keys.mnemonic.clone()),
            witness_version: keys.witness_version,
        }
    }

    /// Create a new [`SinglesigKeys`] from a [`Keys`] object without a mnemonic.
    pub fn from_keys_no_mnemonic(keys: &Keys, vanilla_keychain: Option<u8>) -> Self {
        Self {
            account_xpub_vanilla: keys.account_xpub_vanilla.clone(),
            account_xpub_colored: keys.account_xpub_colored.clone(),
            vanilla_keychain,
            master_fingerprint: keys.master_fingerprint.clone(),
            mnemonic: None,
            witness_version: keys.witness_version,
        }
    }
}

/// An RGB singlesig wallet.
///
/// Can be obtained with the [`Wallet::new`] method.
pub struct Wallet {
    // state shared with the multisig wallet (data, logger, DB, BDK wallet, online data)
    pub(crate) internals: WalletInternals,
    // keys the wallet was created with, the mnemonic is missing for a watch-only wallet
    pub(crate) keys: SinglesigKeys,
    // colored and vanilla signers, empty for a watch-only wallet
    signers: [SignersContainer; 2],
}

impl WalletCore for Wallet {
    fn internals(&self) -> &WalletInternals {
        &self.internals
    }

    fn internals_mut(&mut self) -> &mut WalletInternals {
        &mut self.internals
    }
}

impl WalletBackup for Wallet {}

impl WalletOffline for Wallet {}

#[cfg(feature = "_online")]
impl WalletOnline for Wallet {
    fn wallet_specific_consistency_checks(&mut self, txn: &DbTxn) -> Result<(), Error> {
        self.sync_wallet(
            txn,
            SyncOptions {
                keychain: SyncKeychain::Colored,
                strategy: SyncStrategy::FullScan,
            },
            false,
        )?;
        self.sync_wallet(
            txn,
            SyncOptions {
                keychain: SyncKeychain::Vanilla {
                    lookback: self.vanilla_sync_lookback(),
                },
                strategy: SyncStrategy::FullScan,
            },
            false,
        )?;
        let bdk_utxos: Vec<String> = self
            .bdk_wallet()
            .list_unspent()
            .map(|u| u.outpoint.to_string())
            .collect();
        let bdk_utxos: HashSet<String> = HashSet::from_iter(bdk_utxos);
        let db_utxos: Vec<String> = txn
            .iter_txos()?
            .into_iter()
            .filter(|t| !t.spent && t.exists)
            .map(|u| u.outpoint().to_string())
            .collect();
        let db_utxos: HashSet<String> = HashSet::from_iter(db_utxos);
        // the TX of an outgoing transfer waiting for the counterparty may have been broadcast by
        // a recipient, which leaves its inputs unspent in the DB until the next refresh
        let waiting_counterparty_txids: HashSet<String> = txn
            .iter_batch_transfers()?
            .into_iter()
            .filter(|bt| !bt.incoming && bt.status == TransferStatus::WaitingCounterparty)
            .filter_map(|bt| bt.txid)
            .collect();
        let spent_by_own_transfers: HashSet<String> = self
            .bdk_wallet()
            .transactions()
            .filter(|wallet_tx| {
                waiting_counterparty_txids.contains(&wallet_tx.tx_node.txid.to_string())
            })
            .flat_map(|wallet_tx| {
                wallet_tx
                    .tx_node
                    .tx
                    .input
                    .iter()
                    .map(|i| i.previous_output.to_string())
                    .collect::<Vec<String>>()
            })
            .collect();
        let diff: Vec<&String> = db_utxos
            .difference(&bdk_utxos)
            .filter(|o| !spent_by_own_transfers.contains(*o))
            .collect();
        if !diff.is_empty() {
            return Err(Error::Inconsistency {
                details: format!("spent bitcoins with another wallet: {diff:?}"),
            });
        }
        Ok(())
    }
}

/// Common offline APIs of the wallet.
impl RgbWalletOpsOffline for Wallet {}

/// Common online APIs of the wallet.
#[cfg(feature = "_online")]
impl RgbWalletOpsOnline for Wallet {}

/// Offline APIs of the wallet.
impl Wallet {
    /// Create a new RGB singlesig wallet based on the provided [`WalletData`] and
    /// [`SinglesigKeys`].
    ///
    /// Returns [`Error::WalletAlreadyOpen`] if another instance owns the directory.
    /// Returns [`Error::WalletRestoreIncomplete`] if an interrupted restore needs to be retried.
    pub fn new(wallet_data: WalletData, keys: SinglesigKeys) -> Result<Self, Error> {
        let descriptors = keys.build_descriptors(&wallet_data.bitcoin_network)?;
        if wallet_data.max_allocations_per_utxo == 0 {
            return Err(Error::NoMaxAllocationsPerUtxo);
        }
        let (wallet_dir, directory_lock) =
            lock_wallet_dir(&wallet_data.data_dir, &keys.master_fingerprint, true)?;
        Self::new_locked(wallet_data, keys, wallet_dir, directory_lock, descriptors)
    }

    fn new_locked(
        wallet_data: WalletData,
        keys: SinglesigKeys,
        wallet_dir: PathBuf,
        directory_lock: fs::File,
        descriptors: (WalletDescriptors, bool),
    ) -> Result<Self, Error> {
        let wdata = wallet_data.clone();

        // wallet keys
        let (descs, watch_only) = descriptors;

        // wallet directory and file logging setup
        let (logger, _logger_guard) = setup_new_wallet(&wallet_data, &wallet_dir)?;

        // reject settings the wallet wasn't created with before any of them reaches the database
        WalletManifest::check_settings_unchanged(&wallet_dir, &wallet_data, &keys)?;
        // address reuse can only be turned on when the wallet is created: an existing wallet without
        // a manifest (from before manifest support) was created without it
        if !WalletManifest::exists(&wallet_dir) && db_exists(&wallet_dir) {
            for (setting, value) in [
                ("address_reuse_vanilla", wdata.address_reuse_vanilla),
                (
                    "address_reuse_colored_auto",
                    wdata.address_reuse_colored_auto,
                ),
            ] {
                if value {
                    return Err(Error::WalletSettingMismatch {
                        setting: setting.to_string(),
                        expected: format!("{:?}", false),
                        provided: format!("{:?}", true),
                    });
                }
            }
        }

        // setup rgb-lib DB
        let database = setup_db(&wallet_dir)?;

        // setup the BDK wallet, persisting its data inside the rgb-lib DB
        let bdk_wallet = setup_bdk(
            &database,
            &wallet_dir,
            descs.colored.clone(),
            descs.vanilla.clone(),
            wdata.bitcoin_network,
        )?;

        // migrate any legacy filesystem RGB data into the DB (one-time, no-op otherwise)
        migrate_rgb_fs_to_db(&wallet_dir, &database)?;

        // keep the signing keys outside the BDK wallet
        let signers = if watch_only {
            Default::default()
        } else {
            let network_kind = wdata.bitcoin_network.network_kind();
            let secp = bdk_wallet.secp_ctx();
            let build_signers = |desc: &str, keychain| -> Result<SignersContainer, Error> {
                let (_, keymap) = desc
                    .into_wallet_descriptor(secp, network_kind)
                    .map_err(InternalError::from)?;
                Ok(SignersContainer::build(
                    keymap,
                    bdk_wallet.public_descriptor(keychain),
                    secp,
                ))
            };
            [
                build_signers(&descs.colored, KeychainKind::External)?,
                build_signers(&descs.vanilla, KeychainKind::Internal)?,
            ]
        };

        // setup RGB
        setup_rgb(
            &database,
            wdata.supported_schemas,
            wdata.bitcoin_network,
            wdata.allow_reckless_schemas,
            &logger,
        )?;

        // persist the settings needed to load the wallet back
        WalletManifest::new(&wallet_data, &keys).write(&wallet_dir)?;

        info!(logger, "New wallet completed");
        Ok(Self {
            internals: WalletInternals {
                wallet_data,
                logger,
                _logger_guard,
                database: Arc::new(database),
                wallet_dir,
                bdk_wallet,
                bdk_pending: Arc::new(Mutex::new(ChangeSet::default())),
                #[cfg(feature = "_online")]
                online_data: None,
                _directory_lock: directory_lock,
            },
            keys,
            signers,
        })
    }

    /// Load an existing RGB singlesig wallet, identified by its master fingerprint, from the
    /// wallet directory inside `data_dir`.
    ///
    /// The settings are read back from the manifest that [`Wallet::new`] wrote in the wallet
    /// directory, so they don't need to be supplied again. Pass the `mnemonic` to load a wallet
    /// able to sign, or `None` to load it in watch-only mode.
    ///
    /// Wallets created before manifest support, or never opened with [`Wallet::new`] since, have
    /// no manifest and cannot be loaded; call [`Wallet::new`] once to write one.
    ///
    /// The directory is locked before checking the manifest. If the directory exists, this may
    /// create a persistent `wallet.lock` file even when loading fails.
    ///
    /// Returns [`Error::WalletAlreadyOpen`] if another instance owns the directory.
    /// Returns [`Error::WalletRestoreIncomplete`] if an interrupted restore needs to be retried.
    pub fn load(
        data_dir: &str,
        master_fingerprint: &str,
        mnemonic: Option<String>,
    ) -> Result<Self, Error> {
        let (wallet_dir, directory_lock) = lock_wallet_dir(data_dir, master_fingerprint, false)?;
        let manifest = WalletManifest::read(&wallet_dir)?;
        // a manifest reached via a renamed wallet directory would make `new` set up a second,
        // unrelated wallet at the fingerprint the manifest names
        if manifest.master_fingerprint != master_fingerprint {
            return Err(Error::FingerprintMismatch);
        }
        let (wallet_data, keys) = manifest.into_parts(data_dir.to_string(), mnemonic);
        let descriptors = keys.build_descriptors(&wallet_data.bitcoin_network)?;
        Self::new_locked(wallet_data, keys, wallet_dir, directory_lock, descriptors)
    }

    /// Return the bitcoin keys of the wallet.
    pub fn get_keys(&self) -> SinglesigKeys {
        self.keys.clone()
    }

    /// Return the descriptors of the wallet.
    pub fn get_descriptors(&self) -> WalletDescriptors {
        self.keys
            .build_descriptors(&self.internals.wallet_data.bitcoin_network)
            .expect("already succeeded at wallet creation")
            .0
    }

    fn sign_psbt_impl(
        &self,
        psbt: &mut Psbt,
        sign_options: Option<SignOptions>,
    ) -> Result<(), Error> {
        let sign_options = sign_options.unwrap_or_default();
        let [colored, vanilla] = &self.signers;
        self.bdk_wallet()
            .sign_with_signers(psbt, &[colored, vanilla], sign_options)
            .map_err(InternalError::from)?;
        Ok(())
    }

    /// Sign a PSBT, optionally providing BDK sign options.
    pub fn sign_psbt(
        &self,
        unsigned_psbt: String,
        sign_options: Option<SignOptions>,
    ) -> Result<String, Error> {
        info!(self.logger(), "Signing PSBT...");
        let mut psbt = Psbt::from_str(&unsigned_psbt)?;
        self.sign_psbt_impl(&mut psbt, sign_options)?;
        info!(self.logger(), "Sign PSBT completed");
        Ok(psbt.to_string())
    }

    /// Return a new Bitcoin address from the vanilla wallet, or always the same one if the wallet
    /// reuses its vanilla address (see [`WalletData::address_reuse_vanilla`]).
    pub fn get_address(&mut self) -> Result<String, Error> {
        info!(self.logger(), "Getting address...");
        let address = self.get_output_address(KeychainKind::Internal)?;
        let txn = self.database().begin_transaction()?;
        self.update_backup_info(&txn, false)?;
        self.persist_and_commit(txn)?;
        info!(self.logger(), "Get address completed");
        Ok(address.to_string())
    }

    /// List the pending vanilla transactions that have reserved TXOs in the wallet.
    ///
    /// A vanilla transaction becomes "pending" when the caller invokes a vanilla `_begin` method
    #[cfg_attr(
        feature = "_online",
        doc = "(e.g. [`send_btc_begin`](Wallet::send_btc_begin))"
    )]
    #[cfg_attr(not(feature = "_online"), doc = "(e.g. `send_btc_begin`)")]
    /// with `dry_run = false`. The reserved
    /// TXOs are freed when the matching `_end` method is called or via
    /// [`abort_pending_vanilla_tx`](Wallet::abort_pending_vanilla_tx).
    pub fn list_pending_vanilla_txs(&self) -> Result<Vec<PendingVanillaTx>, Error> {
        info!(self.logger(), "Listing pending vanilla TXs...");
        let txn = self.database().begin_transaction()?;
        let reserved_idxs: Vec<i32> = txn
            .iter_reserved_txos()?
            .into_iter()
            .filter_map(|r| r.reserved_for_vanilla)
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let result = if reserved_idxs.is_empty() {
            vec![]
        } else {
            txn.get_wallet_transactions_by_idxs(&reserved_idxs)?
                .into_iter()
                .map(|wt| PendingVanillaTx {
                    txid: wt.txid,
                    r#type: wt.r#type,
                })
                .collect()
        };
        txn.commit()?;
        info!(self.logger(), "List pending vanilla TXs completed");
        Ok(result)
    }

    /// Abort a pending vanilla transaction, releasing the TXOs it reserved.
    ///
    /// Errors with [`Error::CannotAbortPendingVanillaTx`] if no pending vanilla transaction with
    /// the given `txid` is found (e.g. because it was never created by the wallet, was already
    /// aborted or has been broadcast).
    pub fn abort_pending_vanilla_tx(&self, txid: String) -> Result<(), Error> {
        info!(self.logger(), "Aborting pending vanilla TX {}...", txid);
        let txn = self.database().begin_transaction()?;
        let (wt, reservations) = txn
            .get_wallet_transaction_with_reserved_txos_by_txid(&txid)?
            .ok_or(Error::CannotAbortPendingVanillaTx)?;
        if reservations.is_empty() {
            return Err(Error::CannotAbortPendingVanillaTx);
        }
        txn.del_wallet_transaction(wt.idx)?; // relies on cascade to delete reserved txos
        self.update_backup_info(&txn, false)?;
        txn.commit()?;
        info!(self.logger(), "Abort pending vanilla TX completed");
        Ok(())
    }

    /// Import the RGB contract (no bundles, as exported by
    /// [`export_contract`](Wallet::export_contract)) at the provided `contract_path`, making it
    /// known to the wallet, with no allocations.
    ///
    /// The consignment is validated and its contract must not be already known to the wallet. A
    /// file that isn't a contract consignment is refused with [`Error::InvalidContract`], one
    /// larger than 16MB with [`Error::FileTooLarge`].
    ///
    /// Media of the contract is taken from the files already present in the wallet media directory,
    /// falling back to the provided `media_file_paths` (matched by content hash). A contract
    /// defining media that is neither already present nor provided cannot be imported.
    pub fn import_contract(
        &self,
        contract_path: String,
        media_file_paths: Vec<String>,
    ) -> Result<(), Error> {
        info!(self.logger(), "Importing contract...");
        let invalid_file_path = || Error::InvalidFilePath {
            file_path: contract_path.clone(),
        };
        // the size is checked on the opened file, which is then read only up to the max size
        let contract_file = fs::File::open(&contract_path).map_err(|_| invalid_file_path())?;
        let contract_file_metadata = contract_file.metadata()?;
        if !contract_file_metadata.is_file() {
            return Err(invalid_file_path());
        }
        if contract_file_metadata.len() > MAX_CONTRACT_SIZE {
            return Err(Error::FileTooLarge {
                file_path: contract_path,
                max_size: MAX_CONTRACT_SIZE,
            });
        }
        let contract = Contract::load(contract_file.take(MAX_CONTRACT_SIZE)).map_err(|_| {
            Error::InvalidContract {
                file_path: contract_path.clone(),
            }
        })?;
        let asset_id = contract.contract_id().to_string();
        let asset_schema: AssetSchema = contract.schema_id().try_into()?;
        self.check_schema_support(&asset_schema)?;

        let check_unknown = |txn: &DbTxn| match txn.get_asset(asset_id.clone())? {
            Some(_) => Err(Error::AssetAlreadyKnown {
                asset_id: asset_id.clone(),
            }),
            None => Ok(()),
        };
        // checked before validating, which can be slow, in its own transaction so that the DB isn't
        // blocked while validating
        let txn = self.database().begin_transaction()?;
        check_unknown(&txn)?;
        txn.commit()?;

        // a contract has no witnesses nor claims
        let validation_config = ValidationConfig {
            chain_net: self.chain_net(),
            ..Default::default()
        };
        let valid_contract = validate_consignment_internal(
            &contract,
            None,
            &DumbResolver,
            ClaimResolution::Resolver(None),
            &validation_config,
        )?;

        let txn = self.database().begin_transaction()?;
        // checked again, as the contract might have been imported while validating
        check_unknown(&txn)?;
        let mut stock = self.rgb_stock(&txn)?;
        let attachments = self.extract_attachments(&stock, &valid_contract, asset_schema)?;
        let Some(saved_media_paths) =
            self.save_provided_attachments(attachments, &media_file_paths)?
        else {
            return Err(Error::InvalidAttachments {
                details: s!("media defined by the contract was not provided"),
            });
        };
        // the media saved above is removed if the contract then cannot be saved
        let saved = self
            .save_new_asset_internal(&txn, &mut stock, asset_schema, valid_contract, None)
            .and_then(|_| self.update_backup_info(&txn, false))
            .and_then(|_| txn.commit());
        if let Err(e) = saved {
            self.discard_media_files(&saved_media_paths);
            return Err(e);
        }
        info!(self.logger(), "Import contract '{}' completed", asset_id);
        Ok(())
    }

    fn finalize_offline_issuance<T: IssuedAssetDetails>(
        &self,
        txn: &DbTxn,
        issue_data: &IssueData,
    ) -> Result<T, Error> {
        let mut stock = self.rgb_stock(txn)?;
        let asset = self.import_and_save_contract(txn, issue_data, &mut stock)?;
        T::from_issuance(txn, self, &asset, issue_data)
    }

    /// Issue a new RGB NIA asset with the provided `ticker`, `name`, `precision` and `amounts`,
    /// then return it.
    ///
    /// At least 1 amount needs to be provided and the sum of all amounts cannot exceed the maximum
    /// `u64` value.
    ///
    /// If `amounts` contains more than 1 element, each one will be issued as a separate allocation
    /// for the same asset (on a separate UTXO that needs to be already available).
    pub fn issue_asset_nia(
        &self,
        ticker: String,
        name: String,
        precision: u8,
        amounts: Vec<u64>,
    ) -> Result<AssetNIA, Error> {
        info!(self.logger(), "Issuing NIA...");
        let txn = self.database().begin_transaction()?;
        let issue_data = self.create_nia_contract(&txn, ticker, name, precision, amounts)?;
        let res = self.finalize_offline_issuance(&txn, &issue_data)?;
        self.update_backup_info(&txn, false)?;
        txn.commit()?;
        info!(self.logger(), "Issue asset NIA completed");
        Ok(res)
    }

    /// Issue a new RGB UDA asset with the provided `ticker`, `name`, optional `details` and
    /// `precision`, then return it.
    ///
    /// An optional `media_file_path` containing the path to a media file can be provided. Its hash
    /// and mime type will be encoded in the contract.
    ///
    /// An optional `attachments_file_paths` containing paths to extra media files can be provided.
    /// Their hash and mime type will be encoded in the contract.
    pub fn issue_asset_uda(
        &self,
        ticker: String,
        name: String,
        details: Option<String>,
        precision: u8,
        media_file_path: Option<String>,
        attachments_file_paths: Vec<String>,
    ) -> Result<AssetUDA, Error> {
        info!(self.logger(), "Issuing UDA...");
        let txn = self.database().begin_transaction()?;
        let issue_data = self.create_uda_contract(
            &txn,
            ticker,
            name,
            details,
            precision,
            media_file_path,
            attachments_file_paths,
        )?;
        let res = self.finalize_offline_issuance(&txn, &issue_data)?;
        self.update_backup_info(&txn, false)?;
        txn.commit()?;
        info!(self.logger(), "Issue asset UDA completed");
        Ok(res)
    }

    /// Issue a new RGB CFA asset with the provided `name`, optional `details`, `precision` and
    /// `amounts`, then return it.
    ///
    /// An optional `file_path` containing the path to a media file can be provided. Its hash and
    /// mime type will be encoded in the contract.
    ///
    /// At least 1 amount needs to be provided and the sum of all amounts cannot exceed the maximum
    /// `u64` value.
    ///
    /// If `amounts` contains more than 1 element, each one will be issued as a separate allocation
    /// for the same asset (on a separate UTXO that needs to be already available).
    pub fn issue_asset_cfa(
        &self,
        name: String,
        details: Option<String>,
        precision: u8,
        amounts: Vec<u64>,
        file_path: Option<String>,
    ) -> Result<AssetCFA, Error> {
        info!(self.logger(), "Issuing CFA...");
        let txn = self.database().begin_transaction()?;
        let issue_data =
            self.create_cfa_contract(&txn, name, details, precision, amounts, file_path)?;
        let res = self.finalize_offline_issuance(&txn, &issue_data)?;
        self.update_backup_info(&txn, false)?;
        txn.commit()?;
        info!(self.logger(), "Issue asset CFA completed");
        Ok(res)
    }

    /// Issue a new RGB IFA asset with the provided `ticker`, `name`, `precision`, `amounts` and
    /// `inflation_amounts`, then return it.
    ///
    /// The `ticker` is optional and, if provided, can contain any Unicode characters, up to 16.
    ///
    /// At least 1 amount needs to be provided and the sum of all amounts cannot exceed the maximum
    /// `u64` value.
    ///
    /// If `amounts` contains more than 1 element, each one will be issued as a separate allocation
    /// for the same asset (on a separate UTXO that needs to be already available).
    ///
    /// The `inflation_amounts` can be empty. If provided the sum of its elements plus the sum of
    /// `amounts` cannot exceed the maximum `u64` value.
    ///
    /// If `link_right` is true, a link right is issued, on a separate UTXO, which can be spent
    /// once to link to another contract (see
    #[cfg_attr(feature = "_online", doc = "[`link`](Wallet::link)).")]
    #[cfg_attr(not(feature = "_online"), doc = "`link`).")]
    ///
    /// The optional `linked_from_contract` is the ID of the contract this is linked from. The
    /// wallet needs to know it, to check it can link to the contract being issued: its schema
    /// needs to support links and it needs to be unlinked. Set `skip_contract_checks` to skip
    /// these checks and link from a contract the wallet cannot check, e.g. one it doesn't know.
    #[allow(clippy::too_many_arguments)]
    pub fn issue_asset_ifa(
        &self,
        ticker: Option<String>,
        name: String,
        precision: u8,
        amounts: Vec<u64>,
        inflation_amounts: Vec<u64>,
        reject_list_url: Option<String>,
        link_right: bool,
        linked_from_contract: Option<String>,
        skip_contract_checks: bool,
    ) -> Result<AssetIFA, Error> {
        info!(self.logger(), "Issuing IFA...");
        let txn = self.database().begin_transaction()?;
        let issue_data = self.create_ifa_contract(
            &txn,
            ticker,
            name,
            precision,
            amounts,
            inflation_amounts,
            reject_list_url,
            link_right,
            linked_from_contract,
            skip_contract_checks,
        )?;
        let res = self.finalize_offline_issuance(&txn, &issue_data)?;
        self.update_backup_info(&txn, false)?;
        txn.commit()?;
        info!(self.logger(), "Issue asset IFA completed");
        Ok(res)
    }

    /// Issue a new RGB BFA asset with the provided `ticker`, `name` and `precision`, bridging the
    /// asset from the bridge contract at the provided `contract_address` on the EVM chain with
    /// the provided EIP-155 `chain_id`, then return it.
    ///
    /// The `ticker` is optional and, if provided, can contain any Unicode characters, up to 16.
    ///
    /// The initial supply is zero: assets enter circulation via mint operations (see
    #[cfg_attr(feature = "_online", doc = "[`mint_begin`](Wallet::mint_begin)),")]
    #[cfg_attr(not(feature = "_online"), doc = "`mint_begin`),")]
    /// backed by tokens locked on the bridge contract.
    ///
    /// The bridge location (chain ID and contract address) is committed in the asset's genesis
    /// and cannot be changed afterwards: mint operations and their validation use the EVM RPC
    /// endpoint configured for that chain (see
    #[cfg_attr(feature = "_online", doc = "[`OnlineOptions::evm_chains`]),")]
    #[cfg_attr(not(feature = "_online"), doc = "`OnlineOptions::evm_chains`),")]
    /// checking it is
    /// actually on it.
    ///
    /// If a `reject_list_address` is provided, the asset commits to the reject list kept by the
    /// `IRgbRejectList` contract at that address, on the same chain as the bridge. Transfers
    /// are then checked against it, which needs the same EVM RPC endpoint.
    ///
    /// At least 1 mint right needs to be requested via `mint_rights`. Each one will be issued
    /// as a separate allocation (on a separate UTXO that needs to be already available).
    ///
    /// If `link_right` is true, a link right is issued, on a separate UTXO, which can be spent
    /// once to link to another contract (see
    #[cfg_attr(feature = "_online", doc = "[`link`](Wallet::link)).")]
    #[cfg_attr(not(feature = "_online"), doc = "`link`).")]
    ///
    /// The optional `linked_from_contract` is the ID of the contract this is linked from. The
    /// wallet needs to know it, to check it can link to the contract being issued: its schema
    /// needs to support links and it needs to be unlinked. Set `skip_contract_checks` to skip
    /// these checks and link from a contract the wallet cannot check, e.g. one it doesn't know.
    #[allow(clippy::too_many_arguments)]
    pub fn issue_asset_bfa(
        &self,
        ticker: Option<String>,
        name: String,
        precision: u8,
        mint_rights: u8,
        chain_id: u64,
        contract_address: String,
        reject_list_address: Option<String>,
        link_right: bool,
        linked_from_contract: Option<String>,
        skip_contract_checks: bool,
    ) -> Result<AssetBFA, Error> {
        info!(self.logger(), "Issuing BFA...");
        let txn = self.database().begin_transaction()?;
        let issue_data = self.create_bfa_contract(
            &txn,
            ticker,
            name,
            precision,
            mint_rights,
            chain_id,
            contract_address,
            reject_list_address,
            link_right,
            linked_from_contract,
            skip_contract_checks,
        )?;
        let res = self.finalize_offline_issuance(&txn, &issue_data)?;
        self.update_backup_info(&txn, false)?;
        txn.commit()?;
        info!(self.logger(), "Issue asset BFA completed");
        Ok(res)
    }

    /// Blind an UTXO to receive RGB assets and return the resulting [`ReceiveData`].
    ///
    /// An optional asset ID can be specified, which will be embedded in the invoice, resulting in
    /// the refusal of the transfer if the asset doesn't match.
    ///
    /// An optional amount can be specified, which will be embedded in the invoice. The received
    /// amount is checked according to the `receive_amount_policy` (see [`ReceiveAmountPolicy`]).
    /// Received assignments of a type other than the requested one are refused (unless
    /// [`Assignment::Any`] is requested).
    ///
    /// A UTXO holds at most one mint right of an asset: an invoice requesting one
    /// ([`Assignment::MintRight`]) blinds a UTXO that doesn't hold one and isn't due to receive
    /// one, and a transfer paying a mint right to a UTXO holding one (e.g. through an invoice
    /// requesting [`Assignment::Any`]) is refused.
    ///
    /// An expiration UTC timestamp must be specified, which will set the expiration of the
    /// invoice and the transfer. An expiration more than [`MAX_EXPIRATION_SECS`] in the future is
    /// refused.
    ///
    /// The `online` object is required when transport endpoints are provided, since the recipient
    /// ID is reserved on their proxies, and can be `None` for the out-of-band exchange.
    ///
    /// Each endpoint in the provided `transport_endpoints` list will be used as RGB data exchange
    /// medium. The list can contain at most 1 endpoint, as each proxy enforces the invoice `quota`
    /// on its own; strings specifying invalid endpoints will cause an error to be raised. A valid
    /// endpoint string encodes an
    /// [`RgbTransport`](https://docs.rs/rgb-invoicing/latest/rgbinvoice/enum.RgbTransport.html).
    /// At the moment the only supported variant is JsonRpc (e.g. `rpc://127.0.0.1` or
    /// `rpcs://example.com`).
    /// Providing an empty list selects the out-of-band exchange: the invoice carries no transport
    /// endpoints and the consignment and ACK are exchanged out-of-band (see
    #[cfg_attr(
        feature = "_online",
        doc = "[`provide_out_of_band_consignment`](Wallet::provide_out_of_band_consignment) and"
    )]
    #[cfg_attr(
        not(feature = "_online"),
        doc = "`provide_out_of_band_consignment` and"
    )]
    #[cfg_attr(
        feature = "_online",
        doc = "[`provide_out_of_band_ack`](Wallet::provide_out_of_band_ack)),"
    )]
    #[cfg_attr(not(feature = "_online"), doc = "`provide_out_of_band_ack`),")]
    /// without using automated
    /// transport endpoints.
    ///
    /// The `min_confirmations` number determines the minimum number of confirmations needed for
    /// the transaction anchoring the transfer for it to be considered final and move (while
    /// refreshing) to the [`TransferStatus::Settled`] status.
    ///
    /// An optional `quota` (default 1) sets the number of transfers the invoice can receive. A
    /// reusable invoice (quota greater than 1) requires transport endpoints. Each transfer received
    /// after the first one gets a transfer of its own, which is created when refreshing. The
    /// blinded UTXO keeps room for the transfers the invoice can still receive and cannot be spent
    /// until a transfer posted before the invoice expiration can no longer be downloaded (the
    /// expiration plus the longest retention grace among the proxies the invoice is reserved on).
    pub fn blind_receive(
        &mut self,
        online: Option<Online>,
        asset_id: Option<String>,
        assignment: Assignment,
        receive_amount_policy: ReceiveAmountPolicy,
        expiration_timestamp: u64,
        transport_endpoints: Vec<String>,
        min_confirmations: u8,
        encryption: Option<Encryption>,
        quota: Option<u32>,
    ) -> Result<ReceiveData, Error> {
        info!(
            self.logger(),
            "Receiving via blinded UTXO for asset '{:?}' with expiration '{}'...",
            asset_id,
            expiration_timestamp,
        );
        let txn = self.database().begin_transaction()?;
        let receive_data_internal = self.create_receive_data(
            &txn,
            online,
            asset_id,
            assignment,
            receive_amount_policy,
            expiration_timestamp as i64,
            transport_endpoints,
            RecipientType::Blind,
            encryption,
            quota.unwrap_or(1),
            None,
        )?;
        let batch_transfer_idx =
            self.store_receive_transfer(&txn, &receive_data_internal, min_confirmations)?;
        self.update_backup_info(&txn, false)?;
        self.persist_and_commit(txn)?;
        info!(self.logger(), "Blind receive completed");
        Ok(ReceiveData {
            invoice: receive_data_internal.invoice_string,
            recipient_id: receive_data_internal.recipient_id,
            expiration_timestamp: receive_data_internal.expiration_timestamp as u64,
            batch_transfer_idx,
            public_key: hex::encode(&receive_data_internal.recipient_pubkey),
            address: receive_data_internal.address,
        })
    }

    /// Create an address to receive RGB assets and return the resulting [`ReceiveData`].
    ///
    /// An optional asset ID can be specified, which will be embedded in the invoice, resulting in
    /// the refusal of the transfer if the asset doesn't match.
    ///
    /// An optional amount can be specified, which will be embedded in the invoice. The received
    /// amount is checked according to the `receive_amount_policy` (see [`ReceiveAmountPolicy`]).
    /// Received assignments of a type other than the requested one are refused (unless
    /// [`Assignment::Any`] is requested).
    ///
    /// An expiration UTC timestamp must be specified, which will set the expiration of the
    /// invoice and the transfer. An expiration more than [`MAX_EXPIRATION_SECS`] in the future is
    /// refused.
    ///
    /// The `online` object is required when transport endpoints are provided, since the recipient
    /// ID is reserved on their proxies, and can be `None` for the out-of-band exchange.
    ///
    /// Each endpoint in the provided `transport_endpoints` list will be used as RGB data exchange
    /// medium. The list can contain at most 1 endpoint, as each proxy enforces the invoice `quota`
    /// on its own; strings specifying invalid endpoints will cause an error to be raised. A valid
    /// endpoint string encodes an
    /// [`RgbTransport`](https://docs.rs/rgb-invoicing/latest/rgbinvoice/enum.RgbTransport.html).
    /// At the moment the only supported variant is JsonRpc (e.g. `rpc://127.0.0.1` or
    /// `rpcs://example.com`).
    /// Providing an empty list selects the out-of-band exchange: the invoice carries no transport
    /// endpoints and the consignment and ACK are exchanged out-of-band (see
    #[cfg_attr(
        feature = "_online",
        doc = "[`provide_out_of_band_consignment`](Wallet::provide_out_of_band_consignment) and"
    )]
    #[cfg_attr(
        not(feature = "_online"),
        doc = "`provide_out_of_band_consignment` and"
    )]
    #[cfg_attr(
        feature = "_online",
        doc = "[`provide_out_of_band_ack`](Wallet::provide_out_of_band_ack)),"
    )]
    #[cfg_attr(not(feature = "_online"), doc = "`provide_out_of_band_ack`),")]
    /// without using automated
    /// transport endpoints.
    ///
    /// The `min_confirmations` number determines the minimum number of confirmations needed for
    /// the transaction anchoring the transfer for it to be considered final and move (while
    /// refreshing) to the [`TransferStatus::Settled`] status.
    ///
    /// An optional `quota` (default 1) sets the number of transfers the invoice can receive. A
    /// reusable invoice (quota greater than 1) requires transport endpoints. Each transfer received
    /// after the first one gets a transfer of its own, which is created when refreshing. Every
    /// transfer to a reusable invoice uses a different seal blinding, derived from the keys of the
    /// parties, which identifies the output paying it. The outputs paying a reusable invoice cannot
    /// be spent until the transfer each pays has been accepted.
    ///
    /// An optional `address` reuses an address paid by earlier witness receives (e.g. to give a
    /// user the same deposit address every time), instead of a new one. Its value is the
    /// [`ReceiveData::address`] of an earlier witness receive. The address must be a revealed
    /// address of the colored keychain and no earlier witness receive on it must have used the
    /// out-of-band exchange, otherwise an [`Error::CannotReuseAddress`] is returned. Reusing an
    /// address requires transport endpoints, otherwise an [`Error::UnsupportedAddressReuse`] is
    /// returned. Each transfer paying it uses a different seal blinding, derived from the keys of
    /// the parties, which identifies the output paying it. The invoices on the same address share
    /// its recipient ID, so a sender can't pay more than one of them in the same batch (it would
    /// get an [`Error::RecipientIDDuplicated`]).
    ///
    /// The wallet can't tell what a new output on a reused address carries until a transfer claims
    /// it, except for the outputs the wallet creates for itself, which are registered before being
    /// broadcast. Until then, the output can't be used in RGB operations: it can't receive
    /// allocations and RGB sends can't spend it. It stays like this while any receive on the
    /// address is pending, so an output no transfer claims (e.g. dust) is only released once no
    /// receive on the address is pending: an address that always has a pending receive can keep
    /// it unusable indefinitely. Reusing an address also links on-chain all the payments to it.
    pub fn witness_receive(
        &mut self,
        online: Option<Online>,
        asset_id: Option<String>,
        assignment: Assignment,
        receive_amount_policy: ReceiveAmountPolicy,
        expiration_timestamp: u64,
        transport_endpoints: Vec<String>,
        min_confirmations: u8,
        encryption: Option<Encryption>,
        quota: Option<u32>,
        address: Option<String>,
    ) -> Result<ReceiveData, Error> {
        info!(
            self.logger(),
            "Receiving via witness TX for asset '{:?}' with expiration '{}'...",
            asset_id,
            expiration_timestamp,
        );
        let txn = self.database().begin_transaction()?;
        let receive_data_internal = self.create_receive_data(
            &txn,
            online,
            asset_id,
            assignment,
            receive_amount_policy,
            expiration_timestamp as i64,
            transport_endpoints,
            RecipientType::Witness,
            encryption,
            quota.unwrap_or(1),
            address,
        )?;
        let batch_transfer_idx =
            self.store_receive_transfer(&txn, &receive_data_internal, min_confirmations)?;
        self.update_backup_info(&txn, false)?;
        self.persist_and_commit(txn)?;
        info!(self.logger(), "Witness receive completed");
        Ok(ReceiveData {
            invoice: receive_data_internal.invoice_string,
            recipient_id: receive_data_internal.recipient_id,
            expiration_timestamp: receive_data_internal.expiration_timestamp as u64,
            batch_transfer_idx,
            public_key: hex::encode(&receive_data_internal.recipient_pubkey),
            address: receive_data_internal.address,
        })
    }
}

/// Online APIs of the wallet.
#[cfg(feature = "_online")]
impl Wallet {
    pub(crate) fn watch_only(&self) -> bool {
        self.keys.mnemonic.is_none()
    }

    /// The path of the fascia file of an operation that has been begun, `None` if as a dry run,
    /// which saves nothing.
    fn begun_fascia_path(&self, begin_operation_data: &BeginOperationData) -> Option<String> {
        begin_operation_data.batch_transfer_idx.map(|_| {
            let txid = begin_operation_data.psbt.unsigned_tx.compute_txid();
            self.get_transfer_dir(&txid.to_string())
                .join(FASCIA_FILE)
                .to_string_lossy()
                .to_string()
        })
    }

    fn check_xprv(&self) -> Result<(), Error> {
        if self.watch_only() {
            error!(self.logger(), "Invalid operation for a watch only wallet");
            return Err(Error::WatchOnly);
        }
        Ok(())
    }

    /// Create new UTXOs.
    ///
    /// This calls [`create_utxos_begin`](Wallet::create_utxos_begin), signs the resulting PSBT and
    /// finally calls [`create_utxos_end`](Wallet::create_utxos_end).
    ///
    /// A wallet with private keys is required.
    pub fn create_utxos(
        &mut self,
        online: Online,
        up_to: bool,
        num: Option<u8>,
        size: Option<u32>,
        fee_rate: u64,
        skip_sync: bool,
    ) -> Result<u8, Error> {
        info!(self.logger(), "Creating UTXOs...");
        self.check_xprv()?;
        self.check_online(online)?;
        let txn = self.database().begin_transaction()?;
        let mut psbt =
            self.create_utxos_begin_impl(&txn, up_to, num, size, fee_rate, skip_sync, false)?;
        self.sign_psbt_impl(&mut psbt, None)?;
        let res = self.create_utxos_end_impl(&txn, &psbt)?;
        self.update_backup_info(&txn, false)?;
        self.persist_and_commit(txn)?;
        info!(self.logger(), "Create UTXOs completed");
        Ok(res)
    }

    /// Prepare the PSBT to create new UTXOs to hold RGB allocations with the provided `fee_rate`
    /// (in sat/vB).
    ///
    /// If `up_to` is false, just create the required UTXOs, if it is true, create as many UTXOs as
    /// needed to reach the requested number or return an error if none need to be created.
    ///
    /// Providing the optional `num` parameter requests that many UTXOs, if it's not specified the
    /// default number (5<!--UTXO_NUM-->) is used.
    ///
    /// Providing the optional `size` parameter requests that UTXOs be created of that size (in
    /// sats), if it's not specified the default one (1000<!--UTXO_SIZE-->) is used.
    ///
    /// If not enough bitcoin funds are available to create the requested (or default) number of
    /// UTXOs, the number is decremented by one until it is possible to complete the operation. If
    /// the number reaches zero, an error is returned.
    ///
    /// If `dry_run` is true nothing is saved: the selected vanilla TXOs are not reserved and the
    /// returned PSBT cannot be completed with [`create_utxos_end`](Wallet::create_utxos_end),
    /// which fails with [`Error::UnknownTransfer`]. It only tells that the operation can be
    /// prepared, and how (e.g. with which inputs and fee).
    ///
    /// Signing of the returned PSBT needs to be carried out separately. The signed PSBT then needs
    /// to be fed to the [`create_utxos_end`](Wallet::create_utxos_end) function.
    ///
    /// This doesn't require the wallet to have private keys.
    ///
    /// Returns a PSBT ready to be signed.
    pub fn create_utxos_begin(
        &mut self,
        online: Online,
        up_to: bool,
        num: Option<u8>,
        size: Option<u32>,
        fee_rate: u64,
        skip_sync: bool,
        dry_run: bool,
    ) -> Result<String, Error> {
        info!(self.logger(), "Creating UTXOs (begin)...");
        self.check_online(online)?;
        let txn = self.database().begin_transaction()?;
        let res =
            self.create_utxos_begin_impl(&txn, up_to, num, size, fee_rate, skip_sync, dry_run)?;
        if !dry_run {
            self.update_backup_info(&txn, false)?;
        }
        self.persist_and_commit(txn)?;
        info!(self.logger(), "Create UTXOs (begin) completed");
        Ok(res.to_string())
    }

    /// Broadcast the provided PSBT to create new UTXOs.
    ///
    /// The provided PSBT, prepared with the [`create_utxos_begin`](Wallet::create_utxos_begin)
    /// function, needs to have already been signed.
    ///
    /// This doesn't require the wallet to have private keys.
    ///
    /// Returns the number of created UTXOs.
    pub fn create_utxos_end(&mut self, online: Online, signed_psbt: String) -> Result<u8, Error> {
        info!(self.logger(), "Creating UTXOs (end)...");
        self.check_online(online)?;
        let psbt = Psbt::from_str(&signed_psbt)?;
        let txn = self.database().begin_transaction()?;
        let res = self.create_utxos_end_impl(&txn, &psbt)?;
        self.update_backup_info(&txn, false)?;
        self.persist_and_commit(txn)?;
        info!(self.logger(), "Create UTXOs (end) completed");
        Ok(res)
    }

    /// Return the existing or freshly generated wallet [`Online`] data.
    ///
    /// See [`OnlineOptions`] for details on the available options.
    pub fn go_online(&mut self, online_options: OnlineOptions) -> Result<Online, Error> {
        info!(self.logger(), "Going online...");
        let online = self.go_online_impl(&online_options)?;
        info!(self.logger(), "Go online completed");
        Ok(online)
    }

    /// Send bitcoin funds to the provided address.
    ///
    /// This calls [`drain_to_begin`](Wallet::drain_to_begin), signs the resulting PSBT and finally
    /// calls [`drain_to_end`](Wallet::drain_to_end).
    ///
    /// A wallet with private keys is required.
    pub fn drain_to(
        &mut self,
        online: Online,
        address: String,
        fee_rate: u64,
    ) -> Result<String, Error> {
        info!(self.logger(), "Draining to '{}'...", address);
        self.check_xprv()?;
        self.check_online(online)?;
        let txn = self.database().begin_transaction()?;
        let mut psbt = self.drain_to_begin_impl(&txn, address, fee_rate, false)?;
        self.sign_psbt_impl(&mut psbt, None)?;
        let tx = self.drain_to_end_impl(&txn, &psbt)?;
        self.update_backup_info(&txn, false)?;
        self.persist_and_commit(txn)?;
        info!(self.logger(), "Drain completed");
        Ok(tx.compute_txid().to_string())
    }

    /// Prepare the PSBT to send all bitcoin funds to the provided `address` with the provided
    /// `fee_rate` (in sat/vB).
    ///
    /// <div class="warning">Warning: draining all funds is a destructive and irreversible
    /// operation, only do this if you know what you're doing! After draining the wallet will not
    /// be usable anymore.</div>
    ///
    /// If `dry_run` is true nothing is saved: the selected vanilla TXOs are not reserved and the
    /// returned PSBT cannot be completed with [`drain_to_end`](Wallet::drain_to_end), which fails
    /// with [`Error::UnknownTransfer`]. It only tells that the operation can be prepared, and how
    /// (e.g. with which inputs and fee).
    ///
    /// Signing of the returned PSBT needs to be carried out separately. The signed PSBT then needs
    /// to be fed to the [`drain_to_end`](Wallet::drain_to_end) function.
    ///
    /// This doesn't require the wallet to have private keys.
    ///
    /// Returns a PSBT ready to be signed.
    pub fn drain_to_begin(
        &mut self,
        online: Online,
        address: String,
        fee_rate: u64,
        dry_run: bool,
    ) -> Result<String, Error> {
        info!(self.logger(), "Draining (begin) to '{}'...", address);
        self.check_online(online)?;
        let txn = self.database().begin_transaction()?;
        let psbt = self.drain_to_begin_impl(&txn, address, fee_rate, dry_run)?;
        if !dry_run {
            self.update_backup_info(&txn, false)?;
        }
        self.persist_and_commit(txn)?;
        info!(self.logger(), "Drain (begin) completed");
        Ok(psbt.to_string())
    }

    /// Broadcast the provided PSBT to send bitcoin funds.
    ///
    /// The provided PSBT, prepared with the [`drain_to_begin`](Wallet::drain_to_begin) function,
    /// needs to have already been signed.
    ///
    /// This doesn't require the wallet to have private keys.
    ///
    /// Returns the TXID of the transaction that's been broadcast.
    pub fn drain_to_end(&mut self, online: Online, signed_psbt: String) -> Result<String, Error> {
        info!(self.logger(), "Draining (end)...");
        self.check_online(online)?;
        let psbt = Psbt::from_str(&signed_psbt)?;
        let txn = self.database().begin_transaction()?;
        let tx = self.drain_to_end_impl(&txn, &psbt)?;
        self.update_backup_info(&txn, false)?;
        self.persist_and_commit(txn)?;
        info!(self.logger(), "Drain (end) completed");
        Ok(tx.compute_txid().to_string())
    }

    /// Send RGB assets.
    ///
    /// This calls [`send_begin`](Wallet::send_begin), signs the resulting PSBT and finally calls
    /// [`send_end`](Wallet::send_end).
    ///
    /// A wallet with private keys is required.
    pub fn send(
        &mut self,
        online: Online,
        recipient_map: HashMap<String, Vec<Recipient>>,
        donation: bool,
        fee_rate: u64,
        min_confirmations: u8,
        expiration_timestamp: u64,
        sender_transport_endpoint: Option<String>,
    ) -> Result<OperationResult, Error> {
        info!(self.logger(), "Sending to: {:?}...", recipient_map);
        self.check_xprv()?;
        self.check_online(online)?;
        let txn = self.database().begin_transaction()?;
        let mut begin_op_data = self.send_begin_impl(
            &txn,
            recipient_map,
            donation,
            fee_rate,
            min_confirmations,
            Some(expiration_timestamp as i64),
            sender_transport_endpoint,
            false,
        )?;
        self.sign_psbt_impl(&mut begin_op_data.psbt, None)?;
        let res = self.send_end_impl(&txn, &begin_op_data.psbt)?;
        self.update_backup_info(&txn, false)?;
        self.persist_and_commit(txn)?;
        info!(self.logger(), "Send completed");
        Ok(res)
    }

    /// Prepare the PSBT to send RGB assets according to the given recipient map, with the provided
    /// `fee_rate` (in sat/vB).
    ///
    /// The `recipient_map` maps asset IDs to a vector of [`Recipient`]s. When multiple recipients
    /// are provided, a batch transfer will be performed, meaning a single Bitcoin transaction will
    /// be used to move all assets to the respective recipients. Each asset being sent will result
    /// in the creation of a single consignment, which will then be posted to the RGB proxy server
    /// for each of its recipients. A recipient with no transport endpoints uses the out-of-band
    /// exchange: its consignment is not posted anywhere and it doesn't need a public key, see
    /// [`provide_out_of_band_ack`](Wallet::provide_out_of_band_ack).
    ///
    /// Mint rights ([`Assignment::MintRight`] recipients) can be duplicated: a single mint right
    /// of the wallet is spent, however many of them are sent.
    ///
    /// The mint rights moved along by spending the UTXOs holding them go each to a UTXO without
    /// one, as a UTXO holds at most one mint right of an asset: the RGB change, if it can take it,
    /// otherwise another UTXO, erroring with [`Error::InsufficientAllocationSlots`] if none is
    /// available.
    ///
    /// If `donation` is true, the resulting transaction will be broadcast (by
    /// [`send_end`](Wallet::send_end)) as soon as it's ready, without the need for recipients to
    /// ACK the transfer.
    /// If `donation` is false, all recipients will need to ACK the transfer before the transaction
    /// is broadcast. Such a transfer cannot mix proxy and out-of-band recipients, as the sender
    /// proxy would release the signed transaction to the proxy recipients without waiting for the
    /// out-of-band ACKs: an [`Error::InvalidTransportEndpoints`] is returned if it does. This is a
    /// temporary limitation, which a future release is expected to lift.
    ///
    /// <div class="warning">Warning: donation transfers are less safe than standard transfers
    /// because the Bitcoin transaction is broadcast without confirmation that the recipients have
    /// successfully received and validated the consignment. This may result in irreversible asset
    /// loss. Standard transfers (<tt>donation</tt> set to false) are recommended for
    /// general-purpose payments.</div>
    ///
    /// The `min_confirmations` number determines the minimum number of confirmations needed for
    /// the transaction anchoring the transfer for it to be considered final and move (while
    /// refreshing) to the [`TransferStatus::Settled`] status.
    ///
    /// An expiration UTC timestamp must be specified, which will set the expiration of the
    /// transfer: once it passes, the sender will avoid broadcasting it even if a late ACK is
    /// received. It must be at least 5 minutes in the future, the clock skew the proxy tolerates
    /// on timestamps, so that it cannot already be past on the sender proxy's clock. For
    /// recipients with transport endpoints, it must also be at least 10 minutes (twice that
    /// tolerance) before the earliest of their invoice expirations, so the TX can only be released
    /// while they are still waiting for it, even with skewed clocks: their invoices therefore need
    /// at least 15 minutes left. It must not be more than [`MAX_EXPIRATION_SECS`] in the future.
    /// [`Error::InvalidExpiration`] is returned otherwise.
    ///
    /// The `sender_transport_endpoint` is the sender's own proxy, where recipients post their ACK
    /// and the signed transaction is released. It is required when at least one recipient has
    /// transport endpoints and can be `None` when every recipient uses the out-of-band exchange.
    ///
    /// If `dry_run` is true nothing is saved, neither to the wallet DB nor to the wallet
    /// directory: the operation is not persisted as [`TransferStatus::Initiated`] (the returned
    /// [`SendBeginResult::batch_transfer_idx`] is None, and so is the fascia path of the details),
    /// no TXO is reserved and the returned PSBT cannot be completed with
    /// [`send_end`](Wallet::send_end), which fails with [`Error::UnknownTransfer`]. It only tells
    /// that the operation can be prepared, and how (e.g. with which inputs and fee).
    ///
    /// This API requires to be online since it checks the validity and reachability of the
    /// transport endpoints.
    ///
    /// Signing of the returned PSBT needs to be carried out separately. The signed PSBT then needs
    /// to be fed to the [`send_end`](Wallet::send_end) function to complete the send operation.
    ///
    /// This doesn't require the wallet to have private keys.
    ///
    /// Returns a PSBT ready to be signed and operation details.
    pub fn send_begin(
        &mut self,
        online: Online,
        recipient_map: HashMap<String, Vec<Recipient>>,
        donation: bool,
        fee_rate: u64,
        min_confirmations: u8,
        expiration_timestamp: u64,
        sender_transport_endpoint: Option<String>,
        dry_run: bool,
    ) -> Result<SendBeginResult, Error> {
        info!(self.logger(), "Sending (begin) to: {:?}...", recipient_map);
        self.check_online(online)?;
        let txn = self.database().begin_transaction()?;
        let begin_op_data = self.send_begin_impl(
            &txn,
            recipient_map,
            donation,
            fee_rate,
            min_confirmations,
            Some(expiration_timestamp as i64),
            sender_transport_endpoint,
            dry_run,
        )?;
        if !dry_run {
            self.update_backup_info(&txn, false)?;
        }
        self.persist_and_commit(txn)?;
        info!(self.logger(), "Send (begin) completed");
        Ok(SendBeginResult {
            psbt: begin_op_data.psbt.to_string(),
            batch_transfer_idx: begin_op_data.batch_transfer_idx,
            details: SendDetails {
                fascia_path: self.begun_fascia_path(&begin_op_data),
                min_confirmations,
                entropy: begin_op_data.info_batch_transfer.entropy,
                is_donation: donation,
            },
        })
    }

    /// Complete the send operation by saving the PSBT to disk, POSTing consignments to the RGB
    /// proxy server, saving the transfer to DB and broadcasting the provided PSBT, if appropriate.
    ///
    /// The provided PSBT, prepared with the [`send_begin`](Wallet::send_begin) function, needs to
    /// have already been signed.
    ///
    /// This doesn't require the wallet to have private keys.
    ///
    /// If a consignment cannot be posted, the error telling why is returned and the sender proxy
    /// is asked to revoke the signed transaction. Once that's done the send can no longer
    /// complete and a new one is needed: a later attempt to end the same send returns
    /// [`Error::SendCancelled`], unless the send has been failed since.
    ///
    /// A send that has already failed (including a cancelled one) or been ended errors with
    /// [`Error::CannotEndTransfer`].
    ///
    /// Returns a [`OperationResult`].
    pub fn send_end(
        &mut self,
        online: Online,
        signed_psbt: String,
    ) -> Result<OperationResult, Error> {
        info!(self.logger(), "Sending (end)...");
        self.check_online(online)?;
        let psbt = Psbt::from_str(&signed_psbt)?;
        let txn = self.database().begin_transaction()?;
        let res = self.send_end_impl(&txn, &psbt)?;
        self.update_backup_info(&txn, false)?;
        self.persist_and_commit(txn)?;
        info!(self.logger(), "Send (end) completed");
        Ok(res)
    }

    /// Receive an RGB transfer whose consignment was exchanged out-of-band, without using automated
    /// transport endpoints.
    ///
    /// This is the out-of-band counterpart of [`refresh`](Wallet::refresh) for transfers created
    /// with an empty transport endpoint list. The consignment at `consignment_path` (received
    /// through any external channel) is matched against the pending incoming out-of-band transfers,
    /// validated and if it carries an unknown asset this is imported.
    ///
    /// A single consignment transfers a single asset but can satisfy more than one pending invoice
    /// of this wallet (e.g. a sender batched a send to several of them); every matched receive is
    /// processed and the result is keyed by batch transfer idx, mirroring
    /// [`refresh`](Wallet::refresh).
    ///
    /// Media of an unknown asset is taken from the files already present in the wallet media
    /// directory, falling back to the out-of-band `media_file_paths` (matched by content hash). A
    /// consignment defining media that is neither already present nor provided fails locally.
    ///
    /// On success, if a signed witness transaction is found it is broadcast and the transfer moves
    /// to [`TransferStatus::WaitingConfirmations`], otherwise it moves to
    /// [`TransferStatus::WaitingBroadcast`], leaving the ACK to be communicated to the sender
    /// out-of-band. An invalid consignment fails the transfer locally, without any proxy NACK, and
    /// so does a mint, as mints are only received through proxies (see
    /// [`get_received_mint`](Wallet::get_received_mint)).
    pub fn provide_out_of_band_consignment(
        &mut self,
        online: Online,
        consignment_path: String,
        media_file_paths: Vec<String>,
    ) -> Result<RefreshResult, Error> {
        info!(self.logger(), "Providing out-of-band consignment...");
        self.check_online(online)?;
        let txn = self.database().begin_transaction()?;
        let res =
            self.provide_out_of_band_consignment_impl(&txn, &consignment_path, media_file_paths)?;
        self.update_backup_info(&txn, false)?;
        self.persist_and_commit(txn)?;
        info!(self.logger(), "Provide out-of-band consignment completed");
        Ok(res)
    }

    /// Record the out-of-band ACK for an out-of-band recipient of an outgoing
    /// [`TransferStatus::WaitingCounterparty`] batch transfer, identified by its `recipient_id`,
    /// after the ACK has been received out-of-band.
    ///
    /// Incoming transfers and historical sends with the same recipient ID are ignored. If
    /// several pending outgoing out-of-band sends match, returns
    /// [`Error::CannotProvideOutOfBandAck`] without recording an ACK, since the recipient ID
    /// alone cannot identify the intended send. This happens e.g. when a batch still waiting for
    /// other recipients' ACKs and a later send both go to this recipient. Fail one of the sends
    /// with [`fail_transfers`](Wallet::fail_transfers), or wait for it to complete, then call this
    /// again.
    ///
    /// This is the out-of-band counterpart of the proxy ACK flow driven by [`refresh`](Wallet::refresh).
    /// The batch is broadcast only once *every* recipient has ACKed via this call. A batch waiting
    /// for ACKs cannot (temporarily, see [`send_begin`](Wallet::send_begin)) mix out-of-band and
    /// proxy recipients. Recipients using the JSON-RPC proxy are rejected here, keeping the
    /// `refresh` flow authoritative for them.
    ///
    /// Returns the broadcast [`OperationResult`] (transfer moved to
    /// [`TransferStatus::WaitingConfirmations`]) when this ACK completed the batch, or `None` when
    /// the batch still has recipients waiting to ACK.
    pub fn provide_out_of_band_ack(
        &mut self,
        online: Online,
        recipient_id: String,
    ) -> Result<Option<OperationResult>, Error> {
        info!(
            self.logger(),
            "Providing out-of-band ACK for recipient {recipient_id}..."
        );
        self.check_online(online)?;
        let txn = self.database().begin_transaction()?;
        let res = self.provide_out_of_band_ack_impl(&txn, recipient_id)?;
        self.update_backup_info(&txn, false)?;
        self.persist_and_commit(txn)?;
        info!(self.logger(), "Provide out-of-band ACK completed");
        Ok(res)
    }

    /// Send bitcoins using the vanilla wallet.
    ///
    /// This calls [`send_btc_begin`](Wallet::send_btc_begin), signs the resulting PSBT and finally
    /// calls [`send_btc_end`](Wallet::send_btc_end).
    ///
    /// A wallet with private keys and [`Online`] data are required.
    pub fn send_btc(
        &mut self,
        online: Online,
        address: String,
        amount: u64,
        fee_rate: u64,
        skip_sync: bool,
    ) -> Result<String, Error> {
        info!(self.logger(), "Sending BTC...");
        self.check_xprv()?;
        self.check_online(online)?;
        let txn = self.database().begin_transaction()?;
        let mut psbt =
            self.send_btc_begin_impl(&txn, address, amount, fee_rate, skip_sync, false)?;
        self.sign_psbt_impl(&mut psbt, None)?;
        let res = self.send_btc_end_impl(&txn, &psbt)?;
        self.update_backup_info(&txn, false)?;
        self.persist_and_commit(txn)?;
        info!(self.logger(), "Send BTC completed");
        Ok(res)
    }

    /// Prepare the PSBT to send the specified `amount` of bitcoins (in sats) using the vanilla
    /// wallet to the specified Bitcoin `address` with the specified `fee_rate` (in sat/vB).
    ///
    /// If `dry_run` is true nothing is saved: the selected vanilla TXOs are not reserved and the
    /// returned PSBT cannot be completed with [`send_btc_end`](Wallet::send_btc_end), which fails
    /// with [`Error::UnknownTransfer`]. It only tells that the operation can be prepared, and how
    /// (e.g. with which inputs and fee).
    ///
    /// Signing of the returned PSBT needs to be carried out separately. The signed PSBT then needs
    /// to be fed to the [`send_btc_end`](Wallet::send_btc_end) function.
    ///
    /// This doesn't require the wallet to have private keys.
    ///
    /// Returns a PSBT ready to be signed.
    pub fn send_btc_begin(
        &mut self,
        online: Online,
        address: String,
        amount: u64,
        fee_rate: u64,
        skip_sync: bool,
        dry_run: bool,
    ) -> Result<String, Error> {
        info!(self.logger(), "Sending BTC (begin)...");
        self.check_online(online)?;
        let txn = self.database().begin_transaction()?;
        let res = self.send_btc_begin_impl(&txn, address, amount, fee_rate, skip_sync, dry_run)?;
        if !dry_run {
            self.update_backup_info(&txn, false)?;
        }
        self.persist_and_commit(txn)?;
        info!(self.logger(), "Send BTC (begin) completed");
        Ok(res.to_string())
    }

    /// Broadcast the provided PSBT to send bitcoins using the vanilla wallet.
    ///
    /// The provided PSBT, prepared with the [`send_btc_begin`](Wallet::send_btc_begin) function,
    /// needs to have already been signed.
    ///
    /// This doesn't require the wallet to have private keys.
    ///
    /// Returns the TXID of the broadcasted transaction.
    pub fn send_btc_end(&mut self, online: Online, signed_psbt: String) -> Result<String, Error> {
        info!(self.logger(), "Sending BTC (end)...");
        self.check_online(online)?;
        let psbt = Psbt::from_str(&signed_psbt)?;
        let txn = self.database().begin_transaction()?;
        let res = self.send_btc_end_impl(&txn, &psbt)?;
        self.update_backup_info(&txn, false)?;
        self.persist_and_commit(txn)?;
        info!(self.logger(), "Send BTC (end) completed");
        Ok(res)
    }

    /// Inflate RGB assets.
    ///
    /// This calls [`inflate_begin`](Wallet::inflate_begin), signs the resulting PSBT and finally
    /// calls [`inflate_end`](Wallet::inflate_end).
    ///
    /// A wallet with private keys is required.
    pub fn inflate(
        &mut self,
        online: Online,
        asset_id: String,
        inflation_amounts: Vec<u64>,
        fee_rate: u64,
        min_confirmations: u8,
    ) -> Result<OperationResult, Error> {
        info!(
            self.logger(),
            "Inflating amounts: {:?}...", inflation_amounts
        );
        self.check_xprv()?;
        self.check_online(online)?;
        let txn = self.database().begin_transaction()?;
        let mut begin_op_data = self.inflate_begin_impl(
            &txn,
            asset_id,
            inflation_amounts,
            fee_rate,
            min_confirmations,
            false,
        )?;
        self.sign_psbt_impl(&mut begin_op_data.psbt, None)?;
        let res = self.inflate_end_impl(&txn, &begin_op_data.psbt)?;
        self.update_backup_info(&txn, false)?;
        self.persist_and_commit(txn)?;
        info!(self.logger(), "Inflate completed");
        Ok(res)
    }

    /// Prepare the PSBT to inflate RGB assets according to the given inflation amounts, with the
    /// provided `fee_rate` (in sat/vB).
    ///
    /// For every amount in `inflation_amounts` a new UTXO allocating the requested
    /// asset amount will be created. The sum of its elements plus the known circulating supply
    /// cannot exceed the maximum `u64` value.
    ///
    /// The `min_confirmations` number determines the minimum number of confirmations needed for
    /// the transaction anchoring the transfer for it to be considered final and move (while
    /// refreshing) to the [`TransferStatus::Settled`] status.
    ///
    /// If `dry_run` is true nothing is saved, neither to the wallet DB nor to the wallet
    /// directory: the operation is not persisted as [`TransferStatus::Initiated`] (the returned
    /// [`InflateBeginResult::batch_transfer_idx`] is None, and so is the fascia path of the
    /// details), no TXO is reserved and the returned PSBT cannot be completed with
    /// [`inflate_end`](Wallet::inflate_end), which fails with [`Error::UnknownTransfer`]. It only
    /// tells that the operation can be prepared, and how (e.g. with which inputs and fee).
    ///
    /// Signing of the returned PSBT needs to be carried out separately. The signed PSBT then needs
    /// to be fed to the [`inflate_end`](Wallet::inflate_end) function for broadcasting.
    ///
    /// This doesn't require the wallet to have private keys.
    ///
    /// Returns a PSBT ready to be signed and operation details.
    pub fn inflate_begin(
        &mut self,
        online: Online,
        asset_id: String,
        inflation_amounts: Vec<u64>,
        fee_rate: u64,
        min_confirmations: u8,
        dry_run: bool,
    ) -> Result<InflateBeginResult, Error> {
        info!(
            self.logger(),
            "Inflating (begin) amounts: {:?}...", inflation_amounts
        );
        self.check_online(online)?;
        let txn = self.database().begin_transaction()?;
        let begin_operation_data = self.inflate_begin_impl(
            &txn,
            asset_id,
            inflation_amounts,
            fee_rate,
            min_confirmations,
            dry_run,
        )?;
        if !dry_run {
            self.update_backup_info(&txn, false)?;
        }
        self.persist_and_commit(txn)?;
        info!(self.logger(), "Inflate (begin) completed");
        Ok(InflateBeginResult {
            psbt: begin_operation_data.psbt.to_string(),
            batch_transfer_idx: begin_operation_data.batch_transfer_idx,
            details: InflateDetails {
                fascia_path: self.begun_fascia_path(&begin_operation_data),
                min_confirmations,
                entropy: begin_operation_data.info_batch_transfer.entropy,
            },
        })
    }

    /// Complete the inflate operation by broadcasting the provided PSBT and saving the transfer to
    /// DB.
    ///
    /// The provided PSBT, prepared with the [`inflate_begin`](Wallet::inflate_begin) function,
    /// needs to have already been signed.
    ///
    /// This doesn't require the wallet to have private keys.
    ///
    /// Returns a [`OperationResult`].
    pub fn inflate_end(
        &mut self,
        online: Online,
        signed_psbt: String,
    ) -> Result<OperationResult, Error> {
        info!(self.logger(), "Inflating (end)...");
        self.check_online(online)?;
        let psbt = Psbt::from_str(&signed_psbt)?;
        let txn = self.database().begin_transaction()?;
        let res = self.inflate_end_impl(&txn, &psbt)?;
        self.update_backup_info(&txn, false)?;
        self.persist_and_commit(txn)?;
        info!(self.logger(), "Inflate (end) completed");
        Ok(res)
    }

    /// Burn RGB assets.
    ///
    /// This calls [`burn_begin`](Wallet::burn_begin), signs the resulting PSBT and finally
    /// calls [`burn_end`](Wallet::burn_end).
    ///
    /// A wallet with private keys is required.
    pub fn burn(
        &mut self,
        online: Online,
        asset_id: String,
        amount: u64,
        burn_reason: Option<String>,
        fee_rate: u64,
        min_confirmations: u8,
    ) -> Result<OperationResult, Error> {
        info!(self.logger(), "Burning amount: {}...", amount);
        self.check_xprv()?;
        self.check_online(online)?;
        let txn = self.database().begin_transaction()?;
        let mut begin_op_data = self.burn_begin_impl(
            &txn,
            asset_id,
            amount,
            burn_reason,
            fee_rate,
            min_confirmations,
            false,
        )?;
        self.sign_psbt_impl(&mut begin_op_data.psbt, None)?;
        let res = self.burn_end_impl(&txn, &begin_op_data.psbt)?;
        self.update_backup_info(&txn, false)?;
        self.persist_and_commit(txn)?;
        info!(self.logger(), "Burn completed");
        Ok(res)
    }

    /// Prepare the PSBT to burn RGB assets according to the given amount, with the provided
    /// `fee_rate` (in sat/vB).
    ///
    /// The amount of assets to burn is specified by the `amount` parameter and cannot be zero.
    ///
    /// The optional `burn_reason` is a hex-encoded 32-byte value committed in the burn transition
    /// (e.g. a hash binding the burn to an external destination).
    ///
    /// If `dry_run` is true nothing is saved, neither to the wallet DB nor to the wallet
    /// directory: the operation is not persisted as [`TransferStatus::Initiated`] (the returned
    /// [`BurnBeginResult::batch_transfer_idx`] is None, and so is the fascia path of the details),
    /// no TXO is reserved and the returned PSBT cannot be completed with
    /// [`burn_end`](Wallet::burn_end), which fails with [`Error::UnknownTransfer`]. It only tells
    /// that the operation can be prepared, and how (e.g. with which inputs and fee).
    ///
    /// Signing of the returned PSBT needs to be carried out separately. The signed PSBT then needs
    /// to be fed to the [`burn_end`](Wallet::burn_end) function for broadcasting.
    ///
    /// This doesn't require the wallet to have private keys.
    ///
    /// Returns a PSBT ready to be signed and operation details.
    pub fn burn_begin(
        &mut self,
        online: Online,
        asset_id: String,
        amount: u64,
        burn_reason: Option<String>,
        fee_rate: u64,
        min_confirmations: u8,
        dry_run: bool,
    ) -> Result<BurnBeginResult, Error> {
        info!(self.logger(), "Burning (begin) amount: {}...", amount);
        self.check_online(online)?;
        let txn = self.database().begin_transaction()?;
        let begin_operation_data = self.burn_begin_impl(
            &txn,
            asset_id,
            amount,
            burn_reason,
            fee_rate,
            min_confirmations,
            dry_run,
        )?;
        if !dry_run {
            self.update_backup_info(&txn, false)?;
        }
        self.persist_and_commit(txn)?;
        info!(self.logger(), "Burn (begin) completed");
        Ok(BurnBeginResult {
            psbt: begin_operation_data.psbt.to_string(),
            batch_transfer_idx: begin_operation_data.batch_transfer_idx,
            details: BurnDetails {
                fascia_path: self.begun_fascia_path(&begin_operation_data),
                min_confirmations,
                entropy: begin_operation_data.info_batch_transfer.entropy,
                burn_reason: begin_operation_data
                    .info_batch_transfer
                    .transfers
                    .values()
                    .next()
                    .and_then(|transfer| transfer.main_transition.burn_reason())
                    .map(|burn_reason| burn_reason.to_string()),
            },
        })
    }

    /// Complete the burn operation by broadcasting the provided PSBT and saving the transfer to DB.
    ///
    /// The provided PSBT, prepared with the [`burn_begin`](Wallet::burn_begin) function, needs to
    /// have already been signed.
    ///
    /// A consignment proving the burn (with its full history) is also written to disk, at the
    /// `consignment_path` reported by [`list_transfers`](Wallet::list_transfers) for the burn
    /// operation, so that it can be handed to third parties that need to verify it.
    ///
    /// This doesn't require the wallet to have private keys.
    ///
    /// Returns a [`OperationResult`].
    pub fn burn_end(
        &mut self,
        online: Online,
        signed_psbt: String,
    ) -> Result<OperationResult, Error> {
        info!(self.logger(), "Burning (end)...");
        self.check_online(online)?;
        let psbt = Psbt::from_str(&signed_psbt)?;
        let txn = self.database().begin_transaction()?;
        let res = self.burn_end_impl(&txn, &psbt)?;
        self.update_backup_info(&txn, false)?;
        self.persist_and_commit(txn)?;
        info!(self.logger(), "Burn (end) completed");
        Ok(res)
    }

    /// Link an RGB contract to the contract with ID `linked_to_contract`, spending its link right.
    ///
    /// The contract to link to is checked as in [`link_begin`](Wallet::link_begin), unless
    /// `skip_contract_checks` is true.
    ///
    /// This calls [`link_begin`](Wallet::link_begin), signs the resulting PSBT and finally
    /// calls [`link_end`](Wallet::link_end).
    ///
    /// A wallet with private keys is required.
    pub fn link(
        &mut self,
        online: Online,
        asset_id: String,
        linked_to_contract: String,
        fee_rate: u64,
        min_confirmations: u8,
        skip_contract_checks: bool,
    ) -> Result<OperationResult, Error> {
        info!(
            self.logger(),
            "Linking to contract: {}...", linked_to_contract
        );
        self.check_xprv()?;
        self.check_online(online)?;
        let txn = self.database().begin_transaction()?;
        let mut begin_op_data = self.link_begin_impl(
            &txn,
            asset_id,
            linked_to_contract,
            fee_rate,
            min_confirmations,
            skip_contract_checks,
            false,
        )?;
        self.sign_psbt_impl(&mut begin_op_data.psbt, None)?;
        let res = self.link_end_impl(&txn, &begin_op_data.psbt)?;
        self.update_backup_info(&txn, false)?;
        self.persist_and_commit(txn)?;
        info!(self.logger(), "Link completed");
        Ok(res)
    }

    /// Prepare the PSBT to link to the contract with ID `linked_to_contract`, with the provided
    /// `fee_rate` (in sat/vB).
    ///
    /// The link spends the link right, which the wallet needs to hold, and commits the contract it
    /// links to (`linkedToContract`), which can't be the same (linking) one. As there can only be
    /// at most one link right, a contract can be linked only once.
    ///
    /// The contract to link to needs to be known to the wallet, which checks it has been issued
    /// linked from the linking one (`linkedFromContract`). Set `skip_contract_checks` to skip
    /// these checks and link to a contract the wallet cannot check, e.g. one it doesn't know.
    ///
    /// If `dry_run` is true nothing is saved, neither to the wallet DB nor to the wallet
    /// directory: the operation is not persisted as [`TransferStatus::Initiated`] (the returned
    /// [`LinkBeginResult::batch_transfer_idx`] is None, and so is the fascia path of the details),
    /// no TXO is reserved and the returned PSBT cannot be completed with
    /// [`link_end`](Wallet::link_end), which fails with [`Error::UnknownTransfer`]. It only tells
    /// that the operation can be prepared, and how (e.g. with which inputs and fee).
    ///
    /// Signing of the returned PSBT needs to be carried out separately. The signed PSBT then needs
    /// to be fed to the [`link_end`](Wallet::link_end) function for broadcasting.
    ///
    /// This doesn't require the wallet to have private keys.
    ///
    /// Returns a PSBT ready to be signed and operation details.
    pub fn link_begin(
        &mut self,
        online: Online,
        asset_id: String,
        linked_to_contract: String,
        fee_rate: u64,
        min_confirmations: u8,
        skip_contract_checks: bool,
        dry_run: bool,
    ) -> Result<LinkBeginResult, Error> {
        info!(
            self.logger(),
            "Linking (begin) to contract: {}...", linked_to_contract
        );
        self.check_online(online)?;
        let txn = self.database().begin_transaction()?;
        let begin_operation_data = self.link_begin_impl(
            &txn,
            asset_id,
            linked_to_contract,
            fee_rate,
            min_confirmations,
            skip_contract_checks,
            dry_run,
        )?;
        if !dry_run {
            self.update_backup_info(&txn, false)?;
        }
        self.persist_and_commit(txn)?;
        info!(self.logger(), "Link (begin) completed");
        Ok(LinkBeginResult {
            psbt: begin_operation_data.psbt.to_string(),
            batch_transfer_idx: begin_operation_data.batch_transfer_idx,
            details: LinkDetails {
                fascia_path: self.begun_fascia_path(&begin_operation_data),
                min_confirmations,
                entropy: begin_operation_data.info_batch_transfer.entropy,
            },
        })
    }

    /// Complete the link operation by broadcasting the provided PSBT and saving the operation to
    /// DB.
    ///
    /// The provided PSBT, prepared with the [`link_begin`](Wallet::link_begin) function, needs to
    /// have already been signed.
    ///
    /// A consignment proving the link (with its full history) is also written to disk, at the
    /// `consignment_path` reported by [`list_transfers`](Wallet::list_transfers) for the link
    /// operation, so that it can be handed to third parties that need to verify it.
    ///
    /// This doesn't require the wallet to have private keys.
    ///
    /// Returns a [`OperationResult`].
    pub fn link_end(
        &mut self,
        online: Online,
        signed_psbt: String,
    ) -> Result<OperationResult, Error> {
        info!(self.logger(), "Linking (end)...");
        self.check_online(online)?;
        let psbt = Psbt::from_str(&signed_psbt)?;
        let txn = self.database().begin_transaction()?;
        let res = self.link_end_impl(&txn, &psbt)?;
        self.update_backup_info(&txn, false)?;
        self.persist_and_commit(txn)?;
        info!(self.logger(), "Link (end) completed");
        Ok(res)
    }

    /// Prepare the PSBT to mint RGB assets, backed by tokens locked on the asset's bridge
    /// contract on the external chain, to the provided `recipient`, with the provided `fee_rate`
    /// (in sat/vB).
    ///
    /// The `recipient` assignment needs to be an [`Assignment::Fungible`], specifying the amount
    /// of assets to mint. The operation spends a mint right without allocating a new one, so
    /// each mint consumes a mint right. To avoid running out of them, the last settled mint right
    /// of the wallet cannot be spent, erroring with [`Error::LastMintRight`].
    ///
    /// The returned [`MintDetails::opid`] identifies the mint operation: the lock of the
    /// corresponding tokens on the external chain contract needs to commit to it. The consignment
    /// is posted right away, so the recipient can check the mint before the lock is made (see
    /// [`get_received_mint`](crate::wallet::RgbWalletOpsOffline::get_received_mint)), while it
    /// will be able to accept the transfer only once the lock exists on the external chain. As the
    /// consignment is posted before the operation is saved, should this fail after posting it
    /// (e.g. on a DB error), the recipient may check a mint this wallet doesn't know: no lock
    /// should be made for a mint before it's known that this call succeeded.
    ///
    /// The `min_confirmations` number determines the minimum number of confirmations needed for
    /// the transaction anchoring the transfer for it to be considered final and move (while
    /// refreshing) to the [`TransferStatus::Settled`] status.
    ///
    /// The lock has to be included on the external chain before the provided `before_block`, a
    /// block of the external chain chosen by the caller (e.g. the bridge operator), which the mint
    /// commits to: a lock included at or after it never confirms the mint, for anyone. It needs to
    /// leave at least a block for the lock after the latest one and to be at least
    /// [`EvmChain::min_mint_lock_blocks`] (leaving the lock time to be made and included) and at
    /// most [`EvmChain::max_mint_lock_blocks`] blocks after it (as recipients refuse mints
    /// committing to a further block), erroring with [`Error::InvalidBeforeBlock`] otherwise.
    ///
    /// The provided `before_block` is the mint's only expiration, no timestamp is involved: the
    /// `recipient` must have no expiration, erroring with [`Error::InvalidRecipientData`]
    /// otherwise. Its invoice expiration only bounds how long its proxy keeps the invoice and the
    /// consignment, so the consignment can't be posted once it has passed. The mint expires once
    /// its lock can no longer be included before `before_block`, as of the latest finalized block
    /// of the external chain: then the recipient fails it (at refresh) and the sender at
    /// [`mint_end`](Wallet::mint_end) or [`fail_transfers`](RgbWalletOpsOnline::fail_transfers).
    /// The lock should be made well before `before_block`, paying
    /// enough fees for it to be included in time, since a lock included after it doesn't mint
    /// anything.
    ///
    /// Signing of the returned PSBT needs to be carried out separately. The signed PSBT then needs
    /// to be fed to the [`mint_end`](Wallet::mint_end) function for broadcasting.
    ///
    /// This doesn't require the wallet to have private keys.
    ///
    /// Returns a PSBT ready to be signed and operation details.
    #[allow(clippy::too_many_arguments)]
    pub fn mint_begin(
        &mut self,
        online: Online,
        asset_id: String,
        recipient: Recipient,
        before_block: u64,
        fee_rate: u64,
        min_confirmations: u8,
        sender_transport_endpoint: String,
    ) -> Result<MintBeginResult, Error> {
        info!(self.logger(), "Minting (begin)...");
        self.check_online(online)?;
        let txn = self.database().begin_transaction()?;
        let begin_op_data = self.mint_begin_impl(
            &txn,
            asset_id,
            recipient,
            before_block,
            fee_rate,
            min_confirmations,
            sender_transport_endpoint,
        )?;
        self.update_backup_info(&txn, false)?;
        self.persist_and_commit(txn)?;
        info!(self.logger(), "Minting (begin) completed");
        Ok(MintBeginResult {
            psbt: begin_op_data.psbt.to_string(),
            batch_transfer_idx: begin_op_data
                .batch_transfer_idx
                .expect("a mint is always saved, having no dry run"),
            details: MintDetails {
                fascia_path: self
                    .begun_fascia_path(&begin_op_data)
                    .expect("a mint is always saved, having no dry run"),
                min_confirmations,
                entropy: begin_op_data.info_batch_transfer.entropy,
                opid: begin_op_data.opid.expect("always set for mint"),
            },
        })
    }

    /// Complete the mint operation by broadcasting the provided PSBT and saving the transfer to
    /// DB.
    ///
    /// The provided PSBT, prepared with the [`mint_begin`](Wallet::mint_begin) function, needs
    /// to have already been signed.
    ///
    /// Before broadcasting, the wallet checks via the EVM RPC endpoint configured for the chain of
    /// the asset's bridge contract (erroring with [`Error::NoEvmRpcUrl`] if there's none) that a
    /// lock of the minted amount committing to the mint operation (see
    /// [`MintDetails::opid`]) is already recorded by the bridge contract as of a finalized block,
    /// included before the block the mint commits to (see [`mint_begin`](Wallet::mint_begin)),
    /// erroring with [`Error::MintLockNotFound`] otherwise, or with [`Error::MintLockExpired`]
    /// if it never will be. This enforces the safe operation order: begin,
    /// lock on the external chain, wait for the lock to be final, then end.
    ///
    /// A mint whose lock has expired (see [`mint_begin`](Wallet::mint_begin)) is failed, releasing
    /// its inputs, before erroring with [`Error::MintLockExpired`]. A mint whose lock is not
    /// confirmed yet is left as is, so this can be called again later, failing it once its lock
    /// has expired.
    ///
    /// A mint that has already failed or been ended errors with [`Error::CannotEndTransfer`].
    ///
    /// Once the lock is confirmed, the known circulating supply of the asset (see
    /// [`AssetBFA::known_circulating_supply`]) is updated to the one accounted by the bridge
    /// contract, if it can be read.
    ///
    /// This doesn't require the wallet to have private keys.
    ///
    /// Returns a [`OperationResult`].
    pub fn mint_end(
        &mut self,
        online: Online,
        signed_psbt: String,
    ) -> Result<OperationResult, Error> {
        info!(self.logger(), "Minting (end)...");
        self.check_online(online)?;
        let psbt = Psbt::from_str(&signed_psbt)?;
        let txn = self.database().begin_transaction()?;
        let res = match self.mint_end_impl(&txn, &psbt) {
            Ok(res) => res,
            // the mint has been failed, which needs to be committed
            Err(e @ Error::MintLockExpired { .. }) => {
                self.update_backup_info(&txn, false)?;
                self.persist_and_commit(txn)?;
                return Err(e);
            }
            Err(e) => return Err(e),
        };
        self.update_backup_info(&txn, false)?;
        self.persist_and_commit(txn)?;
        info!(self.logger(), "Minting (end) completed");
        Ok(res)
    }
}
