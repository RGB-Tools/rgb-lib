use super::*;

use crate::wallet::multisig::{Cosigner, MultisigKeys, MultisigWallet};

fn check_wallet(
    party: &impl OfflineSigParty<W = Wallet>,
    network: BitcoinNetwork,
    keychain_vanilla: Option<u8>,
) {
    let keychains: Vec<_> = party.wlt().bdk_wallet().keychains().collect();
    assert_eq!(keychains.len(), 2);
    for (keychain_kind, extended_descriptor) in keychains {
        match keychain_kind {
            KeychainKind::External => match extended_descriptor {
                ExtendedDescriptor::Tr(tr) => {
                    let full_derivation_path = tr
                        .internal_key()
                        .full_derivation_path()
                        .unwrap()
                        .to_string();
                    let coin_type = get_coin_type(&network, true);
                    let account_derivation_children =
                        get_account_derivation_children(WitnessVersion::Taproot, coin_type);
                    let expected_full_derivation_path =
                        get_extended_derivation_path(account_derivation_children, KEYCHAIN_RGB);
                    assert_eq!(
                        full_derivation_path,
                        expected_full_derivation_path.to_string()
                    );
                }
                _ => panic!("wrong descriptor type"),
            },
            KeychainKind::Internal => match extended_descriptor {
                ExtendedDescriptor::Tr(tr) => {
                    let full_derivation_path = tr
                        .internal_key()
                        .full_derivation_path()
                        .unwrap()
                        .to_string();
                    let coin_type = get_coin_type(&network, false);
                    let account_derivation_children =
                        get_account_derivation_children(WitnessVersion::Taproot, coin_type);
                    let keychain_vanilla = keychain_vanilla.unwrap_or(KEYCHAIN_BTC);
                    let expected_full_derivation_path =
                        get_extended_derivation_path(account_derivation_children, keychain_vanilla);
                    assert_eq!(
                        full_derivation_path,
                        expected_full_derivation_path.to_string()
                    );
                }
                _ => panic!("wrong descriptor type"),
            },
        }
    }
    assert_eq!(party.get_wallet_data().bitcoin_network, network);
}

#[test]
#[parallel]
fn success() {
    let data_dir = PrivateDataDir::new();

    // with private keys
    let party = offline_party!(data_dir.wallet(true, None));
    let bak_info_after = party.db_backup_info_opt();
    assert!(bak_info_after.is_none());

    // without private keys
    let party = offline_party!(data_dir.wallet(false, None));
    check_wallet(&party, BitcoinNetwork::Regtest, None);

    // with custom vanilla keychain
    let bitcoin_network = BitcoinNetwork::Regtest;
    let keys = generate_keys(bitcoin_network, WitnessVersion::Taproot);
    let vanilla_keychain = Some(u8::MAX);
    let party = offline_party!(
        Wallet::new(
            WalletData {
                data_dir: data_dir.string(),
                bitcoin_network,
                database_type: DatabaseType::Sqlite,
                max_allocations_per_utxo: MAX_ALLOCATIONS_PER_UTXO,
                supported_schemas: AssetSchema::VALUES.to_vec(),
                allow_reckless_schemas: false,
                address_reuse_vanilla: false,
                address_reuse_colored_auto: false,
            },
            SinglesigKeys::from_keys(&keys, vanilla_keychain),
        )
        .unwrap()
    );
    check_wallet(&party, bitcoin_network, vanilla_keychain);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn signet_success() {
    let data_dir = PrivateDataDir::new();

    let bitcoin_network = BitcoinNetwork::Signet;
    let mut party = offline_party!(data_dir.wallet_with_net(true, None, bitcoin_network));
    check_wallet(&party, bitcoin_network, None);
    let indexer_url = "ssl://electrum.iriswallet.com:50033";
    party.go_online(false, Some(indexer_url));
    assert!(!party.wallet.watch_only());
    assert_eq!(party.get_wallet_data().bitcoin_network, bitcoin_network);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn testnet_success() {
    let data_dir = PrivateDataDir::new();

    let bitcoin_network = BitcoinNetwork::Testnet;
    let mut party = offline_party!(data_dir.wallet_with_net(true, None, bitcoin_network));
    check_wallet(&party, bitcoin_network, None);
    let indexer_url = "ssl://electrum.iriswallet.com:50013";
    party.go_online(false, Some(indexer_url));
    assert!(!party.wallet.watch_only());
    assert_eq!(party.get_wallet_data().bitcoin_network, bitcoin_network);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn testnet4_success() {
    let data_dir = PrivateDataDir::new();

    let bitcoin_network = BitcoinNetwork::Testnet4;
    let mut party = offline_party!(data_dir.wallet_with_net(true, None, bitcoin_network));
    check_wallet(&party, bitcoin_network, None);
    let indexer_url = "ssl://electrum.iriswallet.com:50053";
    party.go_online(false, Some(indexer_url));
    assert!(!party.wallet.watch_only());
    assert_eq!(party.get_wallet_data().bitcoin_network, bitcoin_network);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn mainnet_success_electrum() {
    let data_dir = PrivateDataDir::new();

    let bitcoin_network = BitcoinNetwork::Mainnet;
    let keys = generate_keys(bitcoin_network, WitnessVersion::Taproot);
    let mut party = offline_party!(
        Wallet::new(
            WalletData {
                data_dir: data_dir.string(),
                bitcoin_network,
                database_type: DatabaseType::Sqlite,
                max_allocations_per_utxo: MAX_ALLOCATIONS_PER_UTXO,
                // IFA not supported on mainnet
                supported_schemas: vec![AssetSchema::Cfa, AssetSchema::Nia, AssetSchema::Uda],
                allow_reckless_schemas: false,
                address_reuse_vanilla: false,
                address_reuse_colored_auto: false,
            },
            SinglesigKeys::from_keys(&keys, None),
        )
        .unwrap()
    );

    check_wallet(&party, bitcoin_network, None);
    let indexer_url = "ssl://electrum.iriswallet.com:50003";
    party.go_online(false, Some(indexer_url));
    assert!(!party.wallet.watch_only());
    assert_eq!(party.get_wallet_data().bitcoin_network, bitcoin_network);
}

#[cfg(feature = "esplora")]
#[test]
#[ignore = "frequently fails due to timeout"]
#[parallel]
fn mainnet_success_esplora() {
    let data_dir = PrivateDataDir::new();

    let bitcoin_network = BitcoinNetwork::Mainnet;
    let keys = generate_keys(bitcoin_network, WitnessVersion::Taproot);
    let mut party = offline_party!(
        Wallet::new(
            WalletData {
                data_dir: data_dir.string(),
                bitcoin_network,
                database_type: DatabaseType::Sqlite,
                max_allocations_per_utxo: MAX_ALLOCATIONS_PER_UTXO,
                // IFA not supported on mainnet
                supported_schemas: vec![AssetSchema::Cfa, AssetSchema::Nia, AssetSchema::Uda],
                allow_reckless_schemas: false,
                address_reuse_vanilla: false,
                address_reuse_colored_auto: false,
            },
            SinglesigKeys::from_keys(&keys, None),
        )
        .unwrap()
    );

    check_wallet(&party, bitcoin_network, None);
    let indexer_url = "https://blockstream.info/api";
    party.go_online(false, Some(indexer_url));
    assert!(!party.wallet.watch_only());
    assert_eq!(party.get_wallet_data().bitcoin_network, bitcoin_network);
}

#[test]
#[parallel]
fn fail() {
    let data_dir = PrivateDataDir::new();
    let wallet = data_dir.wallet(true, None);
    let wallet_data = wallet.get_wallet_data();
    let keys = wallet.get_keys();

    // inexistent data dir
    let mut wallet_data_bad = wallet_data.clone();
    wallet_data_bad.data_dir = s!("");
    let result = Wallet::new(wallet_data_bad, keys.clone());
    assert!(matches!(result, Err(Error::InexistentDataDir)));

    // 0 max allocations per UTXO
    let mut wallet_data_bad = wallet_data.clone();
    wallet_data_bad.max_allocations_per_utxo = 0;
    let result = Wallet::new(wallet_data_bad, keys.clone());
    assert!(matches!(result, Err(Error::NoMaxAllocationsPerUtxo)));

    // pubkey too short
    let mut keys_bad = keys.clone();
    keys_bad.account_xpub_colored = s!("");
    let result = Wallet::new(wallet_data.clone(), keys_bad);
    assert!(matches!(result, Err(Error::InvalidPubkey { details: _ })));

    // bad byte in pubkey
    let mut keys_bad = keys.clone();
    keys_bad.account_xpub_colored = s!("l1iI0");
    let result = Wallet::new(wallet_data.clone(), keys_bad);
    assert!(matches!(result, Err(Error::InvalidPubkey { details: _ })));

    drop(wallet);

    // bad mnemonic word count
    let mut keys_bad = keys.clone();
    keys_bad.mnemonic = Some(s!(""));
    let result = Wallet::new(wallet_data.clone(), keys_bad);
    assert!(matches!(result, Err(Error::InvalidMnemonic { details: _ })));

    // invalid bitcoin keys
    let mut keys_bad = keys.clone();
    let alt_keys = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot);
    keys_bad.account_xpub_colored = alt_keys.xpub;
    let result = Wallet::new(wallet_data.clone(), keys_bad);
    assert!(matches!(result, Err(Error::InvalidBitcoinKeys)));

    // bitcoin network mismatch
    let mut wallet_data_bad = wallet_data.clone();
    wallet_data_bad.bitcoin_network = BitcoinNetwork::Testnet;
    let result = Wallet::new(wallet_data_bad, keys.clone());
    assert!(matches!(result, Err(Error::BitcoinNetworkMismatch)));

    // invalid fingerprint
    let mut keys_bad = keys.clone();
    keys_bad.master_fingerprint = s!("invalid");
    let result = Wallet::new(wallet_data.clone(), keys_bad);
    assert!(matches!(result, Err(Error::InvalidFingerprint)));

    // fingerprint mismatch
    let mut keys_bad = keys.clone();
    keys_bad.master_fingerprint = s!("badbadff");
    let result = Wallet::new(wallet_data.clone(), keys_bad);
    assert!(matches!(result, Err(Error::FingerprintMismatch)));

    // non-writable wallet dir
    let non_writable_path = "non_writable";
    let _ = fs::remove_dir(non_writable_path);
    fs::create_dir(non_writable_path).unwrap();
    // set the permissions to read and execute only (no write permissions)
    let permissions = fs::Permissions::from_mode(0o555);
    fs::set_permissions(non_writable_path, permissions).unwrap();
    // try to setup logger, expecting it to receive a permission denied error
    let result = std::panic::catch_unwind(|| setup_logger(non_writable_path, Some("log")));
    assert!(result.is_ok());
    let res = result.unwrap();
    assert!(res.is_err());
    let err = res.err().unwrap();
    assert!(matches!(err, Error::IO { details: m } if m.starts_with("Permission denied")));
    // remove non writable directory
    fs::remove_dir(non_writable_path).unwrap();
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn re_instantiate_wallet() {
    initialize();

    let amount: u64 = 66;

    // create wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();
    let wallet_data = party.get_wallet_data().clone();
    let keys = party.get_keys();

    // issue
    let asset = party.issue_asset_nia(None);

    // send
    let receive_data = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid = party.send_retry(&recipient_map);
    assert!(!txid.is_empty());
    // take transfers from WaitingCounterparty to Settled
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    mine(false);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));

    // drop wallet
    drop(party);

    // re-instantiate wallet
    let mut wallet = Wallet::new(wallet_data.clone(), keys.clone()).unwrap();
    let online = wallet.go_online(test_go_online_options(None)).unwrap();
    let mut party = party!(wallet, online);

    // check wallet asset
    party.check_test_wallet_data(&asset, None, 1, amount);

    // drop wallet
    drop(party);

    // re-instantiate wallet in watch only mode
    let mut keys_bad = keys.clone();
    keys_bad.mnemonic = None;
    let mut wallet = Wallet::new(wallet_data.clone(), keys_bad).unwrap();
    let _online = wallet.go_online(test_go_online_options(None)).unwrap();
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn watch_only_success() {
    initialize();

    let bitcoin_network = BitcoinNetwork::Regtest;
    let keys = generate_keys(bitcoin_network, WitnessVersion::Taproot);
    let data_dir = get_test_data_dir_string();

    // watch-only wallet
    let mut wallet_watch = Wallet::new(
        WalletData {
            data_dir: data_dir.clone(),
            bitcoin_network,
            database_type: DatabaseType::Sqlite,
            max_allocations_per_utxo: MAX_ALLOCATIONS_PER_UTXO,
            supported_schemas: AssetSchema::VALUES.to_vec(),
            allow_reckless_schemas: false,
            address_reuse_vanilla: false,
            address_reuse_colored_auto: false,
        },
        SinglesigKeys::from_keys_no_mnemonic(&keys, None),
    )
    .unwrap();
    let online_watch = wallet_watch
        .go_online(test_go_online_options(None))
        .unwrap();
    let mut party_watch = party!(wallet_watch, online_watch);

    let address_watch = party_watch.get_address();

    // fund wallet
    fund_wallet(address_watch);
    mine(false);
    let unspents = party_watch.list_unspents_with_sync(false);
    assert_eq!(unspents.len(), 1);

    // create UTXOs
    let unsigned_psbt = party_watch
        .create_utxos_begin_result(false, None, None, FEE_RATE)
        .unwrap();
    // Compare the same derivation index across sequential watch-only and signing opens.
    let next_index = party_watch
        .wallet
        .bdk_wallet()
        .spk_index()
        .last_revealed_index(KeychainKind::Internal)
        .map_or(0, |index| index + 1);
    let address_watch = party_watch
        .wallet
        .bdk_wallet()
        .peek_address(KeychainKind::Internal, next_index)
        .address
        .to_string();
    drop(party_watch);

    // signer wallet
    let mut wallet_sign = Wallet::load(
        &data_dir,
        &keys.master_fingerprint,
        Some(keys.mnemonic.clone()),
    )
    .unwrap();
    assert_eq!(wallet_sign.get_address().unwrap(), address_watch);
    let signed_psbt = wallet_sign.sign_psbt(unsigned_psbt, None).unwrap();
    drop(wallet_sign);

    let mut wallet_watch = Wallet::load(&data_dir, &keys.master_fingerprint, None).unwrap();
    let online_watch = wallet_watch
        .go_online(test_go_online_options(None))
        .unwrap();
    let mut party_watch = party!(wallet_watch, online_watch);
    party_watch
        .wallet
        .create_utxos_end(online_watch, signed_psbt)
        .unwrap();
    let unspents = party_watch.list_unspents_with_sync(false);
    assert_eq!(unspents.len(), UTXO_NUM as usize + 1);
}

#[test]
#[parallel]
fn watch_only_fail() {
    let data_dir = PrivateDataDir::new();

    let bitcoin_network = BitcoinNetwork::Regtest;
    let keys = generate_keys(bitcoin_network, WitnessVersion::Taproot);

    // watch-only wallet invalid fingerprint
    let mut keys_bad = keys.clone();
    keys_bad.master_fingerprint = s!("invalid");
    let result = Wallet::new(
        WalletData {
            data_dir: data_dir.string(),
            bitcoin_network,
            database_type: DatabaseType::Sqlite,
            max_allocations_per_utxo: MAX_ALLOCATIONS_PER_UTXO,
            supported_schemas: AssetSchema::VALUES.to_vec(),
            allow_reckless_schemas: false,
            address_reuse_vanilla: false,
            address_reuse_colored_auto: false,
        },
        SinglesigKeys::from_keys_no_mnemonic(&keys_bad, None),
    );
    assert!(matches!(result, Err(Error::InvalidFingerprint)));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn get_account_xpub_success() {
    // wallet
    let data_dir = PrivateDataDir::new();
    let wallet = data_dir.wallet(true, None);
    let mnemonic = wallet.get_keys().mnemonic.clone().unwrap();

    // get colored account xpub
    let (_, account_xpub, _) = get_account_data(
        &BitcoinNetwork::Regtest,
        &mnemonic,
        true,
        WitnessVersion::Taproot,
    )
    .unwrap();
    assert_eq!(account_xpub.network, NetworkKind::Test,);
    assert_eq!(account_xpub.depth, 3);

    // get vanilla account xpub
    let (_, account_xpub, _) = get_account_data(
        &BitcoinNetwork::Regtest,
        &mnemonic,
        false,
        WitnessVersion::Taproot,
    )
    .unwrap();
    assert_eq!(account_xpub.network, NetworkKind::Test,);
    assert_eq!(account_xpub.depth, 3);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn get_descriptors_success() {
    // wallet
    let data_dir = PrivateDataDir::new();
    let wallet = data_dir.wallet(true, None);

    // get descriptors from keys
    let keys = wallet.get_keys();
    let bitcoin_network = wallet.bitcoin_network();
    let descriptors = keys.build_descriptors(&bitcoin_network).unwrap().0;

    // get descriptors from wallet
    let wlt_descriptors = wallet.get_descriptors();

    // assert descriptors are the same
    assert_eq!(descriptors, wlt_descriptors);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn supported_schemas() {
    initialize();
    let bitcoin_network = BitcoinNetwork::Regtest;

    // wallet (NIA schema supported)
    let keys = generate_keys(bitcoin_network, WitnessVersion::Taproot);
    let mut wallet_nia = Wallet::new(
        WalletData {
            data_dir: get_test_data_dir_string(),
            bitcoin_network,
            database_type: DatabaseType::Sqlite,
            max_allocations_per_utxo: MAX_ALLOCATIONS_PER_UTXO,
            supported_schemas: vec![AssetSchema::Nia],
            allow_reckless_schemas: false,
            address_reuse_vanilla: false,
            address_reuse_colored_auto: false,
        },
        SinglesigKeys::from_keys(&keys, None),
    )
    .unwrap();
    let online_nia = wallet_nia.go_online(test_go_online_options(None)).unwrap();
    let mut party_nia = party!(wallet_nia, online_nia);
    fund_wallet(party_nia.get_address());
    party_nia.create_utxos_default();

    // issue a NIA asset, should work
    let asset_nia = party_nia.issue_asset_nia(Some(&[AMOUNT]));

    // issue a different schema asset, should fail
    for schema in AssetSchema::iter().filter(|s| *s != AssetSchema::Nia) {
        let result = party_nia.issue_asset_of_schema_result(schema);
        assert_matches!(result, Err(Error::UnsupportedSchema { asset_schema }) if asset_schema == schema);
    }

    // recipient wallet (UDA schema supported)
    let keys_rcv = generate_keys(bitcoin_network, WitnessVersion::Taproot);
    let mut rcv_wallet_uda = Wallet::new(
        WalletData {
            data_dir: get_test_data_dir_string(),
            bitcoin_network,
            database_type: DatabaseType::Sqlite,
            max_allocations_per_utxo: MAX_ALLOCATIONS_PER_UTXO,
            supported_schemas: vec![AssetSchema::Uda],
            allow_reckless_schemas: false,
            address_reuse_vanilla: false,
            address_reuse_colored_auto: false,
        },
        SinglesigKeys::from_keys(&keys_rcv, None),
    )
    .unwrap();
    let rcv_online_uda = rcv_wallet_uda
        .go_online(test_go_online_options(None))
        .unwrap();
    let mut rcv_party_uda = party!(rcv_wallet_uda, rcv_online_uda);
    fund_wallet(rcv_party_uda.get_address());
    rcv_party_uda.create_utxos_default();

    // send asset unsupported by the recipient
    let receive_data = rcv_party_uda.blind_receive();
    let recipient_map = HashMap::from([(
        asset_nia.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(66),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid = party_nia.send_retry(&recipient_map);
    assert!(!txid.is_empty());
    let rcv_transfer = rcv_party_uda.get_test_transfer_recipient(&receive_data.recipient_id);
    let (rcv_transfer_data, _) = rcv_party_uda.get_test_transfer_data(&rcv_transfer);
    assert_eq!(
        rcv_transfer_data.status,
        TransferStatus::WaitingCounterparty
    );

    // refresh the recipient, transfer should fail
    rcv_party_uda.refresh_all();
    let rcv_transfer = rcv_party_uda.get_test_transfer_recipient(&receive_data.recipient_id);
    let (rcv_transfer_data, _) = rcv_party_uda.get_test_transfer_data(&rcv_transfer);
    assert_eq!(rcv_transfer_data.status, TransferStatus::Failed);
    drop(party_nia);

    // wallet (CFA schema supported)
    let mut wallet_cfa = Wallet::new(
        WalletData {
            data_dir: get_test_data_dir_string(),
            bitcoin_network,
            database_type: DatabaseType::Sqlite,
            max_allocations_per_utxo: MAX_ALLOCATIONS_PER_UTXO,
            supported_schemas: vec![AssetSchema::Cfa],
            allow_reckless_schemas: false,
            address_reuse_vanilla: false,
            address_reuse_colored_auto: false,
        },
        SinglesigKeys::from_keys(&keys, None),
    )
    .unwrap();
    let online_cfa = wallet_cfa.go_online(test_go_online_options(None)).unwrap();
    let mut party_cfa = party!(wallet_cfa, online_cfa);

    // send asset unsupported by the sender
    let receive_data = rcv_party_uda.blind_receive();
    let recipient_map = HashMap::from([(
        asset_nia.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(66),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let result = party_cfa.send_result(&recipient_map);
    assert_matches!(result, Err(Error::UnsupportedSchema { asset_schema: _ }));
    drop(party_cfa);

    // wallet (BFA schema supported)
    let mut wallet_bfa = Wallet::new(
        WalletData {
            data_dir: get_test_data_dir_string(),
            bitcoin_network,
            database_type: DatabaseType::Sqlite,
            max_allocations_per_utxo: MAX_ALLOCATIONS_PER_UTXO,
            supported_schemas: vec![AssetSchema::Bfa],
            allow_reckless_schemas: false,
            address_reuse_vanilla: false,
            address_reuse_colored_auto: false,
        },
        SinglesigKeys::from_keys(&keys, None),
    )
    .unwrap();
    let online_bfa = wallet_bfa.go_online(test_go_online_options(None)).unwrap();
    let mut party_bfa = party!(wallet_bfa, online_bfa);

    // send asset unsupported by the sender
    let receive_data = rcv_party_uda.blind_receive();
    let recipient_map = HashMap::from([(
        asset_nia.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(66),
            recipient_id: receive_data.recipient_id.clone(),
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
        }],
    )]);
    let result = party_bfa.send_result(&recipient_map);
    assert_matches!(result, Err(Error::UnsupportedSchema { asset_schema: _ }));
    drop(party_bfa);

    // wallet (no schema supported)
    let result = Wallet::new(
        WalletData {
            data_dir: get_test_data_dir_string(),
            bitcoin_network,
            database_type: DatabaseType::Sqlite,
            max_allocations_per_utxo: MAX_ALLOCATIONS_PER_UTXO,
            supported_schemas: vec![],
            allow_reckless_schemas: false,
            address_reuse_vanilla: false,
            address_reuse_colored_auto: false,
        },
        SinglesigKeys::from_keys(&keys, None),
    );
    assert!(result.is_err());
    if let Err(e) = result {
        assert_matches!(e, Error::NoSupportedSchemas);
    }

    // wallet (mainnet), for each schema
    let bitcoin_network = BitcoinNetwork::Mainnet;
    for schema in AssetSchema::iter() {
        let allowed = match schema {
            AssetSchema::Nia | AssetSchema::Uda | AssetSchema::Cfa => true,
            AssetSchema::Ifa | AssetSchema::Bfa => false,
        };
        let keys_mainnet = generate_keys(bitcoin_network, WitnessVersion::Taproot);
        let result = Wallet::new(
            WalletData {
                data_dir: get_test_data_dir_string(),
                bitcoin_network,
                database_type: DatabaseType::Sqlite,
                max_allocations_per_utxo: MAX_ALLOCATIONS_PER_UTXO,
                supported_schemas: vec![AssetSchema::Nia, schema],
                allow_reckless_schemas: false,
                address_reuse_vanilla: false,
                address_reuse_colored_auto: false,
            },
            SinglesigKeys::from_keys(&keys_mainnet, None),
        );
        if allowed {
            assert!(result.is_ok());
        } else {
            let err = result.err();
            assert_matches!(err, Some(Error::CannotUseSchemaOnMainnet { asset_schema }) if asset_schema == schema);
        }
    }
}

// A mainnet wallet normally cannot support the schemas that aren't allowed on mainnet, but it can
// be created anyway by opting into reckless schemas. The opt-in is part of the wallet settings, so
// it's recorded in the manifest and keeps applying when the wallet is loaded back.
#[test]
#[parallel]
fn allow_reckless_schemas_success() {
    let data_dir = PrivateDataDir::new();
    let data_dir_str = data_dir.string();

    let reckless_schemas: Vec<_> = AssetSchema::iter()
        .filter(|s| !s.allowed_on_mainnet())
        .collect();
    assert!(!reckless_schemas.is_empty());

    let bitcoin_network = BitcoinNetwork::Mainnet;
    let keys = generate_keys(bitcoin_network, WitnessVersion::Taproot);
    let mut wallet_data = WalletData {
        data_dir: data_dir_str.clone(),
        bitcoin_network,
        database_type: DatabaseType::Sqlite,
        max_allocations_per_utxo: MAX_ALLOCATIONS_PER_UTXO,
        supported_schemas: reckless_schemas.clone(),
        allow_reckless_schemas: false,
        address_reuse_vanilla: false,
        address_reuse_colored_auto: false,
    };

    // without the opt-in the schemas are refused
    let err = Wallet::new(wallet_data.clone(), SinglesigKeys::from_keys(&keys, None)).err();
    assert_matches!(err, Some(Error::CannotUseSchemaOnMainnet { .. }));

    // with the opt-in the wallet is created and supports them
    wallet_data.allow_reckless_schemas = true;
    let wallet = Wallet::new(wallet_data.clone(), SinglesigKeys::from_keys(&keys, None)).unwrap();
    let created_data = wallet.get_wallet_data();
    assert!(created_data.allow_reckless_schemas);
    assert_eq!(created_data.supported_schemas, reckless_schemas);
    drop(wallet);

    // the opt-in survives a load, which would otherwise hit the check again
    let loaded = Wallet::load(
        &data_dir_str,
        &keys.master_fingerprint,
        Some(keys.mnemonic.clone()),
    )
    .unwrap();
    let loaded_data = loaded.get_wallet_data();
    assert!(loaded_data.allow_reckless_schemas);
    assert_eq!(loaded_data.supported_schemas, reckless_schemas);
    drop(loaded);

    // dropping the opt-in brings the check back, also for an existing wallet
    wallet_data.allow_reckless_schemas = false;
    let err = Wallet::new(wallet_data, SinglesigKeys::from_keys(&keys, None)).err();
    assert_matches!(err, Some(Error::CannotUseSchemaOnMainnet { .. }));
}

// Wallets created before the BDK changeset moved into the rgb-lib DB keep their data in a
// bdk_file_store file. Their revealed-address indices cannot be rebuilt by a rescan, which only
// restores up to the last *used* index, so wallet setup has to import them.
#[cfg(feature = "bdk_file_store_migration")]
#[test]
#[parallel]
fn legacy_bdk_store_is_imported() {
    // a wallet with addresses that have been revealed but never used
    let data_dir = PrivateDataDir::new();
    let mut donor = data_dir.wallet(true, None);
    for _ in 0..5 {
        donor.get_address().unwrap();
    }
    let descriptors = donor.get_descriptors();
    let txn = donor.database().begin_transaction().unwrap();
    let legacy_changeset = txn.get_bdk_changeset().unwrap();
    txn.commit().unwrap();
    let expected = legacy_changeset.indexer.last_revealed.clone();
    assert!(!expected.is_empty());

    // a wallet directory holding only the legacy file store, as an upgraded wallet would have
    let dir = PrivateDataDir::new();
    let mut store =
        Store::<ChangeSet>::create(BDK_DB_NAME.as_bytes(), dir.sub_path(BDK_DB_NAME)).unwrap();
    store.append(&legacy_changeset).unwrap();
    drop(store);

    let database = setup_db(dir.path()).unwrap();
    let bdk_wallet = setup_bdk(
        &database,
        dir.path(),
        descriptors.colored.clone(),
        descriptors.vanilla.clone(),
        BitcoinNetwork::Regtest,
    )
    .unwrap();

    // the revealed indices survived the upgrade
    assert_eq!(
        bdk_wallet
            .spk_index()
            .last_revealed_index(KeychainKind::External),
        donor
            .bdk_wallet()
            .spk_index()
            .last_revealed_index(KeychainKind::External),
    );
    let txn = database.begin_transaction().unwrap();
    let imported = txn.get_bdk_changeset().unwrap();
    txn.commit().unwrap();
    assert_eq!(imported.indexer.last_revealed, expected);

    // the legacy store is gone, so an older rgb-lib cannot pick up the stale copy
    assert!(!dir.sub_path(BDK_DB_NAME).exists());
}

#[test]
#[parallel]
fn constructor_failure_releases_ownership() {
    let data_dir = PrivateDataDir::new();
    let keys = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot);
    let wallet_keys = SinglesigKeys::from_keys(&keys, None);
    let mut wallet_data = data_dir.wallet_data();
    wallet_data.supported_schemas.clear();
    let err = Wallet::new(wallet_data, wallet_keys.clone()).err().unwrap();
    assert_matches!(err, Error::NoSupportedSchemas);
    let wallet = Wallet::new(data_dir.wallet_data(), wallet_keys).unwrap();
    let manifest_path = wallet.get_wallet_dir().join(WALLET_MANIFEST_FILE);
    drop(wallet);

    let manifest = fs::read(&manifest_path).unwrap();
    fs::write(&manifest_path, b"invalid manifest").unwrap();
    assert!(Wallet::load(&data_dir.string(), &keys.master_fingerprint, None).is_err());
    fs::write(&manifest_path, manifest).unwrap();
    let _wallet = Wallet::load(&data_dir.string(), &keys.master_fingerprint, None).unwrap();
}

#[test]
#[parallel]
fn simultaneous_creation_has_one_owner() {
    let data_dir = PrivateDataDir::new();
    let keys = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot);
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        let open = || {
            let result = Wallet::new(
                data_dir.wallet_data(),
                SinglesigKeys::from_keys(&keys, None),
            );
            // Hold the winner until both opens finish.
            barrier.wait();
            result
        };
        let first = scope.spawn(open);
        let second = scope.spawn(open);
        let results = [first.join().unwrap(), second.join().unwrap()];
        assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
        let error = results.into_iter().find_map(Result::err).unwrap();
        assert_matches!(error, Error::WalletAlreadyOpen { .. });
    });
    let _wallet = Wallet::new(
        data_dir.wallet_data(),
        SinglesigKeys::from_keys(&keys, None),
    )
    .unwrap();
}

#[test]
#[parallel]
fn existing_lockfile_is_preserved_and_io_errors_propagate() {
    let data_dir = PrivateDataDir::new();
    let keys = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot);
    let wallet_dir = data_dir.sub_path(&keys.master_fingerprint);
    fs::create_dir(&wallet_dir).unwrap();
    let lock_path = wallet_dir.join(WALLET_LOCK_FILE);
    fs::write(&lock_path, b"existing lockfile").unwrap();
    let wallet = Wallet::new(
        data_dir.wallet_data(),
        SinglesigKeys::from_keys(&keys, None),
    )
    .unwrap();
    drop(wallet);
    assert_eq!(fs::read(&lock_path).unwrap(), b"existing lockfile");

    fs::remove_file(&lock_path).unwrap();
    fs::create_dir(&lock_path).unwrap();
    let err = Wallet::load(&data_dir.string(), &keys.master_fingerprint, None)
        .err()
        .unwrap();
    assert_matches!(err, Error::IO { .. });
}

#[test]
#[parallel]
fn multisig_ownership() {
    let data_dir = PrivateDataDir::new();
    let cosigners = (0..2)
        .map(|_| {
            Cosigner::from_keys(
                &generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot),
                None,
            )
        })
        .collect();
    let keys = MultisigKeys::new(cosigners, 2, 2);
    let wallet = MultisigWallet::new(data_dir.wallet_data(), keys.clone()).unwrap();
    let err = MultisigWallet::new(data_dir.wallet_data(), keys.clone())
        .err()
        .unwrap();
    assert_matches!(err, Error::WalletAlreadyOpen { .. });
    drop(wallet);
    let _wallet = MultisigWallet::new(data_dir.wallet_data(), keys).unwrap();
}

#[test]
#[parallel]
fn multisig_zero_allocations_leaves_no_files() {
    let data_dir = PrivateDataDir::new();
    let cosigners = (0..2)
        .map(|_| {
            Cosigner::from_keys(
                &generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot),
                None,
            )
        })
        .collect();
    let keys = MultisigKeys::new(cosigners, 2, 2);
    let mut invalid_data = data_dir.wallet_data();
    invalid_data.max_allocations_per_utxo = 0;
    let error = MultisigWallet::new(invalid_data.clone(), keys.clone())
        .err()
        .unwrap();
    assert_matches!(error, Error::NoMaxAllocationsPerUtxo);
    assert_eq!(fs::read_dir(data_dir.path()).unwrap().count(), 0);

    let _wallet = MultisigWallet::new(data_dir.wallet_data(), keys.clone()).unwrap();
    let error = MultisigWallet::new(invalid_data, keys).err().unwrap();
    assert_matches!(error, Error::NoMaxAllocationsPerUtxo);
}

#[cfg(unix)]
#[test]
#[parallel]
fn wallet_creation_syncs_only_direct_parents() {
    // syncing ancestors would fail where an app can traverse them but cannot read them
    let data_dir = PrivateDataDir::new();
    let locked = data_dir.sub_path("locked");
    let app = locked.join("app");
    fs::create_dir_all(&app).unwrap();
    let mut wallet_data = data_dir.wallet_data();
    wallet_data.data_dir = app.to_string_lossy().into_owned();
    let keys = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot);
    let permissions = fs::metadata(&locked).unwrap().permissions();
    let _guard = RestorePermissions(&locked, permissions);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o311)).unwrap();
    // skip when privileges bypass the permission restriction this test relies on
    if fs::File::open(&locked).is_ok() {
        return;
    }
    let wallet = Wallet::new(wallet_data.clone(), SinglesigKeys::from_keys(&keys, None)).unwrap();
    let multisig = MultisigWallet::new(
        wallet_data,
        MultisigKeys::new(vec![Cosigner::from_keys(&keys, None)], 1, 1),
    )
    .unwrap();
    assert!(wallet.wallet_dir().join(WALLET_MANIFEST_FILE).is_file());
    for wallet_dir in [wallet.wallet_dir(), multisig.wallet_dir()] {
        assert!(wallet_dir.join(ASSETS_DIR).is_dir());
        assert!(wallet_dir.join(MEDIA_DIR).is_dir());
        assert!(wallet_dir.join(TRANSFERS_DIR).is_dir());
    }
    assert!(multisig.wallet_dir().join(HUB_OPS_DIR).is_dir());
}
