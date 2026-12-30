mod utils;

use crate::utils::*;

use std::{
    any::TypeId,
    collections::{HashMap, hash_map::DefaultHasher},
    ffi::{CStr, CString, c_char, c_void},
    hash::{Hash, Hasher},
    ptr::null_mut,
    str::FromStr,
};

use rgb_lib::{
    AssetSchema, Assignment, BitcoinNetwork, Encryption, Error as RgbLibError, ReceiveAmountPolicy,
    keys::WitnessVersion,
    no_wallet::BundleFilter,
    wallet::{
        AssetFilter, BitcoindAuth, IndexerConfig, Online, OnlineOptions, Recipient, RefreshFilter,
        RgbWalletOpsOffline, RgbWalletOpsOnline, SinglesigKeys, SyncOptions, TransferScope,
        ValidationOptions, Wallet, WalletData,
    },
};

#[repr(C)]
pub struct COpaqueStruct {
    ptr: *const c_void,
    ty: u64,
}

#[repr(C)]
pub enum CResultValue {
    Ok,
    Err,
}

#[repr(C)]
pub struct CResult {
    result: CResultValue,
    inner: COpaqueStruct,
}

#[repr(C)]
pub struct CResultString {
    result: CResultValue,
    inner: *mut c_char,
}

#[allow(clippy::not_unsafe_ptr_arg_deref)]
#[unsafe(no_mangle)]
pub extern "C" fn free_string(ptr: *mut c_char) {
    if ptr.is_null() {
        return;
    }
    unsafe {
        let _ = CString::from_raw(ptr);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn free_wallet(obj: COpaqueStruct) {
    unsafe {
        let _ = Box::from_raw(obj.ptr as *mut Wallet);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_backup(
    wallet: &COpaqueStruct,
    backup_path: *const c_char,
    password: *const c_char,
) -> CResult {
    backup(wallet, backup_path, password).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_backup_info(wallet: &COpaqueStruct) -> CResultString {
    backup_info(wallet).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_burn(
    wallet: &COpaqueStruct,
    online: *const c_char,
    asset_id: *const c_char,
    amount: *const c_char,
    burn_reason: *const c_char,
    fee_rate: *const c_char,
    min_confirmations: *const c_char,
) -> CResultString {
    burn(
        wallet,
        online,
        asset_id,
        amount,
        burn_reason,
        fee_rate,
        min_confirmations,
    )
    .into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_burn_begin(
    wallet: &COpaqueStruct,
    online: *const c_char,
    asset_id: *const c_char,
    amount: *const c_char,
    burn_reason: *const c_char,
    fee_rate: *const c_char,
    min_confirmations: *const c_char,
    dry_run: bool,
) -> CResultString {
    burn_begin(
        wallet,
        online,
        asset_id,
        amount,
        burn_reason,
        fee_rate,
        min_confirmations,
        dry_run,
    )
    .into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_burn_end(
    wallet: &COpaqueStruct,
    online: *const c_char,
    signed_psbt: *const c_char,
) -> CResultString {
    burn_end(wallet, online, signed_psbt).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_blind_receive(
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
) -> CResultString {
    blind_receive(
        wallet,
        online,
        asset_id,
        assignment,
        receive_amount_policy,
        expiration_timestamp,
        transport_endpoints,
        min_confirmations,
        encryption,
        quota,
    )
    .into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_check_indexer_url(
    indexer_url: *const c_char,
    bitcoind_auth: *const c_char,
    bitcoin_network: *const c_char,
) -> CResultString {
    check_indexer_url(indexer_url, bitcoind_auth, bitcoin_network).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_create_utxos(
    wallet: &COpaqueStruct,
    online: *const c_char,
    up_to: bool,
    num: *const c_char,
    size: *const c_char,
    fee_rate: *const c_char,
    skip_sync: bool,
) -> CResultString {
    create_utxos(wallet, online, up_to, num, size, fee_rate, skip_sync).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_create_utxos_begin(
    wallet: &COpaqueStruct,
    online: *const c_char,
    up_to: bool,
    num: *const c_char,
    size: *const c_char,
    fee_rate: *const c_char,
    skip_sync: bool,
    dry_run: bool,
) -> CResultString {
    create_utxos_begin(
        wallet, online, up_to, num, size, fee_rate, skip_sync, dry_run,
    )
    .into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_create_utxos_end(
    wallet: &COpaqueStruct,
    online: *const c_char,
    signed_psbt: *const c_char,
) -> CResultString {
    create_utxos_end(wallet, online, signed_psbt).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_delete_transfers(
    wallet: &COpaqueStruct,
    batch_transfer_idx: *const c_char,
    no_asset_only: bool,
) -> CResultString {
    delete_transfers(wallet, batch_transfer_idx, no_asset_only).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_drain_to_begin(
    wallet: &COpaqueStruct,
    online: *const c_char,
    address: *const c_char,
    fee_rate: *const c_char,
    dry_run: bool,
) -> CResultString {
    drain_to_begin(wallet, online, address, fee_rate, dry_run).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_drain_to_end(
    wallet: &COpaqueStruct,
    online: *const c_char,
    signed_psbt: *const c_char,
) -> CResultString {
    drain_to_end(wallet, online, signed_psbt).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_export_contract(
    wallet: &COpaqueStruct,
    asset_id: *const c_char,
    destination_dir: *const c_char,
) -> CResultString {
    export_contract(wallet, asset_id, destination_dir).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_fail_transfers(
    wallet: &COpaqueStruct,
    online: *const c_char,
    batch_transfer_idx: *const c_char,
    no_asset_only: bool,
    skip_sync: bool,
) -> CResultString {
    fail_transfers(wallet, online, batch_transfer_idx, no_asset_only, skip_sync).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_finalize_psbt(
    wallet: &COpaqueStruct,
    signed_psbt: *const c_char,
) -> CResultString {
    finalize_psbt(wallet, signed_psbt).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_generate_keys(
    bitcoin_network: *const c_char,
    witness_version: *const c_char,
) -> CResultString {
    generate_keys(bitcoin_network, witness_version).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_get_address(wallet: &COpaqueStruct) -> CResultString {
    get_address(wallet).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_get_asset_balance(
    wallet: &COpaqueStruct,
    asset_id: *const c_char,
) -> CResultString {
    get_asset_balance(wallet, asset_id).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_get_asset_metadata(
    wallet: &COpaqueStruct,
    asset_id: *const c_char,
) -> CResultString {
    get_asset_metadata(wallet, asset_id).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_get_btc_balance(
    wallet: &COpaqueStruct,
    online: *const c_char,
    skip_sync: bool,
) -> CResultString {
    get_btc_balance(wallet, online, skip_sync).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_get_fee_estimation(
    wallet: &COpaqueStruct,
    online: *const c_char,
    blocks: *const c_char,
) -> CResultString {
    get_fee_estimation(wallet, online, blocks).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_get_received_mint(
    wallet: &COpaqueStruct,
    recipient_id: *const c_char,
) -> CResultString {
    get_received_mint(wallet, recipient_id).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_go_online(
    wallet: &COpaqueStruct,
    online_options: *const c_char,
) -> CResultString {
    go_online(wallet, online_options).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_import_contract(
    wallet: &COpaqueStruct,
    contract_path: *const c_char,
    media_file_paths: *const c_char,
) -> CResult {
    import_contract(wallet, contract_path, media_file_paths).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_inflate(
    wallet: &COpaqueStruct,
    online: *const c_char,
    asset_id: *const c_char,
    inflation_amounts: *const c_char,
    fee_rate: *const c_char,
    min_confirmations: *const c_char,
) -> CResultString {
    inflate(
        wallet,
        online,
        asset_id,
        inflation_amounts,
        fee_rate,
        min_confirmations,
    )
    .into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_inflate_begin(
    wallet: &COpaqueStruct,
    online: *const c_char,
    asset_id: *const c_char,
    inflation_amounts: *const c_char,
    fee_rate: *const c_char,
    min_confirmations: *const c_char,
    dry_run: bool,
) -> CResultString {
    inflate_begin(
        wallet,
        online,
        asset_id,
        inflation_amounts,
        fee_rate,
        min_confirmations,
        dry_run,
    )
    .into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_inflate_end(
    wallet: &COpaqueStruct,
    online: *const c_char,
    signed_psbt: *const c_char,
) -> CResultString {
    inflate_end(wallet, online, signed_psbt).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_inspect_consignment(
    consignment_path: *const c_char,
    bundle_filter: *const c_char,
) -> CResultString {
    inspect_consignment(consignment_path, bundle_filter).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_inspect_fascia(
    psbt: *const c_char,
    fascia_path: *const c_char,
    entropy: *const c_char,
    max_fascia_size: *const c_char,
    max_bundles: *const c_char,
    bitcoin_network: *const c_char,
    asset_schemas: *const c_char,
) -> CResultString {
    inspect_fascia(
        psbt,
        fascia_path,
        entropy,
        max_fascia_size,
        max_bundles,
        bitcoin_network,
        asset_schemas,
    )
    .into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_invoice_data(invoice_string: *const c_char) -> CResultString {
    invoice_data(invoice_string).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_issue_asset_bfa(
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
) -> CResultString {
    issue_asset_bfa(
        wallet,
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
    )
    .into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_issue_asset_cfa(
    wallet: &COpaqueStruct,
    name: *const c_char,
    details: *const c_char,
    precision: *const c_char,
    amounts: *const c_char,
    file_path: *const c_char,
) -> CResultString {
    issue_asset_cfa(wallet, name, details, precision, amounts, file_path).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_issue_asset_ifa(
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
) -> CResultString {
    issue_asset_ifa(
        wallet,
        ticker,
        name,
        precision,
        amounts,
        inflation_amounts,
        reject_list_url,
        link_right,
        linked_from_contract,
        skip_contract_checks,
    )
    .into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_issue_asset_nia(
    wallet: &COpaqueStruct,
    ticker: *const c_char,
    name: *const c_char,
    precision: *const c_char,
    amounts: *const c_char,
) -> CResultString {
    issue_asset_nia(wallet, ticker, name, precision, amounts).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_issue_asset_uda(
    wallet: &COpaqueStruct,
    ticker: *const c_char,
    name: *const c_char,
    details: *const c_char,
    precision: *const c_char,
    media_file_path: *const c_char,
    attachments_file_paths: *const c_char,
) -> CResultString {
    issue_asset_uda(
        wallet,
        ticker,
        name,
        details,
        precision,
        media_file_path,
        attachments_file_paths,
    )
    .into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_link(
    wallet: &COpaqueStruct,
    online: *const c_char,
    asset_id: *const c_char,
    linked_to_contract: *const c_char,
    fee_rate: *const c_char,
    min_confirmations: *const c_char,
    skip_contract_checks: bool,
) -> CResultString {
    link(
        wallet,
        online,
        asset_id,
        linked_to_contract,
        fee_rate,
        min_confirmations,
        skip_contract_checks,
    )
    .into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_link_begin(
    wallet: &COpaqueStruct,
    online: *const c_char,
    asset_id: *const c_char,
    linked_to_contract: *const c_char,
    fee_rate: *const c_char,
    min_confirmations: *const c_char,
    skip_contract_checks: bool,
    dry_run: bool,
) -> CResultString {
    link_begin(
        wallet,
        online,
        asset_id,
        linked_to_contract,
        fee_rate,
        min_confirmations,
        skip_contract_checks,
        dry_run,
    )
    .into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_link_end(
    wallet: &COpaqueStruct,
    online: *const c_char,
    signed_psbt: *const c_char,
) -> CResultString {
    link_end(wallet, online, signed_psbt).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_list_assets(
    wallet: &COpaqueStruct,
    filter_asset_schemas: *const c_char,
) -> CResultString {
    list_assets(wallet, filter_asset_schemas).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_list_rejected_allocations(
    wallet: &COpaqueStruct,
    online: *const c_char,
    asset_id: *const c_char,
) -> CResultString {
    list_rejected_allocations(wallet, online, asset_id).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_list_transactions(
    wallet: &COpaqueStruct,
    online: *const c_char,
    skip_sync: bool,
) -> CResultString {
    list_transactions(wallet, online, skip_sync).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_list_transfers(
    wallet: &COpaqueStruct,
    asset_filter: *const c_char,
    scope: *const c_char,
) -> CResultString {
    list_transfers(wallet, asset_filter, scope).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_list_unspents(
    wallet: &COpaqueStruct,
    online: *const c_char,
    settled_only: bool,
    skip_sync: bool,
) -> CResultString {
    list_unspents(wallet, online, settled_only, skip_sync).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_load_wallet(
    data_dir: *const c_char,
    master_fingerprint: *const c_char,
    mnemonic: *const c_char,
) -> CResult {
    load_wallet(data_dir, master_fingerprint, mnemonic).into()
}

#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn rgblib_mint_begin(
    wallet: &COpaqueStruct,
    online: *const c_char,
    asset_id: *const c_char,
    recipient: *const c_char,
    before_block: *const c_char,
    fee_rate: *const c_char,
    min_confirmations: *const c_char,
    sender_transport_endpoint: *const c_char,
) -> CResultString {
    mint_begin(
        wallet,
        online,
        asset_id,
        recipient,
        before_block,
        fee_rate,
        min_confirmations,
        sender_transport_endpoint,
    )
    .into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_mint_end(
    wallet: &COpaqueStruct,
    online: *const c_char,
    signed_psbt: *const c_char,
) -> CResultString {
    mint_end(wallet, online, signed_psbt).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_new_wallet(wallet_data: *const c_char, keys: *const c_char) -> CResult {
    new_wallet(wallet_data, keys).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_refresh(
    wallet: &COpaqueStruct,
    online: *const c_char,
    asset_id: *const c_char,
    filter: *const c_char,
    skip_sync: bool,
) -> CResultString {
    refresh(wallet, online, asset_id, filter, skip_sync).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_restore_backup(
    backup_path: *const c_char,
    password: *const c_char,
    target_dir: *const c_char,
) -> CResult {
    restore_backup(backup_path, password, target_dir).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_restore_keys(
    bitcoin_network: *const c_char,
    mnemonic: *const c_char,
    witness_version: *const c_char,
) -> CResultString {
    restore_keys(bitcoin_network, mnemonic, witness_version).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_send(
    wallet: &COpaqueStruct,
    online: *const c_char,
    recipient_map: *const c_char,
    donation: bool,
    fee_rate: *const c_char,
    min_confirmations: *const c_char,
    expiration_timestamp: *const c_char,
    sender_transport_endpoint: *const c_char,
) -> CResultString {
    send(
        wallet,
        online,
        recipient_map,
        donation,
        fee_rate,
        min_confirmations,
        expiration_timestamp,
        sender_transport_endpoint,
    )
    .into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_send_begin(
    wallet: &COpaqueStruct,
    online: *const c_char,
    recipient_map: *const c_char,
    donation: bool,
    fee_rate: *const c_char,
    min_confirmations: *const c_char,
    expiration_timestamp: *const c_char,
    sender_transport_endpoint: *const c_char,
    dry_run: bool,
) -> CResultString {
    send_begin(
        wallet,
        online,
        recipient_map,
        donation,
        fee_rate,
        min_confirmations,
        expiration_timestamp,
        sender_transport_endpoint,
        dry_run,
    )
    .into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_send_btc(
    wallet: &COpaqueStruct,
    online: *const c_char,
    address: *const c_char,
    amount: *const c_char,
    fee_rate: *const c_char,
    skip_sync: bool,
) -> CResultString {
    send_btc(wallet, online, address, amount, fee_rate, skip_sync).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_send_btc_begin(
    wallet: &COpaqueStruct,
    online: *const c_char,
    address: *const c_char,
    amount: *const c_char,
    fee_rate: *const c_char,
    skip_sync: bool,
    dry_run: bool,
) -> CResultString {
    send_btc_begin(
        wallet, online, address, amount, fee_rate, skip_sync, dry_run,
    )
    .into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_send_btc_end(
    wallet: &COpaqueStruct,
    online: *const c_char,
    signed_psbt: *const c_char,
) -> CResultString {
    send_btc_end(wallet, online, signed_psbt).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_send_end(
    wallet: &COpaqueStruct,
    online: *const c_char,
    signed_psbt: *const c_char,
) -> CResultString {
    send_end(wallet, online, signed_psbt).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_sign_psbt(
    wallet: &COpaqueStruct,
    unsigned_psbt: *const c_char,
) -> CResultString {
    sign_psbt(wallet, unsigned_psbt).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_sync(
    wallet: &COpaqueStruct,
    online: *const c_char,
    options: *const c_char,
) -> CResultString {
    sync(wallet, online, options).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_validate_consignment(
    consignment_path: *const c_char,
    indexer_config: *const c_char,
    evm_rpc_urls: *const c_char,
    min_confirmations: *const c_char,
    options: *const c_char,
) -> CResultString {
    validate_consignment(
        consignment_path,
        indexer_config,
        evm_rpc_urls,
        min_confirmations,
        options,
    )
    .into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rgblib_witness_receive(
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
) -> CResultString {
    witness_receive(
        wallet,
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
    )
    .into()
}
