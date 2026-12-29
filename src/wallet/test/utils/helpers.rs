use super::*;

/// Restore permissions on every exit path, including panics.
pub(crate) struct RestorePermissions<'a>(pub(crate) &'a Path, pub(crate) fs::Permissions);

impl Drop for RestorePermissions<'_> {
    fn drop(&mut self) {
        let _ = fs::set_permissions(self.0, self.1.clone());
    }
}

/// A data dir of its own for a test that doesn't call `initialize()`.
///
/// `initialize()` runs `regtest.sh prepare_tests_environment`, which wipes the shared
/// `tests/tmp_srv` data dir before starting the services. Tests run in parallel, so a test that
/// skips `initialize()` (because it needs no services) and keeps its wallet in `tests/tmp_srv`
/// can have it deleted from under it by a sibling's `initialize()`. Such tests keep their data in
/// a directory of their own under `tests/tmp_nosrv` instead, named after the test plus a random
/// suffix. Like the `tests/tmp_srv` ones, these directories outlive the test to allow post-test
/// inspection; the ones from previous runs are wiped when the first test needing one starts.
pub(crate) struct PrivateDataDir(PathBuf);

impl PrivateDataDir {
    pub(crate) fn new() -> Self {
        static WIPE_STALE_DATA: std::sync::Once = std::sync::Once::new();
        let root: PathBuf = NOSRV_DATA_DIR_PARTS.iter().collect();
        WIPE_STALE_DATA.call_once(|| {
            if root.exists() {
                fs::remove_dir_all(&root).unwrap();
            }
            fs::create_dir_all(&root).unwrap();
        });
        // cargo names each test's thread after the test itself
        let test_name = std::thread::current()
            .name()
            .unwrap_or("unnamed")
            .replace("::", "_");
        let dir = tempfile::Builder::new()
            .prefix(&format!("{test_name}."))
            .tempdir_in(&root)
            .unwrap();
        Self(dir.keep())
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }

    /// Path of the given entry inside this data dir.
    pub(crate) fn sub_path<P: AsRef<Path>>(&self, name: P) -> PathBuf {
        self.path().join(name)
    }

    pub(crate) fn string(&self) -> String {
        self.path().to_string_lossy().to_string()
    }

    pub(crate) fn wallet_data(&self) -> WalletData {
        get_test_wallet_data(&self.string())
    }

    pub(crate) fn wallet(
        &self,
        private_keys: bool,
        max_allocations_per_utxo: Option<u32>,
    ) -> Wallet {
        self.wallet_with_net(
            private_keys,
            max_allocations_per_utxo,
            BitcoinNetwork::Regtest,
        )
    }

    pub(crate) fn wallet_with_net(
        &self,
        private_keys: bool,
        max_allocations_per_utxo: Option<u32>,
        bitcoin_network: BitcoinNetwork,
    ) -> Wallet {
        get_test_wallet_with_net_in(
            &self.string(),
            private_keys,
            max_allocations_per_utxo,
            bitcoin_network,
        )
    }

    pub(crate) fn wallet_raw(
        &self,
        wallet_keys: &SinglesigKeys,
        max_allocations_per_utxo: Option<u32>,
        bitcoin_network: BitcoinNetwork,
    ) -> Wallet {
        get_test_wallet_raw_in(
            &self.string(),
            wallet_keys,
            max_allocations_per_utxo,
            bitcoin_network,
        )
    }
}

#[cfg(feature = "_online")]
pub(crate) fn join_with_sep(parts: &[&str]) -> String {
    parts.join(MAIN_SEPARATOR_STR)
}

#[cfg(feature = "_online")]
pub(crate) fn get_current_time() -> u128 {
    let now = std::time::SystemTime::now();
    now.duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis()
}

#[cfg(feature = "electrum")]
pub(crate) fn get_restore_dir_string() -> String {
    join_with_sep(&RESTORE_DIR_PARTS)
}

#[cfg(feature = "_online")]
pub(crate) fn get_test_data_dir_string() -> String {
    join_with_sep(&TEST_DATA_DIR_PARTS)
}

#[cfg(feature = "electrum")]
pub(crate) fn get_restore_dir_path<P: AsRef<Path>>(last: Option<P>) -> PathBuf {
    let mut path = PathBuf::from(get_restore_dir_string());
    if let Some(l) = last {
        path = path.join(l);
    }
    path
}

#[cfg(feature = "_online")]
pub(crate) fn get_test_data_dir_path() -> PathBuf {
    PathBuf::from(get_test_data_dir_string())
}

#[cfg(feature = "_online")]
pub(crate) fn create_test_data_dir() -> PathBuf {
    let test_data_dir = get_test_data_dir_path();
    if !test_data_dir.exists() {
        fs::create_dir_all(&test_data_dir).unwrap();
    }
    test_data_dir
}

pub(crate) fn get_test_wallet_data(data_dir: &str) -> WalletData {
    WalletData {
        data_dir: data_dir.to_string(),
        bitcoin_network: BitcoinNetwork::Regtest,
        database_type: DatabaseType::Sqlite,
        max_allocations_per_utxo: MAX_ALLOCATIONS_PER_UTXO,
        supported_schemas: AssetSchema::VALUES.to_vec(),
        allow_reckless_schemas: false,
        address_reuse_vanilla: false,
        address_reuse_colored_auto: false,
    }
}

#[cfg(feature = "electrum")]
pub(crate) fn get_test_wallet_with_keys(keys: &Keys) -> Wallet {
    let wallet_keys = SinglesigKeys::from_keys(keys, None);
    get_test_wallet_raw(&wallet_keys, None, BitcoinNetwork::Regtest)
}

// return a wallet for testing
#[cfg(feature = "_online")]
pub(crate) fn get_test_wallet_with_net(
    private_keys: bool,
    max_allocations_per_utxo: Option<u32>,
    bitcoin_network: BitcoinNetwork,
) -> Wallet {
    create_test_data_dir();
    get_test_wallet_with_net_in(
        &get_test_data_dir_string(),
        private_keys,
        max_allocations_per_utxo,
        bitcoin_network,
    )
}

fn get_test_wallet_with_net_in(
    data_dir: &str,
    private_keys: bool,
    max_allocations_per_utxo: Option<u32>,
    bitcoin_network: BitcoinNetwork,
) -> Wallet {
    let keys = generate_keys(bitcoin_network, WitnessVersion::Taproot);
    let wallet_keys = if private_keys {
        SinglesigKeys::from_keys(&keys, None)
    } else {
        SinglesigKeys::from_keys_no_mnemonic(&keys, None)
    };
    get_test_wallet_raw_in(
        data_dir,
        &wallet_keys,
        max_allocations_per_utxo,
        bitcoin_network,
    )
}

// return a wallet for testing
#[cfg(feature = "electrum")]
pub(crate) fn get_test_wallet_raw(
    wallet_keys: &SinglesigKeys,
    max_allocations_per_utxo: Option<u32>,
    bitcoin_network: BitcoinNetwork,
) -> Wallet {
    create_test_data_dir();
    get_test_wallet_raw_in(
        &get_test_data_dir_string(),
        wallet_keys,
        max_allocations_per_utxo,
        bitcoin_network,
    )
}

fn get_test_wallet_raw_in(
    data_dir: &str,
    wallet_keys: &SinglesigKeys,
    max_allocations_per_utxo: Option<u32>,
    bitcoin_network: BitcoinNetwork,
) -> Wallet {
    let wallet = Wallet::new(
        WalletData {
            data_dir: data_dir.to_string(),
            bitcoin_network,
            database_type: DatabaseType::Sqlite,
            max_allocations_per_utxo: max_allocations_per_utxo.unwrap_or(MAX_ALLOCATIONS_PER_UTXO),
            supported_schemas: AssetSchema::VALUES.to_vec(),
            allow_reckless_schemas: false,
            address_reuse_vanilla: false,
            address_reuse_colored_auto: false,
        },
        wallet_keys.clone(),
    )
    .unwrap();
    println!("wallet directory: {:?}", wallet.get_wallet_dir());
    wallet
}

#[cfg(feature = "_online")]
// return a regtest wallet for testing
pub(crate) fn get_test_wallet(private_keys: bool, max_allocations_per_utxo: Option<u32>) -> Wallet {
    get_test_wallet_with_net(
        private_keys,
        max_allocations_per_utxo,
        BitcoinNetwork::Regtest,
    )
}

#[cfg(feature = "electrum")]
pub(crate) fn get_funded_party_p2wpkh() -> SinglesigParty {
    let keys = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::SegWitV0);
    let wallet_keys = SinglesigKeys::from_keys(&keys, None);
    let mut wallet = get_test_wallet_raw(&wallet_keys, None, BitcoinNetwork::Regtest);
    let online = wallet.go_online(test_go_online_options(None)).unwrap();
    let mut party = party!(wallet, online);
    fund_wallet(party.get_address());
    party.create_utxos_default();
    party
}

#[cfg(feature = "_online")]
pub(crate) fn get_empty_wallet(
    private_keys: bool,
    indexer_url: Option<String>,
) -> (Wallet, Online) {
    let mut wallet = get_test_wallet(private_keys, None);
    let online = wallet
        .go_online(test_go_online_options(indexer_url.as_deref()))
        .unwrap();
    (wallet, online)
}

#[cfg(feature = "_online")]
pub(crate) fn get_funded_noutxo_wallet(
    private_keys: bool,
    indexer_url: Option<String>,
) -> (Wallet, Online) {
    let (mut wallet, online) = get_empty_wallet(private_keys, indexer_url);
    fund_wallet(wallet.get_address().unwrap());
    (wallet, online)
}

#[cfg(feature = "_online")]
pub(crate) fn get_funded_party(private_keys: bool, indexer_url: Option<String>) -> SinglesigParty {
    let (wallet, online) = get_funded_noutxo_wallet(private_keys, indexer_url);
    let mut party = party!(wallet, online);
    party.create_utxos_default();
    party
}

#[cfg(feature = "_online")]
pub(crate) fn get_empty_party(private_keys: bool, indexer_url: Option<String>) -> SinglesigParty {
    let (wallet, online) = get_empty_wallet(private_keys, indexer_url);
    party!(wallet, online)
}

/// An online wallet with the given address reuse settings, not funded.
#[cfg(feature = "electrum")]
pub(crate) fn get_reusing_party_unfunded(vanilla: bool, colored: bool) -> SinglesigParty {
    create_test_data_dir();
    let keys = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot);
    let mut wallet_data = get_test_wallet_data(&get_test_data_dir_string());
    wallet_data.address_reuse_vanilla = vanilla;
    wallet_data.address_reuse_colored_auto = colored;
    let mut wallet = Wallet::new(wallet_data, SinglesigKeys::from_keys(&keys, None)).unwrap();
    let online = wallet.go_online(test_go_online_options(None)).unwrap();
    party!(wallet, online)
}

/// A funded wallet with the given address reuse settings and the default colored UTXOs.
#[cfg(feature = "electrum")]
pub(crate) fn get_reusing_party(vanilla: bool, colored: bool) -> SinglesigParty {
    let mut party = get_reusing_party_unfunded(vanilla, colored);
    fund_wallet(party.get_address());
    party.create_utxos_default();
    party
}

#[cfg(feature = "_online")]
pub(crate) fn get_funded_noutxo_party(
    private_keys: bool,
    indexer_url: Option<String>,
) -> SinglesigParty {
    let (wallet, online) = get_funded_noutxo_wallet(private_keys, indexer_url);
    party!(wallet, online)
}

#[cfg(feature = "_online")]
pub(crate) fn send_to_address(address: String) -> String {
    send_sats_to_address(address, None)
}

/// Sends `sats` (1 BTC by default) from the miner wallet to `address`, returning the txid.
#[cfg(feature = "_online")]
pub(crate) fn send_sats_to_address(address: String, sats: Option<u64>) -> String {
    let amt = BdkAmount::from_sat(sats.unwrap_or(100_000_000));
    let btc_str = amt.to_string_in(Denomination::Bitcoin);
    miner_cli(&["sendtoaddress", &address, &btc_str])
}

#[cfg(feature = "_online")]
pub(crate) fn fund_wallet(address: String) {
    send_to_address(address);
    mine(false);
}

#[cfg(feature = "electrum")]
pub(crate) fn compare_test_directories(src: &Path, dst: &Path, skip: &[&str]) {
    let ignores = RegexSet::new(skip).unwrap();
    let cmp = dircmp::Comparison::new(ignores);
    let diff = cmp.compare(src, dst).unwrap();
    assert!(diff.is_empty());
}

#[cfg(feature = "electrum")]
pub(crate) fn print_unspents(unspents: &[Unspent], msg: &str) {
    println!("\n{msg} ({} unspents)", unspents.len());
    for u in unspents {
        println!(
            "> {} {} {}",
            u.utxo.outpoint,
            u.utxo.btc_amount,
            if u.utxo.colorable {
                "colorable"
            } else {
                "vanilla"
            }
        );
        for a in &u.rgb_allocations {
            println!(
                "\t- {} {:?} {}",
                a.asset_id.as_ref().unwrap(),
                a.assignment,
                if a.settled { "settled" } else { "pending" }
            )
        }
    }
}

#[cfg(feature = "_online")]
pub(crate) fn wait_for_function<F>(mut func: F, timeout_secs: u8, interval_ms: u16) -> bool
where
    F: FnMut() -> bool,
{
    let start = Instant::now();
    let timeout = Duration::from_secs(timeout_secs as u64);
    while start.elapsed() < timeout {
        if func() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(interval_ms as u64));
    }
    false
}

#[cfg(feature = "electrum")]
pub(crate) fn write_opouts_to_reject_list(filename: &str, opouts: &[String]) {
    let lists_dir = PathBuf::from(join_with_sep(&LISTS_DIR_PARTS));
    if !lists_dir.exists() {
        fs::create_dir_all(&lists_dir).unwrap();
    }
    let file_path = lists_dir.join(filename);
    let mut file = std::fs::File::create(&file_path).unwrap();
    for opout in opouts {
        writeln!(file, "{}", opout).unwrap()
    }
}

/// The config of the electrum indexer the tests run against.
#[cfg(feature = "electrum")]
pub(crate) fn electrum_indexer_config() -> IndexerConfig {
    IndexerConfig::Electrum {
        url: ELECTRUM_URL.to_string(),
    }
}

/// The validation options of a consignment of the tests, taking the witness with the given TXID
/// (if any) from the consignment.
#[cfg(feature = "electrum")]
pub(crate) fn validation_options(offchain_txid: Option<&str>) -> ValidationOptions {
    ValidationOptions {
        bitcoin_network: BitcoinNetwork::Regtest,
        offchain_txid: offchain_txid.map(str::to_string),
        expected_asset_id: None,
        inspect: None,
    }
}

/// Validate the consignment at the given path with the indexer the tests run against, taking the
/// witness with the given TXID (if any) from the consignment and applying the given confirmation
/// policy.
#[cfg(feature = "electrum")]
pub(crate) fn validate_test_consignment(
    consignment_path: &str,
    offchain_txid: Option<&str>,
    min_confirmations: Option<u8>,
) -> Result<ConsignmentValidation, Error> {
    validate_consignment(
        consignment_path,
        &electrum_indexer_config(),
        &HashMap::new(),
        min_confirmations,
        &validation_options(offchain_txid),
    )
}

/// Fill in the SPV proofs the consignment at the given path is missing, with the indexer the
/// tests run against.
#[cfg(feature = "electrum")]
pub(crate) fn fill_proofs(consignment_path: &str) -> SpvProofFill {
    fill_spv_proofs(consignment_path, &electrum_indexer_config()).unwrap()
}

/// The SPV proof the consignment at the given path carries for the witness transaction with the
/// given TXID, if any.
#[cfg(feature = "electrum")]
pub(crate) fn witness_spv_proof(consignment_path: &str, txid: &str) -> Option<SpvProof> {
    RgbTransfer::load_file(consignment_path)
        .unwrap()
        .bundled_witnesses()
        .find(|witness_bundle| witness_bundle.witness_id().to_string() == txid)
        .and_then(|witness_bundle| witness_bundle.spv_proof.clone())
}

/// The assignment an inspected input spends, which the wallet and the consignment inspections
/// always resolve (only a fascia inspected without a wallet leaves it unresolved).
#[cfg(feature = "electrum")]
pub(crate) fn input_assignment(input: &RgbInputInfo) -> &Assignment {
    input
        .assignment
        .as_ref()
        .expect("input assignment should be resolved")
}

/// The index of the transaction input an inspected input is spent by, which the wallet and the
/// consignment inspections always resolve (only a fascia inspected without a wallet leaves it
/// unresolved).
#[cfg(feature = "electrum")]
pub(crate) fn input_vin(input: &RgbInputInfo) -> u32 {
    input.vin.expect("input vin should be resolved")
}

/// The transitions in the fascia of an operation on the asset with the given schema, sorted by
/// type, as reported both by the inspection of the wallet of `party`, which checks the transitions
/// against the schema and runs its scripts on what they spend, and by the wallet-less one given
/// the schema, which checks their structure: both have to accept the fascia and to report the
/// same transitions, with the same assignments in output. The returned ones are the wallet's.
#[cfg(feature = "electrum")]
pub(crate) fn inspect_schema_rules_transitions(
    party: &SinglesigParty,
    psbt: &str,
    fascia_path: &str,
    entropy: u64,
    asset_id: &str,
    asset_schema: AssetSchema,
) -> Vec<RgbTransitionInfo> {
    let wallet_inspection = party
        .wallet
        .inspect_fascia(
            psbt.to_string(),
            fascia_path.to_string(),
            Some(entropy),
            MAX_FASCIA_SIZE,
            MAX_FASCIA_BUNDLES,
        )
        .unwrap();
    let inspection = inspect_fascia(
        psbt.to_string(),
        fascia_path.to_string(),
        Some(entropy),
        MAX_FASCIA_SIZE,
        MAX_FASCIA_BUNDLES,
        BitcoinNetwork::Regtest,
        Some(HashMap::from([(asset_id.to_string(), asset_schema)])),
    )
    .unwrap();
    let transitions = |inspection: RgbInspection| {
        assert_eq!(inspection.operations.len(), 1);
        let operation = inspection.operations.into_iter().next().unwrap();
        assert_eq!(operation.asset_id, asset_id);
        assert_eq!(operation.checked_schema, Some(asset_schema));
        let mut transitions = operation.transitions;
        transitions.sort_by_key(|t| (t.r#type as u8, t.opid.clone()));
        transitions
    };
    let summary = |transitions: &[RgbTransitionInfo]| -> Vec<_> {
        transitions
            .iter()
            .map(|t| {
                let assignments: Vec<_> = t.outputs.iter().map(|o| o.assignment.clone()).collect();
                (t.r#type, t.opid.clone(), assignments)
            })
            .collect()
    };
    let wallet_transitions = transitions(wallet_inspection);
    assert_eq!(
        summary(&wallet_transitions),
        summary(&transitions(inspection))
    );
    wallet_transitions
}

/// The types of the transitions [`inspect_schema_rules_transitions`] returns.
#[cfg(feature = "electrum")]
pub(crate) fn inspect_schema_rules(
    party: &SinglesigParty,
    psbt: &str,
    fascia_path: &str,
    entropy: u64,
    asset_id: &str,
    asset_schema: AssetSchema,
) -> Vec<TypeOfTransition> {
    inspect_schema_rules_transitions(party, psbt, fascia_path, entropy, asset_id, asset_schema)
        .into_iter()
        .map(|t| t.r#type)
        .collect()
}

/// Commit the given PSBT to `bundles`, as the wallet does when it builds an operation: the PSBT
/// gets the MPC commitment of the bundles in its OP_RETURN output, and the new fascia gets the
/// witness TX and the MPC proof. The other data of the fascia comes from `fascia`. Return the
/// changed PSBT and the file of the new fascia, which is deleted when it is dropped.
#[cfg(feature = "electrum")]
pub(crate) fn commit_to_bundles(
    psbt: &Psbt,
    fascia: &Fascia,
    entropy: u64,
    bundles: BTreeMap<ContractId, TransitionBundle>,
) -> (Psbt, tempfile::NamedTempFile) {
    let mut source = MultiSource::with_static_entropy(entropy);
    source.messages = MediumOrdMap::from_checked(
        bundles
            .iter()
            .map(|(contract_id, bundle)| {
                (
                    ProtocolId::from(*contract_id),
                    Message::from(bundle.bundle_id()),
                )
            })
            .collect(),
    );
    let merkle_tree = MerkleTree::try_commit(&source).unwrap();
    let mut psbt = psbt.clone();
    let opret_output = psbt
        .unsigned_tx
        .output
        .iter_mut()
        .find(|o| o.script_pubkey.is_op_return())
        .unwrap();
    opret_output.script_pubkey = ScriptBuf::new_op_return(merkle_tree.commit_id().to_byte_array());
    let mut seal_witness = fascia.seal_witness().clone();
    seal_witness.tx = psbt.unsigned_tx.clone();
    seal_witness.mpc_merkle_block = MerkleBlock::from(&merkle_tree);
    let fascia = Fascia::new(seal_witness, Confined::from_checked(bundles));
    let file = tempfile::NamedTempFile::with_prefix("inspect_fascia::").unwrap();
    write_fascia(file.path(), &fascia).unwrap();
    (psbt, file)
}

/// A recipient of the given `assignment` paying the blind receive described by `receive_data`,
/// with optional encryption and the default transport endpoints.
#[cfg(feature = "electrum")]
pub(crate) fn blind_recipient(receive_data: &ReceiveData, assignment: Assignment) -> Recipient {
    Recipient {
        assignment,
        recipient_id: receive_data.recipient_id.clone(),
        public_key: Some(receive_data.public_key.clone()),
        expiration_timestamp: Some(receive_data.expiration_timestamp),
        encryption: Encryption::Optional,
        witness_data: None,
        transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
    }
}

/// A recipient of the given `assignment` paying the witness receive described by `receive_data`,
/// with the given witness amount, no blinding and the same defaults as [`blind_recipient`].
#[cfg(feature = "electrum")]
pub(crate) fn witness_recipient(
    receive_data: &ReceiveData,
    assignment: Assignment,
    amount_sat: u64,
) -> Recipient {
    Recipient {
        witness_data: Some(WitnessData {
            amount_sat,
            blinding: None,
        }),
        ..blind_recipient(receive_data, assignment)
    }
}

/// Build a recipient map sending the given `assignment` of the asset with ID `asset_id` to the
/// blind receive described by `receive_data`.
#[cfg(feature = "electrum")]
pub(crate) fn blind_recipient_map(
    asset_id: &str,
    receive_data: &ReceiveData,
    assignment: Assignment,
) -> HashMap<String, Vec<Recipient>> {
    HashMap::from([(
        asset_id.to_string(),
        vec![blind_recipient(receive_data, assignment)],
    )])
}

/// Build a recipient map sending the given `assignment` of the asset with ID `asset_id` to the
/// witness receive described by `receive_data`, with the given witness amount.
#[cfg(feature = "electrum")]
pub(crate) fn witness_recipient_map(
    asset_id: &str,
    receive_data: &ReceiveData,
    assignment: Assignment,
    amount_sat: u64,
) -> HashMap<String, Vec<Recipient>> {
    HashMap::from([(
        asset_id.to_string(),
        vec![witness_recipient(receive_data, assignment, amount_sat)],
    )])
}

/// A revealed seal on the given outpoint, with a random blinding.
#[cfg(feature = "electrum")]
pub(crate) fn seal_on(outpoint: &Outpoint) -> GraphSeal {
    GraphSeal::new_random(RgbTxid::from_str(&outpoint.txid).unwrap(), outpoint.vout)
}

/// Save the given seal in the wallet of `party`, as a blind receive does, so that the wallet knows
/// the concealed seal is its own.
#[cfg(feature = "electrum")]
pub(crate) fn store_secret_seal(party: &SinglesigParty, seal: GraphSeal) {
    let txn = party.wallet.database().begin_transaction().unwrap();
    party
        .wallet
        .rgb_stock(&txn)
        .unwrap()
        .store_secret_seal(seal)
        .unwrap();
    txn.commit().unwrap();
}

/// The script of the given regtest address.
#[cfg(feature = "electrum")]
pub(crate) fn script_of(address: &str) -> ScriptBuf {
    parse_address_str(address, BitcoinNetwork::Regtest)
        .unwrap()
        .script_pubkey()
}

/// Refresh both parties until the batch send with the given TXID and each of the receives with
/// the given recipient IDs are settled.
///
/// Waiting for the statuses the test expects, instead of for some transfer to change status, is
/// immune to a transfer being settled by a block another test mines and to a refresh taking longer
/// than a change wait allows.
#[cfg(feature = "electrum")]
pub(crate) fn settle_batch(
    sender: &mut SinglesigParty,
    receiver: &mut SinglesigParty,
    txid: &str,
    recipient_ids: &[&str],
) {
    for recipient_id in recipient_ids {
        receiver.wait_for_transfer_status_recipient(None, recipient_id, TransferStatus::Settled);
    }
    sender.wait_for_transfer_status_sender(None, txid, TransferStatus::Settled);
}

/// Send the given `assignment` of the asset with ID `asset_id` from `sender` to the blind receive
/// of `receiver` described by `receive_data`, then settle the transfer, returning its TXID.
#[cfg(feature = "electrum")]
pub(crate) fn send_to_blind_and_settle(
    sender: &mut SinglesigParty,
    receiver: &mut SinglesigParty,
    asset_id: &str,
    receive_data: &ReceiveData,
    assignment: Assignment,
) -> String {
    let recipient_map = blind_recipient_map(asset_id, receive_data, assignment);
    let txid = sender.send_retry(&recipient_map);
    receiver.wait_for_refresh(None);
    sender.wait_for_refresh(None);
    mine(false);
    settle_batch(sender, receiver, &txid, &[&receive_data.recipient_id]);
    txid
}

/// Send the given `assignment` of the asset with ID `asset_id` from `sender` to the blind receive
/// of `receiver` described by `receive_data`, and have `receiver` refuse the transfer.
#[cfg(feature = "electrum")]
pub(crate) fn send_to_blind_refused(
    sender: &mut SinglesigParty,
    receiver: &mut SinglesigParty,
    asset_id: &str,
    receive_data: &ReceiveData,
    assignment: Assignment,
) {
    let recipient_map = blind_recipient_map(asset_id, receive_data, assignment);
    let txid = sender.send_result(&recipient_map).unwrap().txid;
    receiver.wait_for_transfer_status_recipient(
        None,
        &receive_data.recipient_id,
        TransferStatus::Failed,
    );
    sender.wait_for_transfer_status_sender(Some(asset_id), &txid, TransferStatus::Failed);
}

/// Send the given `assignment` of the asset with ID `asset_id` from `sender` to a new blind receive
/// of `receiver`, then settle the transfer, returning its TXID.
#[cfg(feature = "electrum")]
pub(crate) fn send_and_settle(
    sender: &mut SinglesigParty,
    receiver: &mut SinglesigParty,
    asset_id: &str,
    assignment: Assignment,
) -> String {
    let receive_data = receiver.blind_receive();
    send_to_blind_and_settle(sender, receiver, asset_id, &receive_data, assignment)
}

/// The allocations held by the only colored UTXO of `party`.
#[cfg(feature = "electrum")]
pub(crate) fn single_colored_utxo_allocations(party: &mut SinglesigParty) -> Vec<RgbAllocation> {
    let unspents = party.list_unspents(true);
    let colored: Vec<&Unspent> = unspents
        .iter()
        .filter(|u| !u.rgb_allocations.is_empty())
        .collect();
    assert_eq!(colored.len(), 1);
    colored[0].rgb_allocations.clone()
}

/// The number of allocations of the UTXO at `outpoint` of `party`, if unspent.
#[cfg(feature = "electrum")]
pub(crate) fn utxo_num_allocations(
    party: &mut SinglesigParty,
    outpoint: &Outpoint,
) -> Option<usize> {
    party
        .list_unspents(true)
        .iter()
        .find(|u| u.utxo.outpoint == *outpoint)
        .map(|u| u.rgb_allocations.len())
}

/// Issue an IFA asset with its link right, linked from the contract with ID `linked_from`, if
/// given, and with the given reject list URL.
#[cfg(feature = "electrum")]
pub(crate) fn issue_asset_ifa_link(
    party: &mut SinglesigParty,
    linked_from: Option<String>,
    reject_list_url: Option<String>,
) -> AssetIFA {
    party
        .wallet
        .issue_asset_ifa(
            Some(TICKER.to_string()),
            NAME.to_string(),
            PRECISION,
            vec![AMOUNT],
            vec![],
            reject_list_url,
            true,
            linked_from,
            false,
        )
        .unwrap()
}

/// Issue an IFA asset with its link right, plus the IFA contract replacing it, issued linked from
/// it: the pair a link needs, as the contract to link to has to be known to the wallet and to
/// point back at the linking one.
#[cfg(feature = "electrum")]
pub(crate) fn issue_asset_ifa_link_pair(party: &mut SinglesigParty) -> (AssetIFA, AssetIFA) {
    let asset = issue_asset_ifa_link(party, None, None);
    let replacement = issue_asset_ifa_link(party, Some(asset.asset_id.clone()), None);
    (asset, replacement)
}

/// The number of allocations of the link right of the asset with the given ID held by the given
/// party.
#[cfg(feature = "electrum")]
pub(crate) fn link_rights(party: &mut SinglesigParty, asset_id: &str) -> usize {
    party
        .list_unspents(false)
        .iter()
        .flat_map(|u| u.rgb_allocations.iter())
        .filter(|a| {
            a.asset_id.as_deref() == Some(asset_id) && a.assignment == Assignment::LinkRight
        })
        .count()
}

/// The outpoints of the unspent UTXOs of the given wallet holding the link right of the given
/// asset, according to its stock, which also knows about the ones rgb-lib doesn't track: at most
/// one is expected, a list lets the tests check that.
#[cfg(feature = "electrum")]
pub(crate) fn link_right_outpoints(wallet: &Wallet, asset_id: &str) -> Vec<OutPoint> {
    let contract_id = ContractId::from_str(asset_id).unwrap();
    let txn = wallet.database().begin_transaction().unwrap();
    let outpoints: Vec<OutPoint> = txn
        .get_unspent_txos(vec![])
        .unwrap()
        .into_iter()
        .map(OutPoint::from)
        .collect();
    let stock = wallet.rgb_stock(&txn).unwrap();
    let mut link_right_outpoints = vec![];
    for (seal, opout_state_map) in stock
        .contract_assignments_for(contract_id, outpoints)
        .unwrap()
    {
        if opout_state_map.keys().any(|opout| opout.ty == OS_LINK) {
            link_right_outpoints.push(seal.to_outpoint());
        }
    }
    txn.commit().unwrap();
    link_right_outpoints
}

/// The TXID of the given PSBT.
#[cfg(feature = "electrum")]
pub(crate) fn psbt_txid(psbt: &str) -> String {
    Psbt::from_str(psbt)
        .unwrap()
        .unsigned_tx
        .compute_txid()
        .to_string()
}

/// Whether an asset of the given schema supports the given assignment.
#[cfg(feature = "electrum")]
pub(crate) fn schema_supports_assignment(schema: AssetSchema, assignment: &Assignment) -> bool {
    match schema {
        AssetSchema::Nia | AssetSchema::Cfa => matches!(assignment, Assignment::Fungible(_)),
        AssetSchema::Uda => matches!(assignment, Assignment::NonFungible),
        AssetSchema::Ifa => matches!(
            assignment,
            Assignment::Fungible(_) | Assignment::InflationRight(_) | Assignment::LinkRight
        ),
        AssetSchema::Bfa => matches!(
            assignment,
            Assignment::Fungible(_) | Assignment::LinkRight | Assignment::MintRight
        ),
    }
}

/// The assignment a receive request ends up with for an asset of the given schema (`None` when no
/// asset is specified), or `None` if the request is invalid.
#[cfg(feature = "electrum")]
fn expected_receive_assignment(
    schema: Option<AssetSchema>,
    assignment: &Assignment,
) -> Option<Assignment> {
    match (schema, assignment) {
        // without an asset only an amount can be requested
        (None, Assignment::Fungible(_) | Assignment::Any) => Some(assignment.clone()),
        (None, _) => None,
        // "any" is narrowed down to the schema's assignment, if it has only one
        (Some(AssetSchema::Nia | AssetSchema::Cfa), Assignment::Any) => {
            Some(Assignment::Fungible(0))
        }
        (Some(AssetSchema::Uda), Assignment::Any) => Some(Assignment::NonFungible),
        (Some(AssetSchema::Ifa | AssetSchema::Bfa), Assignment::Any) => Some(Assignment::Any),
        (Some(schema), _) if schema_supports_assignment(schema, assignment) => {
            Some(assignment.clone())
        }
        (Some(_), _) => None,
    }
}

/// A receive API of the wallet, i.e. [`Wallet::blind_receive`] or [`Wallet::witness_receive`].
#[cfg(feature = "electrum")]
pub(crate) type ReceiveFn = fn(
    &mut Wallet,
    Option<Online>,
    Option<String>,
    Assignment,
    ReceiveAmountPolicy,
    u64,
    Vec<String>,
    u8,
    Option<Encryption>,
) -> Result<ReceiveData, Error>;

/// Request, with the given receive API, every assignment kind for no asset and for an asset of
/// each schema, checking that either the request is refused as invalid or the invoice and the
/// transfer carry the expected assignment. The [`ReceiveAmountPolicy::Exact`] policy is requested,
/// checking it's refused for an assignment without an amount, which is then requested with
/// [`ReceiveAmountPolicy::Whatever`].
#[cfg(feature = "electrum")]
pub(crate) fn check_receive_schema_assignment_combinations(
    party: &mut SinglesigParty,
    receive: ReceiveFn,
) {
    let amount = 66;
    // issue all the assets upfront, as blind receives take up allocation slots
    let mut schemas: Vec<(Option<AssetSchema>, Option<String>)> = vec![(None, None)];
    for schema in AssetSchema::iter() {
        schemas.push((Some(schema), Some(party.issue_asset_of_schema(schema))));
    }
    // all the assignment kinds, with an amount where they have one
    let assignments: Vec<Assignment> = Assignment::iter()
        .map(|a| match a {
            Assignment::Fungible(_) => Assignment::Fungible(amount),
            Assignment::InflationRight(_) => Assignment::InflationRight(amount),
            Assignment::NonFungible
            | Assignment::LinkRight
            | Assignment::MintRight
            | Assignment::Any => a,
        })
        .collect();
    for (schema, asset_id) in schemas {
        for assignment in &assignments {
            let context = format!("schema {schema:?}, assignment {assignment:?}");
            let mut receive_with_policy = |receive_amount_policy| {
                receive(
                    &mut party.wallet,
                    Some(party.online),
                    asset_id.clone(),
                    assignment.clone(),
                    receive_amount_policy,
                    default_rcv_expiration(),
                    TRANSPORT_ENDPOINTS.clone(),
                    MIN_CONFIRMATIONS,
                    None,
                )
            };
            let mut receive_amount_policy = ReceiveAmountPolicy::Exact;
            let mut result = receive_with_policy(receive_amount_policy);
            // the assignments without an amount to check
            if matches!(
                assignment,
                Assignment::NonFungible
                    | Assignment::LinkRight
                    | Assignment::MintRight
                    | Assignment::Any
            ) {
                assert!(
                    matches!(result, Err(Error::NoReceiveAmount)),
                    "{context}: {result:?}"
                );
                receive_amount_policy = ReceiveAmountPolicy::Whatever;
                result = receive_with_policy(receive_amount_policy);
            }
            let Some(expected) = expected_receive_assignment(schema, assignment) else {
                assert_matches!(result, Err(Error::InvalidAssignment));
                continue;
            };
            let receive_data = result.unwrap_or_else(|e| panic!("{context}: {e:?}"));
            let invoice = Invoice::new(receive_data.invoice.clone())
                .unwrap_or_else(|e| panic!("{context}: {e:?}: {}", receive_data.invoice));
            let invoice_data = invoice.invoice_data();
            assert_eq!(invoice_data.asset_schema, schema, "{context}");
            assert_eq!(invoice_data.asset_id, asset_id, "{context}");
            assert_eq!(invoice_data.assignment, expected, "{context}");
            let transfer = party.get_test_transfer_recipient(&receive_data.recipient_id);
            assert_eq!(transfer.requested_assignment, Some(expected), "{context}");
            assert_eq!(
                transfer.receive_amount_policy,
                Some(receive_amount_policy),
                "{context}"
            );
        }
    }
}

#[cfg(feature = "electrum")]
pub(crate) fn get_proxy_client(proxy_url: Option<&str>) -> ProxyClient {
    ProxyClient::new(proxy_url.unwrap_or(PROXY_URL)).unwrap()
}

/// Post a consignment file to the invoice of `recipient_id` (with pubkey `recipient_pk`) acting as
/// a sender with a fresh key, returning the sender key and the transfer ID.
#[cfg(feature = "electrum")]
pub(crate) fn post_test_consignment(
    proxy_client: &ProxyClient,
    recipient_id: &str,
    recipient_pk: &str,
    consignment_path: &Path,
    consignment_hash: &str,
) -> (ed25519_dalek::SigningKey, String) {
    let sender_sk = gen_ed25519();
    let sender_pk = hex::encode(sender_sk.verifying_key().to_bytes());
    let invoice_id = invoice_id(recipient_id, recipient_pk);
    let transfer_id = transfer_id(&invoice_id, &sender_pk);
    let blob_hash = hash_file(consignment_path).unwrap();
    let digest = sha256_digest(
        post_consignment_message(&transfer_id, consignment_hash, &blob_hash).as_bytes(),
    );
    let data = PostConsignmentData {
        invoice_id,
        transfer_id: transfer_id.clone(),
        sender_transport_endpoint: PROXY_ENDPOINT.clone(),
        sender_pk,
        consignment_hash: consignment_hash.to_string(),
        batch: false,
        signature: hex::encode(sign_ed25519(&sender_sk, &digest)),
    };
    let res = proxy_client
        .post_consignment(
            &data,
            consignment_path,
            &now().unix_timestamp().to_string(),
            "0",
            &mut false,
        )
        .unwrap();
    assert_eq!(res.result, Some(true), "{:?}", res.error);
    (sender_sk, transfer_id)
}

/// Post a media file for a transfer created with [`post_test_consignment`].
#[cfg(feature = "electrum")]
pub(crate) fn post_test_media(
    proxy_client: &ProxyClient,
    sender_sk: &ed25519_dalek::SigningKey,
    transfer_id: &str,
    media_id: &str,
    media_path: &Path,
) {
    let blob_hash = hash_file(media_path).unwrap();
    let digest = sha256_digest(post_media_message(transfer_id, media_id, &blob_hash).as_bytes());
    let res = proxy_client
        .post_media(
            transfer_id,
            media_id,
            media_path,
            &hex::encode(sign_ed25519(sender_sk, &digest)),
        )
        .unwrap();
    assert_eq!(res.result, Some(true), "{:?}", res.error);
}

#[cfg(feature = "bitcoind")]
pub(crate) fn bitcoind_pass_auth() -> BitcoindAuth {
    BitcoindAuth::UserPass {
        username: BITCOIND_USER.to_string(),
        password: BITCOIND_PASSWORD.to_string(),
    }
}

// the no-filters node authenticates via its cookie file (exported by regtest.sh) so both auth
// methods get coverage
#[cfg(feature = "bitcoind")]
pub(crate) fn bitcoind_cookie_auth() -> BitcoindAuth {
    BitcoindAuth::CookieFile {
        path: join_with_sep(&["tests", "tmp_srv", "bitcoind_no_filters.cookie"]),
    }
}

#[cfg(feature = "_online")]
pub(crate) fn test_indexer_config(indexer_url: &str) -> IndexerConfig {
    let url = indexer_url.to_string();
    #[cfg(feature = "bitcoind")]
    if [BITCOIND_URL, BITCOIND_NO_TXINDEX_URL].contains(&indexer_url) {
        return IndexerConfig::Bitcoind {
            url,
            auth: bitcoind_pass_auth(),
        };
    }
    #[cfg(feature = "bitcoind")]
    if indexer_url == BITCOIND_NO_FILTERS_URL {
        return IndexerConfig::Bitcoind {
            url,
            auth: bitcoind_cookie_auth(),
        };
    }
    #[cfg(any(feature = "electrum", feature = "esplora"))]
    if indexer_url == ESPLORA_URL {
        return IndexerConfig::Esplora { url };
    }
    #[cfg(feature = "waterfalls")]
    if indexer_url == WATERFALLS_URL {
        return IndexerConfig::Waterfalls { url };
    }
    #[cfg(feature = "electrum")]
    return IndexerConfig::Electrum { url };
    #[cfg(all(feature = "esplora", not(feature = "electrum")))]
    return IndexerConfig::Esplora { url };
    #[cfg(all(
        feature = "waterfalls",
        not(any(feature = "electrum", feature = "esplora"))
    ))]
    return IndexerConfig::Waterfalls { url };
    #[cfg(all(
        feature = "bitcoind",
        not(any(feature = "electrum", feature = "esplora", feature = "waterfalls"))
    ))]
    return IndexerConfig::Bitcoind {
        url,
        auth: bitcoind_pass_auth(),
    };
}

#[cfg(feature = "_online")]
pub(crate) fn test_go_online_options(indexer_url: Option<&str>) -> OnlineOptions {
    OnlineOptions {
        indexer_config: test_indexer_config(indexer_url.unwrap_or(DEFAULT_INDEXER_URL)),
        skip_consistency_check: true,
        vanilla_sync_lookback: INDEXER_SYNC_LOOKBACK as u32,
        failed_witness_receive_grace_secs: FAILED_WITNESS_RECEIVE_GRACE_SECS,
        proxy_auth_keys: HashMap::new(),
        evm_chains: test_evm_chains(HashMap::from([(
            super::super::ANVIL_CHAIN_ID,
            super::super::EVM_RPC_URL.to_string(),
        )])),
    }
}

/// The EVM chains with the given RPC URLs, by chain ID, allowing mints to leave from
/// `MIN_MINT_LOCK_BLOCKS` to `MAX_MINT_LOCK_BLOCKS` blocks for their lock
#[cfg(feature = "_online")]
pub(crate) fn test_evm_chains(evm_rpc_urls: HashMap<u64, String>) -> HashMap<u64, EvmChain> {
    evm_rpc_urls
        .into_iter()
        .map(|(chain_id, rpc_url)| {
            let evm_chain = EvmChain {
                rpc_url,
                min_mint_lock_blocks: super::super::MIN_MINT_LOCK_BLOCKS,
                max_mint_lock_blocks: super::super::MAX_MINT_LOCK_BLOCKS,
            };
            (chain_id, evm_chain)
        })
        .collect()
}

#[cfg(feature = "_online")]
pub(crate) fn default_rcv_expiration() -> u64 {
    (now().unix_timestamp() + DURATION_RCV_TRANSFER as i64) as u64
}

#[cfg(feature = "_online")]
pub(crate) fn default_send_expiration() -> u64 {
    (now().unix_timestamp() + DURATION_SEND_TRANSFER as i64) as u64
}

// proxy that forwards every call to the real one, except ACK posts and gets that receive an
// unparsable response while `fail_ack` is set; it also returns how many times a consignment
// has been requested
#[cfg(feature = "electrum")]
pub(crate) fn failing_ack_proxy(
    fail_ack: Arc<AtomicBool>,
) -> (mockito::ServerGuard, mockito::Mock, Arc<AtomicUsize>) {
    let consignment_gets = Arc::new(AtomicUsize::new(0));
    let gets = Arc::clone(&consignment_gets);
    let mut server = mockito::Server::new();
    let mock = server
        .mock("POST", "/json-rpc")
        .with_body_from_request(move |req| {
            let body = req.body().unwrap().clone();
            let body_str = String::from_utf8_lossy(&body);
            if body_str.contains("\"consignment.get\"") {
                gets.fetch_add(1, Ordering::Relaxed);
            }
            if fail_ack.load(Ordering::Relaxed)
                && (body_str.contains("\"ack.post\"") || body_str.contains("\"ack.get\""))
            {
                return b"not valid json".to_vec();
            }
            forward_to_proxy(req, body)
        })
        .expect_at_least(1)
        .create();
    (server, mock, consignment_gets)
}

// proxy that forwards every call to the real one, except transfer lists that receive an
// unparsable response while `fail_list` is set
#[cfg(feature = "electrum")]
pub(crate) fn failing_list_proxy(
    fail_list: Arc<AtomicBool>,
) -> (mockito::ServerGuard, mockito::Mock) {
    let mut server = mockito::Server::new();
    let mock = server
        .mock("POST", "/json-rpc")
        .with_body_from_request(move |req| {
            let body = req.body().unwrap().clone();
            if fail_list.load(Ordering::Relaxed)
                && String::from_utf8_lossy(&body).contains("\"transfer.list\"")
            {
                return b"not valid json".to_vec();
            }
            forward_to_proxy(req, body)
        })
        .expect_at_least(1)
        .create();
    (server, mock)
}

// proxy that forwards every call to the real one, except the calls starting a new transfer
// (invoice.prepare, consignment.post and ack.prepare) that are refused as by a draining proxy
#[cfg(feature = "electrum")]
pub(crate) fn draining_proxy(draining: Arc<AtomicBool>) -> (mockito::ServerGuard, mockito::Mock) {
    let mut server = mockito::Server::new();
    let mock = server
        .mock("POST", "/json-rpc")
        .with_body_from_request(move |req| {
            let body = req.body().unwrap().clone();
            let body_str = String::from_utf8_lossy(&body);
            // consignment.post is a multipart call, so its method name is not quoted
            if draining.load(Ordering::Relaxed)
                && ["invoice.prepare", "consignment.post", "ack.prepare"]
                    .iter()
                    .any(|m| body_str.contains(m))
            {
                return br#"{"jsonrpc":"2.0","id":null,"error":{"code":-115,"message":"Server draining"}}"#.to_vec();
            }
            forward_to_proxy(req, body)
        })
        .expect_at_least(1)
        .create();
    (server, mock)
}

// proxy that forwards every call to the real one, advertising `max_media` in server.info (not
// advertising any while it's 0, which a proxy cannot set)
#[cfg(feature = "electrum")]
pub(crate) fn max_media_proxy(
    max_media: Arc<AtomicUsize>,
) -> (mockito::ServerGuard, mockito::Mock) {
    let mut server = mockito::Server::new();
    let mock = server
        .mock("POST", "/json-rpc")
        .with_body_from_request(move |req| {
            let body = req.body().unwrap().clone();
            let is_info = String::from_utf8_lossy(&body).contains("\"server.info\"");
            let res = forward_to_proxy(req, body);
            if !is_info {
                return res;
            }
            let mut res: serde_json::Value = serde_json::from_slice(&res).unwrap();
            let result = res["result"].as_object_mut().unwrap();
            match max_media.load(Ordering::Relaxed) {
                0 => result.remove("max_media"),
                max => result.insert(s!("max_media"), max.to_string().into()),
            };
            serde_json::to_vec(&res).unwrap()
        })
        .expect_at_least(1)
        .create();
    (server, mock)
}

// proxy that forwards every call to the real one, except ack.post responses, whose `expires_at`
// is replaced with the given one
#[cfg(feature = "electrum")]
pub(crate) fn expires_at_proxy(expires_at: String) -> (mockito::ServerGuard, mockito::Mock) {
    let mut server = mockito::Server::new();
    let mock = server
        .mock("POST", "/json-rpc")
        .with_body_from_request(move |req| {
            let body = req.body().unwrap().clone();
            let is_ack_post = String::from_utf8_lossy(&body).contains("\"ack.post\"");
            let res = forward_to_proxy(req, body);
            if !is_ack_post {
                return res;
            }
            let mut res: serde_json::Value = serde_json::from_slice(&res).unwrap();
            if let Some(result) = res.get_mut("result").and_then(|r| r.as_object_mut()) {
                result.insert(s!("expires_at"), expires_at.clone().into());
            }
            serde_json::to_vec(&res).unwrap()
        })
        .expect_at_least(1)
        .create();
    (server, mock)
}

// what a hostile sender proxy releases in place of the signed TX of an operation
#[cfg(feature = "electrum")]
#[derive(Clone, Copy, Debug)]
pub(crate) enum HostileRelease {
    // a payload that is not base64
    InvalidBase64,
    // a payload that cannot be decrypted
    InvalidCiphertext,
    // a hash that is not one
    InvalidHash,
    // a payload that, once decrypted, is not a TX
    InvalidTx,
    // a valid TX other than the one the consignment is anchored to
    OtherTx,
    // the expected TX with its witnesses stripped, which doesn't change its txid, encrypted with a
    // key of the proxy, returned as the sender's
    StrippedWitnesses,
    // the TX as the real proxy releases it
    Untouched,
}

// proxy that forwards every call to the real one, except ack.post responses, where the signed TX
// is released as `release` says, which can be changed between calls: both in place of the TX the
// real proxy releases and when the real proxy answers with an error (e.g. to the recipient of a
// donation, an operation it doesn't know). Payloads are encrypted for the given recipient with the
// real sender's operation seed, to be set after sending, before the recipient ACKs
#[cfg(feature = "electrum")]
pub(crate) fn released_tx_proxy(
    release: Arc<std::sync::Mutex<HostileRelease>>,
    recipient_pubkey_hex: &str,
    sender_seed: Arc<std::sync::OnceLock<[u8; 32]>>,
) -> (mockito::ServerGuard, mockito::Mock, String) {
    let recipient_pk =
        verifying_key_from_bytes(&hex::decode(recipient_pubkey_hex).unwrap()).unwrap();
    // payload, hash and sender pubkey releasing the given bytes, encrypted with the given key
    let encrypt = move |bytes: &[u8], sk: &ed25519_dalek::SigningKey| {
        let sym_key = derive_shared(sk, &recipient_pk).unwrap().sym_key;
        let hash = sha256_digest(bytes);
        (
            general_purpose::STANDARD.encode(encrypt_blob(bytes, &sym_key, &hash).unwrap()),
            hex::encode(hash),
            hex::encode(sk.verifying_key().as_bytes()),
        )
    };
    let mut server = mockito::Server::new();
    let mock = server
        .mock("POST", "/json-rpc")
        .with_body_from_request(move |req| {
            let body = req.body().unwrap().clone();
            let is_ack_post = String::from_utf8_lossy(&body).contains("\"ack.post\"");
            let res = forward_to_proxy(req, body);
            let release = *release.lock().unwrap();
            if !is_ack_post || matches!(release, HostileRelease::Untouched) {
                return res;
            }
            let mut res: serde_json::Value = serde_json::from_slice(&res).unwrap();
            let released = res
                .get("result")
                .and_then(|r| r.get("signed_tx"))
                .is_some_and(|tx| !tx.is_null());
            let failed = res.get("error").is_some_and(|e| !e.is_null());
            if !released && !failed {
                return serde_json::to_vec(&res).unwrap();
            }
            let sender_sk = ed25519_from_seed(
                sender_seed
                    .get()
                    .expect("sender seed must be set before the ACK"),
            );
            let other_tx = bitcoin::consensus::serialize(
                &bitcoin::blockdata::constants::genesis_block(bitcoin::Network::Regtest).txdata[0],
            );
            let (signed_tx, signed_tx_hash, sender_pk) = match release {
                HostileRelease::InvalidBase64 => {
                    let (_, hash, pk) = encrypt(&other_tx, &sender_sk);
                    (s!("!"), hash, pk)
                }
                HostileRelease::InvalidCiphertext => {
                    let (_, hash, pk) = encrypt(&other_tx, &sender_sk);
                    (general_purpose::STANDARD.encode([0; 32]), hash, pk)
                }
                HostileRelease::InvalidHash => {
                    let (blob, _, pk) = encrypt(&other_tx, &sender_sk);
                    (blob, s!("invalid"), pk)
                }
                HostileRelease::InvalidTx => encrypt(b"not a transaction", &sender_sk),
                HostileRelease::OtherTx => encrypt(&other_tx, &sender_sk),
                HostileRelease::StrippedWitnesses => {
                    // the real proxy released the TX, encrypted with the sender's operation key
                    let result = &res["result"];
                    let (_, _, sender_pk) = encrypt(&[], &sender_sk);
                    assert_eq!(result["sender_pk"].as_str(), Some(sender_pk.as_str()));
                    let sym_key = derive_shared(&sender_sk, &recipient_pk).unwrap().sym_key;
                    let tx_bytes = decrypt_blob(
                        &general_purpose::STANDARD
                            .decode(result["signed_tx"].as_str().unwrap())
                            .unwrap(),
                        &sym_key,
                        &decode_hash_hex(result["signed_tx_hash"].as_str().unwrap()).unwrap(),
                    )
                    .unwrap();
                    let mut tx: bitcoin::Transaction =
                        bitcoin::consensus::deserialize(&tx_bytes).unwrap();
                    assert!(tx.input.iter().all(|i| !i.witness.is_empty()));
                    tx.input.iter_mut().for_each(|i| i.witness.clear());
                    encrypt(
                        &bitcoin::consensus::serialize(&tx),
                        &ed25519_from_seed(&[2; 32]),
                    )
                }
                HostileRelease::Untouched => unreachable!("returned above"),
            };
            let mut result = match res.get("result") {
                Some(result) if result.is_object() => result.clone(),
                _ => serde_json::json!({ "result": true }),
            };
            result["sender_pk"] = sender_pk.into();
            result["signed_tx"] = signed_tx.into();
            result["signed_tx_hash"] = signed_tx_hash.into();
            let res = res.as_object_mut().unwrap();
            res.remove("error");
            res.insert(s!("result"), result);
            serde_json::to_vec(&res).unwrap()
        })
        .expect_at_least(1)
        .create();
    let endpoint = format!("rpc://{}/json-rpc", server.host_with_port());
    (server, mock, endpoint)
}

// proxy that forwards every call to the real one, except calls to `fail_method` that are answered
// with an error with the given code, after the real proxy has handled them if `forward_failed`
// (e.g. a consignment stored, then reported as not) or without forwarding them otherwise; it also
// returns its transport endpoint
#[cfg(feature = "electrum")]
pub(crate) fn proxy_failing(
    fail_method: &'static str,
    forward_failed: bool,
    code: i64,
) -> (mockito::ServerGuard, mockito::Mock, String) {
    proxy_failing_while(
        fail_method,
        forward_failed,
        code,
        Arc::new(AtomicBool::new(true)),
    )
}

// proxy like the one of `proxy_failing`, failing calls to `fail_method` only while `failing` is set
#[cfg(feature = "electrum")]
pub(crate) fn proxy_failing_while(
    fail_method: &'static str,
    forward_failed: bool,
    code: i64,
    failing: Arc<AtomicBool>,
) -> (mockito::ServerGuard, mockito::Mock, String) {
    let mut server = mockito::Server::new();
    let mock = server
        .mock("POST", "/json-rpc")
        .with_body_from_request(move |req| {
            let body = req.body().unwrap().clone();
            let fail = failing.load(Ordering::Relaxed)
                && String::from_utf8_lossy(&body).contains(fail_method);
            let forwarded = if fail && !forward_failed {
                vec![]
            } else {
                forward_to_proxy(req, body)
            };
            if fail {
                return format!(
                    r#"{{"jsonrpc":"2.0","id":null,"error":{{"code":{code},"message":"error"}}}}"#
                )
                .into_bytes();
            }
            forwarded
        })
        .expect_at_least(1)
        .create();
    let endpoint = format!("rpc://{}/json-rpc", server.host_with_port());
    (server, mock, endpoint)
}

// TCP relay to the proxy that can be stopped, for the proxy to be reachable through the transport
// endpoint of the relay only until then
#[cfg(feature = "electrum")]
pub(crate) struct ProxyRelay {
    pub(crate) endpoint: String,
    addr: SocketAddr,
    stopped: Arc<AtomicBool>,
    acceptor: JoinHandle<()>,
}

#[cfg(feature = "electrum")]
impl ProxyRelay {
    pub(crate) fn start() -> Self {
        Self::start_at(SocketAddr::from(([127, 0, 0, 1], 0)))
    }

    // start relaying at the given address, e.g. the one of a relay that has been stopped
    pub(crate) fn start_at(addr: SocketAddr) -> Self {
        let listener = TcpListener::bind(addr).unwrap();
        let addr = listener.local_addr().unwrap();
        let stopped = Arc::new(AtomicBool::new(false));
        let acceptor = std::thread::spawn({
            let stopped = stopped.clone();
            move || {
                for client in listener.incoming() {
                    if stopped.load(Ordering::Relaxed) {
                        break;
                    }
                    let client = client.unwrap();
                    let proxy = TcpStream::connect(PROXY_HOST.split('/').next().unwrap()).unwrap();
                    for (mut from, mut to) in [
                        (client.try_clone().unwrap(), proxy.try_clone().unwrap()),
                        (proxy, client),
                    ] {
                        std::thread::spawn(move || {
                            let _ = io::copy(&mut from, &mut to);
                            let _ = to.shutdown(Shutdown::Write);
                        });
                    }
                }
            }
        });
        Self {
            endpoint: format!("rpc://{addr}/json-rpc"),
            addr,
            stopped,
            acceptor,
        }
    }

    // stop relaying: connections to the transport endpoint are refused from now on, until a
    // relay is started at the returned address
    pub(crate) fn stop(self) -> SocketAddr {
        self.stopped.store(true, Ordering::Relaxed);
        // wake the acceptor up, for it to close the listener
        let _ = TcpStream::connect(self.addr);
        self.acceptor.join().unwrap();
        self.addr
    }
}

// forward a request received by a mock proxy to the real one, returning its response body
#[cfg(feature = "electrum")]
fn forward_to_proxy(req: &mockito::Request, body: Vec<u8>) -> Vec<u8> {
    let content_type = req.header(CONTENT_TYPE)[0].clone();
    // the blocking client cannot run inside mockito's async runtime
    std::thread::spawn(move || {
        RestClient::new()
            .post(PROXY_URL)
            .header(CONTENT_TYPE, content_type)
            .body(body)
            .send()
            .unwrap()
            .bytes()
            .unwrap()
            .to_vec()
    })
    .join()
    .unwrap()
}

/// The payer pays the colored address of a witness receive invoice, the wallet fast syncs, as it
/// does on its own, and sees the TX while it is unconfirmed, then the payer replaces it (RBF), gets
/// the replacement mined and the wallet fast syncs again.
/// Returns the wallet, the output the first TX paid and the replacement's txid.
#[cfg(feature = "electrum")]
pub(crate) fn received_then_replaced(
    replacement_pays_us: bool,
) -> (SinglesigParty, Outpoint, String) {
    initialize();
    let mut party = get_funded_party!();
    // the address a payer gets from the invoice of a witness receive
    let colored = party.witness_receive().address.unwrap();
    let elsewhere = miner_cli(&["getnewaddress"]);
    let coin = miner_coin(100_000);

    let first = miner_send(&coin, &[(&colored, "0.00005"), (&elsewhere, "0.00094")]);
    let received = Outpoint {
        txid: first.clone(),
        vout: 0,
    };
    let mut seen = None;
    let synced = || {
        party.sync_keychains(SyncStrategy::FastSync);
        seen = party.listed_utxo(&received);
        seen.is_some()
    };
    assert!(
        wait_for_function(synced, 30, 500),
        "the wallet never saw {received}"
    );
    let seen = seen.unwrap();
    assert!(seen.exists);

    let replacement = if replacement_pays_us {
        miner_send(&coin, &[(&colored, "0.0000033"), (&elsewhere, "0.0008967")])
    } else {
        miner_send(&coin, &[(&elsewhere, "0.0009")])
    };
    mine(false);
    assert!(
        miner_cli(&["gettxout", &first, "0"]).is_empty(),
        "the first TX is gone"
    );
    party.sync_keychains(SyncStrategy::FastSync);
    (party, received, replacement)
}

/// A wallet whose only colored UTXO is unconfirmed and was created by a payer, who can replace
/// its TX: the payer pays the address of a witness receive the wallet then fails, so the UTXO is
/// not kept for it anymore and a blind receive can pick it. Returns the wallet, the UTXO and the
/// replacement, a TX not paying the wallet that is yet to be broadcast.
#[cfg(feature = "electrum")]
pub(crate) fn party_with_replaceable_utxo() -> (SinglesigParty, Outpoint, impl FnOnce()) {
    let mut party = get_funded_noutxo_party!();
    let receive_data = party.witness_receive();
    let colored = receive_data.address.unwrap();
    let elsewhere = miner_cli(&["getnewaddress"]);
    let coin = miner_coin(100_000);

    let txid = miner_send(&coin, &[(&colored, "0.00005"), (&elsewhere, "0.00094")]);
    let utxo = Outpoint { txid, vout: 0 };
    let synced = || {
        party.sync_keychains(SyncStrategy::FastSync);
        party.listed_utxo(&utxo).is_some_and(|u| u.exists)
    };
    assert!(wait_for_function(synced, 30, 500));
    assert!(party.fail_transfers_single(receive_data.batch_transfer_idx));

    let replace = move || {
        miner_send(&coin, &[(&elsewhere, "0.0009")]);
        mine(false);
    };
    (party, utxo, replace)
}
