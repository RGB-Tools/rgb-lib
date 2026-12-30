use super::*;

#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error("Error converting JSON: {0}")]
    JSONConversion(#[from] serde_json::Error),

    #[error("Error converting string into number")]
    StringToNumberConversion,

    #[error("Error from rgb-lib: {0}")]
    RgbLib(#[from] RgbLibError),

    #[error("Type mismatch")]
    TypeMismatch,
}

impl COpaqueStruct {
    fn new<T: 'static>(other: T) -> Self {
        let mut hasher = DefaultHasher::new();
        TypeId::of::<T>().hash(&mut hasher);
        let ty = hasher.finish();

        COpaqueStruct {
            ptr: Box::into_raw(Box::new(other)) as *const c_void,
            ty,
        }
    }

    fn raw<T>(ptr: *const T) -> Self {
        COpaqueStruct {
            ptr: ptr as *const c_void,
            ty: 0,
        }
    }
}

trait CReturnType: Sized + 'static {
    #[allow(clippy::mut_from_ref)]
    fn from_opaque(other: &COpaqueStruct) -> Result<&mut Self, Error> {
        let mut hasher = DefaultHasher::new();
        TypeId::of::<Self>().hash(&mut hasher);
        let ty = hasher.finish();

        if other.ty != ty {
            return Err(Error::TypeMismatch);
        }

        let boxed = unsafe { Box::from_raw(other.ptr as *mut Self) };
        Ok(Box::leak(boxed))
    }
}
impl CReturnType for Wallet {}

impl<T: 'static, E> From<Result<T, E>> for CResult
where
    E: std::fmt::Debug,
{
    fn from(other: Result<T, E>) -> Self {
        match other {
            Ok(d) => CResult {
                result: CResultValue::Ok,
                inner: COpaqueStruct::new(d),
            },
            Err(e) => CResult {
                result: CResultValue::Err,
                inner: COpaqueStruct::raw(string_to_ptr(format!("{e:?}"))),
            },
        }
    }
}

impl From<Result<String, Error>> for CResultString
where
    Error: std::fmt::Debug,
{
    fn from(other: Result<String, Error>) -> Self {
        match other {
            Ok(d) => CResultString {
                result: CResultValue::Ok,
                inner: string_to_ptr(d),
            },
            Err(e) => CResultString {
                result: CResultValue::Err,
                inner: string_to_ptr(format!("{e:?}")),
            },
        }
    }
}

impl From<Result<(), Error>> for CResultString
where
    Error: std::fmt::Debug,
{
    fn from(other: Result<(), Error>) -> Self {
        match other {
            Ok(()) => CResultString {
                result: CResultValue::Ok,
                inner: null_mut(),
            },
            Err(e) => CResultString {
                result: CResultValue::Err,
                inner: string_to_ptr(format!("{e:?}")),
            },
        }
    }
}

fn convert_strings_array<T: FromStr>(ptr: *const c_char) -> Result<Vec<T>, Error> {
    let str_array: Vec<String> = serde_json::from_str(&ptr_to_string(ptr))?;
    str_array
        .iter()
        .map(|a| a.parse())
        .collect::<Result<Vec<T>, _>>()
        .map_err(|_| Error::StringToNumberConversion)
}

fn convert_optional_number<T: serde::de::DeserializeOwned>(
    ptr: *const c_char,
) -> Result<Option<T>, Error> {
    Ok(if let Some(num_str) = convert_optional_string(ptr) {
        serde_json::from_str(&num_str)?
    } else {
        None
    })
}

fn convert_optional_encryption(ptr: *const c_char) -> Result<Option<Encryption>, Error> {
    Ok(if let Some(encryption) = convert_optional_string(ptr) {
        serde_json::from_str(&encryption)?
    } else {
        None
    })
}

fn convert_online(online: *const c_char) -> Result<Online, Error> {
    Ok(serde_json::from_str(&ptr_to_string(online))?)
}

fn convert_optional_online(online: *const c_char) -> Result<Option<Online>, Error> {
    Ok(if online.is_null() {
        None
    } else {
        Some(convert_online(online)?)
    })
}

fn convert_optional_string(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        None
    } else {
        Some(ptr_to_string(ptr))
    }
}

fn ptr_to_num<T: FromStr>(ptr: *const c_char) -> Result<T, Error> {
    ptr_to_string(ptr)
        .parse()
        .map_err(|_| Error::StringToNumberConversion)
}

fn ptr_to_string(ptr: *const c_char) -> String {
    unsafe { CStr::from_ptr(ptr).to_string_lossy().into_owned() }
}

fn string_to_ptr(other: String) -> *mut c_char {
    let cstr = match CString::new(other) {
        Ok(cstr) => cstr,
        Err(_) => CString::new(String::from(
            "Error converting string: contains a null-char",
        ))
        .unwrap(),
    };

    cstr.into_raw()
}

pub(crate) fn backup(
    wallet: &COpaqueStruct,
    backup_path: *const c_char,
    password: *const c_char,
) -> Result<(), Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let backup_path = ptr_to_string(backup_path);
    let password = ptr_to_string(password);
    wallet.backup(&backup_path, &password)?;
    Ok(())
}

pub(crate) fn backup_info(wallet: &COpaqueStruct) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let res = wallet.backup_info()?;
    Ok(serde_json::to_string(&res)?)
}

pub(crate) fn burn(
    wallet: &COpaqueStruct,
    online: *const c_char,
    asset_id: *const c_char,
    amount: *const c_char,
    burn_reason: *const c_char,
    fee_rate: *const c_char,
    min_confirmations: *const c_char,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let online = convert_online(online)?;
    let asset_id = ptr_to_string(asset_id);
    let amount = ptr_to_num(amount)?;
    let burn_reason = convert_optional_string(burn_reason);
    let fee_rate = ptr_to_num(fee_rate)?;
    let min_confirmations = ptr_to_num(min_confirmations)?;
    let res = wallet.burn(
        online,
        asset_id,
        amount,
        burn_reason,
        fee_rate,
        min_confirmations,
    )?;
    Ok(serde_json::to_string(&res)?)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn burn_begin(
    wallet: &COpaqueStruct,
    online: *const c_char,
    asset_id: *const c_char,
    amount: *const c_char,
    burn_reason: *const c_char,
    fee_rate: *const c_char,
    min_confirmations: *const c_char,
    dry_run: bool,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let online = convert_online(online)?;
    let asset_id = ptr_to_string(asset_id);
    let amount = ptr_to_num(amount)?;
    let burn_reason = convert_optional_string(burn_reason);
    let fee_rate = ptr_to_num(fee_rate)?;
    let min_confirmations = ptr_to_num(min_confirmations)?;
    let res = wallet.burn_begin(
        online,
        asset_id,
        amount,
        burn_reason,
        fee_rate,
        min_confirmations,
        dry_run,
    )?;
    Ok(serde_json::to_string(&res)?)
}

pub(crate) fn burn_end(
    wallet: &COpaqueStruct,
    online: *const c_char,
    signed_psbt: *const c_char,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let online = convert_online(online)?;
    let signed_psbt = ptr_to_string(signed_psbt);
    let res = wallet.burn_end(online, signed_psbt)?;
    Ok(serde_json::to_string(&res)?)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn blind_receive(
    wallet: &COpaqueStruct,
    online: *const c_char,
    asset_id: *const c_char,
    assignment: *const c_char,
    receive_amount_policy: *const c_char,
    expiration_timestamp: *const c_char,
    transport_endpoints: *const c_char,
    min_confirmations: *const c_char,
    encryption: *const c_char,
    quota: *const c_char,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let online = convert_optional_online(online)?;
    let transport_endpoints: Vec<String> =
        serde_json::from_str(&ptr_to_string(transport_endpoints))?;
    let asset_id = convert_optional_string(asset_id);
    let assignment: Assignment = serde_json::from_str(&ptr_to_string(assignment))?;
    let receive_amount_policy: ReceiveAmountPolicy =
        serde_json::from_str(&ptr_to_string(receive_amount_policy))?;
    let expiration_timestamp = ptr_to_num(expiration_timestamp)?;
    let min_confirmations = ptr_to_num(min_confirmations)?;
    let encryption = convert_optional_encryption(encryption)?;
    let quota = convert_optional_number(quota)?;
    let res = wallet.blind_receive(
        online,
        asset_id,
        assignment,
        receive_amount_policy,
        expiration_timestamp,
        transport_endpoints,
        min_confirmations,
        encryption,
        quota,
    )?;
    Ok(serde_json::to_string(&res)?)
}

pub(crate) fn check_indexer_url(
    indexer_url: *const c_char,
    bitcoind_auth: *const c_char,
    bitcoin_network: *const c_char,
) -> Result<String, Error> {
    let indexer_url = ptr_to_string(indexer_url);
    let bitcoind_auth: Option<BitcoindAuth> = match convert_optional_string(bitcoind_auth) {
        Some(json) => Some(serde_json::from_str(&json)?),
        None => None,
    };
    let bitcoin_network = BitcoinNetwork::from_str(&ptr_to_string(bitcoin_network))?;
    let res =
        rgb_lib::wallet::check_indexer_url(&indexer_url, bitcoind_auth.as_ref(), bitcoin_network)?;
    Ok(serde_json::to_string(&res)?)
}

pub(crate) fn create_utxos(
    wallet: &COpaqueStruct,
    online: *const c_char,
    up_to: bool,
    num: *const c_char,
    size: *const c_char,
    fee_rate: *const c_char,
    skip_sync: bool,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let online = convert_online(online)?;
    let num = convert_optional_number(num)?;
    let size = convert_optional_number(size)?;
    let fee_rate = ptr_to_num(fee_rate)?;
    let res = wallet.create_utxos(online, up_to, num, size, fee_rate, skip_sync)?;
    Ok(serde_json::to_string(&res)?)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn create_utxos_begin(
    wallet: &COpaqueStruct,
    online: *const c_char,
    up_to: bool,
    num: *const c_char,
    size: *const c_char,
    fee_rate: *const c_char,
    skip_sync: bool,
    dry_run: bool,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let online = convert_online(online)?;
    let num = convert_optional_number(num)?;
    let size = convert_optional_number(size)?;
    let fee_rate = ptr_to_num(fee_rate)?;
    let res = wallet.create_utxos_begin(online, up_to, num, size, fee_rate, skip_sync, dry_run)?;
    Ok(res)
}

pub(crate) fn create_utxos_end(
    wallet: &COpaqueStruct,
    online: *const c_char,
    signed_psbt: *const c_char,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let online = convert_online(online)?;
    let signed_psbt = ptr_to_string(signed_psbt);
    let res = wallet.create_utxos_end(online, signed_psbt)?;
    Ok(serde_json::to_string(&res)?)
}

pub(crate) fn delete_transfers(
    wallet: &COpaqueStruct,
    batch_transfer_idx: *const c_char,
    no_asset_only: bool,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let batch_transfer_idx = convert_optional_number(batch_transfer_idx)?;
    let res = wallet.delete_transfers(batch_transfer_idx, no_asset_only)?;
    Ok(serde_json::to_string(&res)?)
}

pub(crate) fn drain_to_begin(
    wallet: &COpaqueStruct,
    online: *const c_char,
    address: *const c_char,
    fee_rate: *const c_char,
    dry_run: bool,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let online = convert_online(online)?;
    let address = ptr_to_string(address);
    let fee_rate = ptr_to_num(fee_rate)?;
    let res = wallet.drain_to_begin(online, address, fee_rate, dry_run)?;
    Ok(res)
}

pub(crate) fn drain_to_end(
    wallet: &COpaqueStruct,
    online: *const c_char,
    signed_psbt: *const c_char,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let online = convert_online(online)?;
    let signed_psbt = ptr_to_string(signed_psbt);
    let res = wallet.drain_to_end(online, signed_psbt)?;
    Ok(res)
}

pub(crate) fn export_contract(
    wallet: &COpaqueStruct,
    asset_id: *const c_char,
    destination_dir: *const c_char,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let asset_id = ptr_to_string(asset_id);
    let destination_dir = ptr_to_string(destination_dir);
    Ok(wallet.export_contract(asset_id, destination_dir)?)
}

pub(crate) fn fail_transfers(
    wallet: &COpaqueStruct,
    online: *const c_char,
    batch_transfer_idx: *const c_char,
    no_asset_only: bool,
    skip_sync: bool,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let online = convert_online(online)?;
    let batch_transfer_idx = convert_optional_number(batch_transfer_idx)?;
    let res = wallet.fail_transfers(online, batch_transfer_idx, no_asset_only, skip_sync)?;
    Ok(serde_json::to_string(&res)?)
}

pub(crate) fn finalize_psbt(
    wallet: &COpaqueStruct,
    signed_psbt: *const c_char,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let signed_psbt = ptr_to_string(signed_psbt);
    Ok(wallet.finalize_psbt(signed_psbt, None)?)
}

pub(crate) fn generate_keys(
    bitcoin_network: *const c_char,
    witness_version: *const c_char,
) -> Result<String, Error> {
    let bitcoin_network = BitcoinNetwork::from_str(&ptr_to_string(bitcoin_network))?;
    let witness_version = WitnessVersion::from_str(&ptr_to_string(witness_version))?;
    let res = rgb_lib::keys::generate_keys(bitcoin_network, witness_version);
    Ok(serde_json::to_string(&res)?)
}

pub(crate) fn get_address(wallet: &COpaqueStruct) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    Ok(wallet.get_address()?)
}

pub(crate) fn get_asset_balance(
    wallet: &COpaqueStruct,
    asset_id: *const c_char,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let asset_id = ptr_to_string(asset_id);
    let res = wallet.get_asset_balance(asset_id)?;
    Ok(serde_json::to_string(&res)?)
}

pub(crate) fn get_asset_metadata(
    wallet: &COpaqueStruct,
    asset_id: *const c_char,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let asset_id = ptr_to_string(asset_id);
    let res = wallet.get_asset_metadata(asset_id)?;
    Ok(serde_json::to_string(&res)?)
}

pub(crate) fn get_btc_balance(
    wallet: &COpaqueStruct,
    online: *const c_char,
    skip_sync: bool,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let online = convert_optional_online(online)?;
    let res = wallet.get_btc_balance(online, skip_sync)?;
    Ok(serde_json::to_string(&res)?)
}

pub(crate) fn get_fee_estimation(
    wallet: &COpaqueStruct,
    online: *const c_char,
    blocks: *const c_char,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let online = convert_online(online)?;
    let blocks = ptr_to_num(blocks)?;
    let res = wallet.get_fee_estimation(online, blocks)?;
    Ok(serde_json::to_string(&res)?)
}

pub(crate) fn get_received_mint(
    wallet: &COpaqueStruct,
    recipient_id: *const c_char,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let recipient_id = ptr_to_string(recipient_id);
    let res = wallet.get_received_mint(recipient_id)?;
    Ok(serde_json::to_string(&res)?)
}

pub(crate) fn go_online(
    wallet: &COpaqueStruct,
    online_options: *const c_char,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let online_options: OnlineOptions = serde_json::from_str(&ptr_to_string(online_options))?;
    let res = wallet.go_online(online_options)?;
    Ok(serde_json::to_string(&res)?)
}

pub(crate) fn import_contract(
    wallet: &COpaqueStruct,
    contract_path: *const c_char,
    media_file_paths: *const c_char,
) -> Result<(), Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let contract_path = ptr_to_string(contract_path);
    let media_file_paths: Vec<String> = serde_json::from_str(&ptr_to_string(media_file_paths))?;
    wallet.import_contract(contract_path, media_file_paths)?;
    Ok(())
}

pub(crate) fn inflate(
    wallet: &COpaqueStruct,
    online: *const c_char,
    asset_id: *const c_char,
    inflation_amounts: *const c_char,
    fee_rate: *const c_char,
    min_confirmations: *const c_char,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let online = convert_online(online)?;
    let asset_id = ptr_to_string(asset_id);
    let inflation_amounts = convert_strings_array(inflation_amounts)?;
    let fee_rate = ptr_to_num(fee_rate)?;
    let min_confirmations = ptr_to_num(min_confirmations)?;
    let res = wallet.inflate(
        online,
        asset_id,
        inflation_amounts,
        fee_rate,
        min_confirmations,
    )?;
    Ok(serde_json::to_string(&res)?)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn inflate_begin(
    wallet: &COpaqueStruct,
    online: *const c_char,
    asset_id: *const c_char,
    inflation_amounts: *const c_char,
    fee_rate: *const c_char,
    min_confirmations: *const c_char,
    dry_run: bool,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let online = convert_online(online)?;
    let asset_id = ptr_to_string(asset_id);
    let inflation_amounts = convert_strings_array(inflation_amounts)?;
    let fee_rate = ptr_to_num(fee_rate)?;
    let min_confirmations = ptr_to_num(min_confirmations)?;
    let res = wallet.inflate_begin(
        online,
        asset_id,
        inflation_amounts,
        fee_rate,
        min_confirmations,
        dry_run,
    )?;
    Ok(serde_json::to_string(&res)?)
}

pub(crate) fn inflate_end(
    wallet: &COpaqueStruct,
    online: *const c_char,
    signed_psbt: *const c_char,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let online = convert_online(online)?;
    let signed_psbt = ptr_to_string(signed_psbt);
    let res = wallet.inflate_end(online, signed_psbt)?;
    Ok(serde_json::to_string(&res)?)
}

pub(crate) fn inspect_consignment(
    consignment_path: *const c_char,
    bundle_filter: *const c_char,
) -> Result<String, Error> {
    let consignment_path = ptr_to_string(consignment_path);
    let bundle_filter: BundleFilter = serde_json::from_str(&ptr_to_string(bundle_filter))?;
    let res = rgb_lib::no_wallet::inspect_consignment(consignment_path, bundle_filter)?;
    Ok(serde_json::to_string(&res)?)
}

pub(crate) fn inspect_fascia(
    psbt: *const c_char,
    fascia_path: *const c_char,
    entropy: *const c_char,
    max_fascia_size: *const c_char,
    max_bundles: *const c_char,
    bitcoin_network: *const c_char,
    asset_schemas: *const c_char,
) -> Result<String, Error> {
    let psbt = ptr_to_string(psbt);
    let fascia_path = ptr_to_string(fascia_path);
    let entropy = convert_optional_number(entropy)?;
    let max_fascia_size = ptr_to_num(max_fascia_size)?;
    let max_bundles = ptr_to_num(max_bundles)?;
    let bitcoin_network = BitcoinNetwork::from_str(&ptr_to_string(bitcoin_network))?;
    let asset_schemas: Option<HashMap<String, AssetSchema>> =
        match convert_optional_string(asset_schemas) {
            Some(json) => Some(serde_json::from_str(&json)?),
            None => None,
        };
    let res = rgb_lib::no_wallet::inspect_fascia(
        psbt,
        fascia_path,
        entropy,
        max_fascia_size,
        max_bundles,
        bitcoin_network,
        asset_schemas,
    )?;
    Ok(serde_json::to_string(&res)?)
}

pub(crate) fn invoice_data(invoice_string: *const c_char) -> Result<String, Error> {
    let invoice_string = ptr_to_string(invoice_string);
    let invoice = rgb_lib::wallet::Invoice::new(invoice_string)?;
    Ok(serde_json::to_string(&invoice.invoice_data())?)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn issue_asset_bfa(
    wallet: &COpaqueStruct,
    ticker: *const c_char,
    name: *const c_char,
    precision: *const c_char,
    mint_rights: *const c_char,
    chain_id: *const c_char,
    contract_address: *const c_char,
    reject_list_address: *const c_char,
    link_right: bool,
    linked_from_contract: *const c_char,
    skip_contract_checks: bool,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let precision = ptr_to_num(precision)?;
    let mint_rights = ptr_to_num(mint_rights)?;
    let chain_id = ptr_to_num(chain_id)?;
    let reject_list_address = convert_optional_string(reject_list_address);
    let linked_from_contract = convert_optional_string(linked_from_contract);
    let res = wallet.issue_asset_bfa(
        convert_optional_string(ticker),
        ptr_to_string(name),
        precision,
        mint_rights,
        chain_id,
        ptr_to_string(contract_address),
        reject_list_address,
        link_right,
        linked_from_contract,
        skip_contract_checks,
    )?;
    Ok(serde_json::to_string(&res)?)
}

pub(crate) fn issue_asset_cfa(
    wallet: &COpaqueStruct,
    name: *const c_char,
    details: *const c_char,
    precision: *const c_char,
    amounts: *const c_char,
    file_path: *const c_char,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let precision = ptr_to_num(precision)?;
    let amounts = convert_strings_array(amounts)?;
    let details = convert_optional_string(details);
    let file_path = convert_optional_string(file_path);
    let res =
        wallet.issue_asset_cfa(ptr_to_string(name), details, precision, amounts, file_path)?;
    Ok(serde_json::to_string(&res)?)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn issue_asset_ifa(
    wallet: &COpaqueStruct,
    ticker: *const c_char,
    name: *const c_char,
    precision: *const c_char,
    amounts: *const c_char,
    inflation_amounts: *const c_char,
    reject_list_url: *const c_char,
    link_right: bool,
    linked_from_contract: *const c_char,
    skip_contract_checks: bool,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let precision = ptr_to_num(precision)?;
    let amounts = convert_strings_array(amounts)?;
    let inflation_amounts = convert_strings_array(inflation_amounts)?;
    let reject_list_url = convert_optional_string(reject_list_url);
    let linked_from_contract = convert_optional_string(linked_from_contract);
    let res = wallet.issue_asset_ifa(
        convert_optional_string(ticker),
        ptr_to_string(name),
        precision,
        amounts,
        inflation_amounts,
        reject_list_url,
        link_right,
        linked_from_contract,
        skip_contract_checks,
    )?;
    Ok(serde_json::to_string(&res)?)
}

pub(crate) fn issue_asset_nia(
    wallet: &COpaqueStruct,
    ticker: *const c_char,
    name: *const c_char,
    precision: *const c_char,
    amounts: *const c_char,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let precision = ptr_to_num(precision)?;
    let amounts = convert_strings_array(amounts)?;
    let res = wallet.issue_asset_nia(
        ptr_to_string(ticker),
        ptr_to_string(name),
        precision,
        amounts,
    )?;
    Ok(serde_json::to_string(&res)?)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn issue_asset_uda(
    wallet: &COpaqueStruct,
    ticker: *const c_char,
    name: *const c_char,
    details: *const c_char,
    precision: *const c_char,
    media_file_path: *const c_char,
    attachments_file_paths: *const c_char,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let details = convert_optional_string(details);
    let precision = ptr_to_num(precision)?;
    let media_file_path = convert_optional_string(media_file_path);
    let attachments_file_paths: Vec<String> =
        serde_json::from_str(&ptr_to_string(attachments_file_paths))?;
    let res = wallet.issue_asset_uda(
        ptr_to_string(ticker),
        ptr_to_string(name),
        details,
        precision,
        media_file_path,
        attachments_file_paths,
    )?;
    Ok(serde_json::to_string(&res)?)
}

pub(crate) fn link(
    wallet: &COpaqueStruct,
    online: *const c_char,
    asset_id: *const c_char,
    linked_to_contract: *const c_char,
    fee_rate: *const c_char,
    min_confirmations: *const c_char,
    skip_contract_checks: bool,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let online = convert_online(online)?;
    let asset_id = ptr_to_string(asset_id);
    let linked_to_contract = ptr_to_string(linked_to_contract);
    let fee_rate = ptr_to_num(fee_rate)?;
    let min_confirmations = ptr_to_num(min_confirmations)?;
    let res = wallet.link(
        online,
        asset_id,
        linked_to_contract,
        fee_rate,
        min_confirmations,
        skip_contract_checks,
    )?;
    Ok(serde_json::to_string(&res)?)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn link_begin(
    wallet: &COpaqueStruct,
    online: *const c_char,
    asset_id: *const c_char,
    linked_to_contract: *const c_char,
    fee_rate: *const c_char,
    min_confirmations: *const c_char,
    skip_contract_checks: bool,
    dry_run: bool,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let online = convert_online(online)?;
    let asset_id = ptr_to_string(asset_id);
    let linked_to_contract = ptr_to_string(linked_to_contract);
    let fee_rate = ptr_to_num(fee_rate)?;
    let min_confirmations = ptr_to_num(min_confirmations)?;
    let res = wallet.link_begin(
        online,
        asset_id,
        linked_to_contract,
        fee_rate,
        min_confirmations,
        skip_contract_checks,
        dry_run,
    )?;
    Ok(serde_json::to_string(&res)?)
}

pub(crate) fn link_end(
    wallet: &COpaqueStruct,
    online: *const c_char,
    signed_psbt: *const c_char,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let online = convert_online(online)?;
    let signed_psbt = ptr_to_string(signed_psbt);
    let res = wallet.link_end(online, signed_psbt)?;
    Ok(serde_json::to_string(&res)?)
}

pub(crate) fn list_assets(
    wallet: &COpaqueStruct,
    filter_asset_schemas: *const c_char,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let filter_asset_schemas: Vec<AssetSchema> =
        serde_json::from_str(&ptr_to_string(filter_asset_schemas))?;
    let res = wallet.list_assets(filter_asset_schemas)?;
    Ok(serde_json::to_string(&res)?)
}

pub(crate) fn list_rejected_allocations(
    wallet: &COpaqueStruct,
    online: *const c_char,
    asset_id: *const c_char,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let online = convert_online(online)?;
    let asset_id = ptr_to_string(asset_id);
    let res = wallet.list_rejected_allocations(online, asset_id)?;
    Ok(serde_json::to_string(&res)?)
}

pub(crate) fn list_transactions(
    wallet: &COpaqueStruct,
    online: *const c_char,
    skip_sync: bool,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let online = convert_optional_online(online)?;
    let res = wallet.list_transactions(online, skip_sync)?;
    Ok(serde_json::to_string(&res)?)
}

pub(crate) fn list_transfers(
    wallet: &COpaqueStruct,
    asset_filter: *const c_char,
    scope: *const c_char,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let asset_filter: AssetFilter = serde_json::from_str(&ptr_to_string(asset_filter))?;
    // a NULL scope lists all transfers
    let scope: TransferScope = match convert_optional_string(scope) {
        Some(scope) => serde_json::from_str(&scope)?,
        None => TransferScope::All,
    };
    let res = wallet.list_transfers(asset_filter, scope)?;
    Ok(serde_json::to_string(&res)?)
}

pub(crate) fn list_unspents(
    wallet: &COpaqueStruct,
    online: *const c_char,
    settled_only: bool,
    skip_sync: bool,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let online = convert_optional_online(online)?;
    let res = wallet.list_unspents(online, settled_only, skip_sync)?;
    Ok(serde_json::to_string(&res)?)
}

pub(crate) fn load_wallet(
    data_dir: *const c_char,
    master_fingerprint: *const c_char,
    mnemonic: *const c_char,
) -> Result<Wallet, Error> {
    let data_dir = ptr_to_string(data_dir);
    let master_fingerprint = ptr_to_string(master_fingerprint);
    let mnemonic = convert_optional_string(mnemonic);
    Ok(Wallet::load(&data_dir, &master_fingerprint, mnemonic)?)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn mint_begin(
    wallet: &COpaqueStruct,
    online: *const c_char,
    asset_id: *const c_char,
    recipient: *const c_char,
    before_block: *const c_char,
    fee_rate: *const c_char,
    min_confirmations: *const c_char,
    sender_transport_endpoint: *const c_char,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let online = convert_online(online)?;
    let asset_id = ptr_to_string(asset_id);
    let recipient: Recipient = serde_json::from_str(&ptr_to_string(recipient))?;
    let before_block = ptr_to_num(before_block)?;
    let fee_rate = ptr_to_num(fee_rate)?;
    let min_confirmations = ptr_to_num(min_confirmations)?;
    let sender_transport_endpoint = ptr_to_string(sender_transport_endpoint);
    let res = wallet.mint_begin(
        online,
        asset_id,
        recipient,
        before_block,
        fee_rate,
        min_confirmations,
        sender_transport_endpoint,
    )?;
    Ok(serde_json::to_string(&res)?)
}

pub(crate) fn mint_end(
    wallet: &COpaqueStruct,
    online: *const c_char,
    signed_psbt: *const c_char,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let online = convert_online(online)?;
    let signed_psbt = ptr_to_string(signed_psbt);
    let res = wallet.mint_end(online, signed_psbt)?;
    Ok(serde_json::to_string(&res)?)
}

pub(crate) fn new_wallet(wallet_data: *const c_char, keys: *const c_char) -> Result<Wallet, Error> {
    let wallet_data: WalletData = serde_json::from_str(&ptr_to_string(wallet_data))?;
    let keys: SinglesigKeys = serde_json::from_str(&ptr_to_string(keys))?;
    Ok(Wallet::new(wallet_data, keys)?)
}

pub(crate) fn refresh(
    wallet: &COpaqueStruct,
    online: *const c_char,
    asset_id: *const c_char,
    filter: *const c_char,
    skip_sync: bool,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let online = convert_online(online)?;
    let filter: Vec<RefreshFilter> = serde_json::from_str(&ptr_to_string(filter))?;
    let asset_id = convert_optional_string(asset_id);
    let res = wallet.refresh(online, asset_id, filter, skip_sync)?;
    Ok(serde_json::to_string(&res)?)
}

pub(crate) fn restore_backup(
    backup_path: *const c_char,
    password: *const c_char,
    target_dir: *const c_char,
) -> Result<(), Error> {
    let backup_path = ptr_to_string(backup_path);
    let password = ptr_to_string(password);
    let target_dir = ptr_to_string(target_dir);
    rgb_lib::wallet::restore_backup(&backup_path, &password, &target_dir)?;
    Ok(())
}

pub(crate) fn restore_keys(
    bitcoin_network: *const c_char,
    mnemonic: *const c_char,
    witness_version: *const c_char,
) -> Result<String, Error> {
    let bitcoin_network = BitcoinNetwork::from_str(&ptr_to_string(bitcoin_network))?;
    let mnemonic = ptr_to_string(mnemonic);
    let witness_version = WitnessVersion::from_str(&ptr_to_string(witness_version))?;
    let res = rgb_lib::keys::restore_keys(bitcoin_network, mnemonic, witness_version)?;
    Ok(serde_json::to_string(&res)?)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn send(
    wallet: &COpaqueStruct,
    online: *const c_char,
    recipient_map: *const c_char,
    donation: bool,
    fee_rate: *const c_char,
    min_confirmations: *const c_char,
    expiration_timestamp: *const c_char,
    sender_transport_endpoint: *const c_char,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let online = convert_online(online)?;
    let recipient_map: HashMap<String, Vec<Recipient>> =
        serde_json::from_str(&ptr_to_string(recipient_map))?;
    let fee_rate = ptr_to_num(fee_rate)?;
    let min_confirmations = ptr_to_num(min_confirmations)?;
    let expiration_timestamp = ptr_to_num(expiration_timestamp)?;
    let sender_transport_endpoint = convert_optional_string(sender_transport_endpoint);
    let res = wallet.send(
        online,
        recipient_map,
        donation,
        fee_rate,
        min_confirmations,
        expiration_timestamp,
        sender_transport_endpoint,
    )?;
    Ok(serde_json::to_string(&res)?)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn send_begin(
    wallet: &COpaqueStruct,
    online: *const c_char,
    recipient_map: *const c_char,
    donation: bool,
    fee_rate: *const c_char,
    min_confirmations: *const c_char,
    expiration_timestamp: *const c_char,
    sender_transport_endpoint: *const c_char,
    dry_run: bool,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let online = convert_online(online)?;
    let recipient_map: HashMap<String, Vec<Recipient>> =
        serde_json::from_str(&ptr_to_string(recipient_map))?;
    let fee_rate = ptr_to_num(fee_rate)?;
    let min_confirmations = ptr_to_num(min_confirmations)?;
    let expiration_timestamp = ptr_to_num(expiration_timestamp)?;
    let sender_transport_endpoint = convert_optional_string(sender_transport_endpoint);
    let res = wallet.send_begin(
        online,
        recipient_map,
        donation,
        fee_rate,
        min_confirmations,
        expiration_timestamp,
        sender_transport_endpoint,
        dry_run,
    )?;
    Ok(serde_json::to_string(&res)?)
}

pub(crate) fn send_btc(
    wallet: &COpaqueStruct,
    online: *const c_char,
    address: *const c_char,
    amount: *const c_char,
    fee_rate: *const c_char,
    skip_sync: bool,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let online = convert_online(online)?;
    let address = ptr_to_string(address);
    let amount = ptr_to_num(amount)?;
    let fee_rate = ptr_to_num(fee_rate)?;
    let res = wallet.send_btc(online, address, amount, fee_rate, skip_sync)?;
    Ok(res)
}

pub(crate) fn send_btc_begin(
    wallet: &COpaqueStruct,
    online: *const c_char,
    address: *const c_char,
    amount: *const c_char,
    fee_rate: *const c_char,
    skip_sync: bool,
    dry_run: bool,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let online = convert_online(online)?;
    let address = ptr_to_string(address);
    let amount = ptr_to_num(amount)?;
    let fee_rate = ptr_to_num(fee_rate)?;
    let res = wallet.send_btc_begin(online, address, amount, fee_rate, skip_sync, dry_run)?;
    Ok(res)
}

pub(crate) fn send_btc_end(
    wallet: &COpaqueStruct,
    online: *const c_char,
    signed_psbt: *const c_char,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let online = convert_online(online)?;
    let signed_psbt = ptr_to_string(signed_psbt);
    let res = wallet.send_btc_end(online, signed_psbt)?;
    Ok(res)
}

pub(crate) fn send_end(
    wallet: &COpaqueStruct,
    online: *const c_char,
    signed_psbt: *const c_char,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let online = convert_online(online)?;
    let signed_psbt = ptr_to_string(signed_psbt);
    let res = wallet.send_end(online, signed_psbt)?;
    Ok(serde_json::to_string(&res)?)
}

pub(crate) fn sign_psbt(
    wallet: &COpaqueStruct,
    unsigned_psbt: *const c_char,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let unsigned_psbt = ptr_to_string(unsigned_psbt);
    Ok(wallet.sign_psbt(unsigned_psbt, None)?)
}

pub(crate) fn sync(
    wallet: &COpaqueStruct,
    online: *const c_char,
    options: *const c_char,
) -> Result<(), Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let online = convert_online(online)?;
    let options: SyncOptions = serde_json::from_str(&ptr_to_string(options))?;
    wallet.sync(online, options)?;
    Ok(())
}

pub(crate) fn validate_consignment(
    consignment_path: *const c_char,
    indexer_config: *const c_char,
    evm_rpc_urls: *const c_char,
    min_confirmations: *const c_char,
    options: *const c_char,
) -> Result<String, Error> {
    let consignment_path = ptr_to_string(consignment_path);
    let indexer_config: IndexerConfig = serde_json::from_str(&ptr_to_string(indexer_config))?;
    let evm_rpc_urls: HashMap<u64, String> = serde_json::from_str(&ptr_to_string(evm_rpc_urls))?;
    let min_confirmations = convert_optional_number(min_confirmations)?;
    let options: ValidationOptions = serde_json::from_str(&ptr_to_string(options))?;
    let res = rgb_lib::no_wallet::validate_consignment(
        &consignment_path,
        &indexer_config,
        &evm_rpc_urls,
        min_confirmations,
        &options,
    )?;
    Ok(serde_json::to_string(&res)?)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn witness_receive(
    wallet: &COpaqueStruct,
    online: *const c_char,
    asset_id: *const c_char,
    assignment: *const c_char,
    receive_amount_policy: *const c_char,
    expiration_timestamp: *const c_char,
    transport_endpoints: *const c_char,
    min_confirmations: *const c_char,
    encryption: *const c_char,
    quota: *const c_char,
    address: *const c_char,
) -> Result<String, Error> {
    let wallet = Wallet::from_opaque(wallet)?;
    let online = convert_optional_online(online)?;
    let transport_endpoints: Vec<String> =
        serde_json::from_str(&ptr_to_string(transport_endpoints))?;
    let asset_id = convert_optional_string(asset_id);
    let assignment: Assignment = serde_json::from_str(&ptr_to_string(assignment))?;
    let receive_amount_policy: ReceiveAmountPolicy =
        serde_json::from_str(&ptr_to_string(receive_amount_policy))?;
    let expiration_timestamp = ptr_to_num(expiration_timestamp)?;
    let min_confirmations = ptr_to_num(min_confirmations)?;
    let encryption = convert_optional_encryption(encryption)?;
    let quota = convert_optional_number(quota)?;
    let address = convert_optional_string(address);
    let res = wallet.witness_receive(
        online,
        asset_id,
        assignment,
        receive_amount_policy,
        expiration_timestamp,
        transport_endpoints,
        min_confirmations,
        encryption,
        quota,
        address,
    )?;
    Ok(serde_json::to_string(&res)?)
}
