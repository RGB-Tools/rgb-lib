use super::*;

use crate::keys::restore_keys;

#[test]
#[parallel]
fn success() {
    let test_data_dir = PrivateDataDir::new();
    let test_data_dir_str = test_data_dir.string();

    let keys = generate_keys(BitcoinNetwork::Signet, WitnessVersion::Taproot);
    let wallet_data = WalletData {
        data_dir: test_data_dir_str.clone(),
        bitcoin_network: BitcoinNetwork::Signet,
        database_type: DatabaseType::Sqlite,
        max_allocations_per_utxo: 1,
        supported_schemas: vec![AssetSchema::Nia, AssetSchema::Cfa],
        allow_reckless_schemas: false,
        address_reuse_vanilla: true,
        address_reuse_colored_auto: true,
    };
    let wallet_keys = SinglesigKeys::from_keys(&keys, Some(2));
    let wallet = Wallet::new(wallet_data.clone(), wallet_keys.clone()).unwrap();
    let wallet_dir = wallet.get_wallet_dir();
    let descriptors = wallet.get_descriptors();
    drop(wallet);

    // load the wallet back with no settings other than where it lives and who it is
    let loaded = Wallet::load(
        &test_data_dir_str,
        &keys.master_fingerprint,
        Some(keys.mnemonic.clone()),
    )
    .unwrap();

    assert_eq!(loaded.get_wallet_dir(), wallet_dir);
    assert_eq!(loaded.get_descriptors(), descriptors);

    let loaded_data = loaded.get_wallet_data();
    assert_eq!(loaded_data.data_dir, wallet_data.data_dir);
    assert_eq!(loaded_data.bitcoin_network, wallet_data.bitcoin_network);
    assert!(matches!(loaded_data.database_type, DatabaseType::Sqlite));
    assert_eq!(
        loaded_data.max_allocations_per_utxo,
        wallet_data.max_allocations_per_utxo
    );
    assert_eq!(loaded_data.supported_schemas, wallet_data.supported_schemas);
    assert_eq!(
        loaded_data.allow_reckless_schemas,
        wallet_data.allow_reckless_schemas
    );
    assert_eq!(
        loaded_data.address_reuse_vanilla,
        wallet_data.address_reuse_vanilla
    );
    assert_eq!(
        loaded_data.address_reuse_colored_auto,
        wallet_data.address_reuse_colored_auto
    );

    let loaded_keys = loaded.get_keys();
    assert_eq!(loaded_keys.account_xpub_vanilla, keys.account_xpub_vanilla);
    assert_eq!(loaded_keys.account_xpub_colored, keys.account_xpub_colored);
    assert_eq!(loaded_keys.master_fingerprint, keys.master_fingerprint);
    assert_eq!(loaded_keys.vanilla_keychain, wallet_keys.vanilla_keychain);
    assert_eq!(loaded_keys.mnemonic, wallet_keys.mnemonic);
    assert_eq!(loaded_keys.witness_version, keys.witness_version);
}

#[test]
#[parallel]
fn watch_only_success() {
    let test_data_dir = PrivateDataDir::new();
    let test_data_dir_str = test_data_dir.string();

    let keys = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::SegWitV0);
    let wallet = Wallet::new(
        get_test_wallet_data(&test_data_dir_str),
        SinglesigKeys::from_keys(&keys, None),
    )
    .unwrap();
    drop(wallet);

    // omitting the mnemonic loads the wallet in watch-only mode
    let loaded = Wallet::load(&test_data_dir_str, &keys.master_fingerprint, None).unwrap();

    let loaded_keys = loaded.get_keys();
    assert!(loaded_keys.mnemonic.is_none());
    assert_eq!(loaded_keys.master_fingerprint, keys.master_fingerprint);
    // the witness version the wallet was created with survives the round-trip, so the loaded
    // wallet doesn't silently fall back to the default and derive a different set of descriptors
    assert_eq!(loaded_keys.witness_version, keys.witness_version);
}

#[test]
#[parallel]
fn new_updates_manifest_success() {
    let test_data_dir = PrivateDataDir::new();
    let test_data_dir_str = test_data_dir.string();

    let keys = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot);
    let wallet_data = WalletData {
        data_dir: test_data_dir_str.clone(),
        bitcoin_network: BitcoinNetwork::Regtest,
        database_type: DatabaseType::Sqlite,
        max_allocations_per_utxo: 1,
        supported_schemas: vec![AssetSchema::Nia],
        allow_reckless_schemas: false,
        address_reuse_vanilla: false,
        address_reuse_colored_auto: false,
    };
    let wallet = Wallet::new(wallet_data.clone(), SinglesigKeys::from_keys(&keys, None)).unwrap();
    drop(wallet);

    let loaded = Wallet::load(&test_data_dir_str, &keys.master_fingerprint, None).unwrap();
    let loaded_data = loaded.get_wallet_data();
    assert_eq!(
        loaded_data.max_allocations_per_utxo,
        wallet_data.max_allocations_per_utxo
    );
    assert_eq!(loaded_data.supported_schemas, wallet_data.supported_schemas);
    drop(loaded);

    // new is the way to change the settings that aren't fixed at creation, so it rewrites the
    // manifest and later loads pick the new values up
    let updated_wallet_data = WalletData {
        max_allocations_per_utxo: 3,
        supported_schemas: vec![AssetSchema::Nia, AssetSchema::Cfa],
        ..wallet_data
    };
    let wallet = Wallet::new(
        updated_wallet_data.clone(),
        SinglesigKeys::from_keys(&keys, None),
    )
    .unwrap();
    drop(wallet);

    let loaded = Wallet::load(&test_data_dir_str, &keys.master_fingerprint, None).unwrap();
    let loaded_data = loaded.get_wallet_data();
    assert_eq!(
        loaded_data.max_allocations_per_utxo,
        updated_wallet_data.max_allocations_per_utxo
    );
    assert_eq!(
        loaded_data.supported_schemas,
        updated_wallet_data.supported_schemas
    );
}

#[test]
#[parallel]
fn watch_only_toggle_success() {
    let test_data_dir = PrivateDataDir::new();
    let test_data_dir_str = test_data_dir.string();

    let keys = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot);
    let wallet = Wallet::new(
        get_test_wallet_data(&test_data_dir_str),
        SinglesigKeys::from_keys(&keys, None),
    )
    .unwrap();
    drop(wallet);

    // the mnemonic is the one setting that is meant to come and go across opens, so it's neither
    // recorded in the manifest nor checked against it.
    let watch_only = Wallet::load(&test_data_dir_str, &keys.master_fingerprint, None).unwrap();
    assert!(watch_only.get_keys().mnemonic.is_none());
    drop(watch_only);

    let signing = Wallet::load(
        &test_data_dir_str,
        &keys.master_fingerprint,
        Some(keys.mnemonic.clone()),
    )
    .unwrap();
    assert_eq!(signing.get_keys().mnemonic, Some(keys.mnemonic.clone()));
    drop(signing);

    // and the same toggle works on a wallet that was only ever opened watch-only
    let keys_2 = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot);
    let wallet = Wallet::new(
        get_test_wallet_data(&test_data_dir_str),
        SinglesigKeys::from_keys_no_mnemonic(&keys_2, None),
    )
    .unwrap();
    drop(wallet);

    let signing = Wallet::load(
        &test_data_dir_str,
        &keys_2.master_fingerprint,
        Some(keys_2.mnemonic.clone()),
    )
    .unwrap();
    assert_eq!(signing.get_keys().mnemonic, Some(keys_2.mnemonic));
}

#[test]
#[parallel]
fn new_immutable_settings_fail() {
    let test_data_dir = PrivateDataDir::new();
    let test_data_dir_str = test_data_dir.string();

    let keys = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot);
    let wallet_data = get_test_wallet_data(&test_data_dir_str);
    let wallet_keys = SinglesigKeys::from_keys(&keys, None);
    let wallet = Wallet::new(wallet_data.clone(), wallet_keys.clone()).unwrap();
    drop(wallet);

    let new_with = |wallet_data: WalletData, keys: SinglesigKeys| -> Error {
        Wallet::new(wallet_data, keys).err().unwrap()
    };

    // same mnemonic, different witness version: derives a different set of descriptors, so it
    // would address a different wallet from the same directory
    let segwit_keys = restore_keys(
        BitcoinNetwork::Regtest,
        keys.mnemonic.clone(),
        WitnessVersion::SegWitV0,
    )
    .unwrap();
    let err = new_with(
        wallet_data.clone(),
        SinglesigKeys::from_keys(&segwit_keys, None),
    );
    assert_matches!(err, Error::WalletSettingMismatch { setting, .. } if setting == "witness_version");

    // the master fingerprint is the directory name and is the same on every network, so nothing
    // else would stop the same directory being reused for a different chain. the network keeps
    // the error BDK's genesis check has always raised for this
    let other_network_wallet_data = WalletData {
        bitcoin_network: BitcoinNetwork::Testnet,
        ..wallet_data.clone()
    };
    let err = new_with(other_network_wallet_data, wallet_keys.clone());
    assert_matches!(err, Error::BitcoinNetworkMismatch);

    // the vanilla keychain index feeds the vanilla descriptor
    let err = new_with(
        wallet_data.clone(),
        SinglesigKeys::from_keys(&keys, Some(2)),
    );
    assert_matches!(err, Error::WalletSettingMismatch { setting, .. } if setting == "vanilla_keychain");

    // address reuse can only be turned on when the wallet is created
    let err = new_with(
        WalletData {
            address_reuse_vanilla: true,
            ..wallet_data.clone()
        },
        wallet_keys.clone(),
    );
    assert_matches!(err, Error::WalletSettingMismatch { setting, .. } if setting == "address_reuse_vanilla");
    let err = new_with(
        WalletData {
            address_reuse_colored_auto: true,
            ..wallet_data.clone()
        },
        wallet_keys.clone(),
    );
    assert_matches!(
        err,
        Error::WalletSettingMismatch { setting, .. } if setting == "address_reuse_colored_auto"
    );

    // a rejected new leaves the recorded settings untouched
    let loaded = Wallet::load(
        &test_data_dir_str,
        &keys.master_fingerprint,
        Some(keys.mnemonic.clone()),
    )
    .unwrap();
    assert_eq!(
        loaded.get_keys().witness_version,
        wallet_keys.witness_version
    );
    // the manifest records the resolved keychain, so a wallet created with None loads back as
    // Some(KEYCHAIN_BTC), the one from the original new() call (same keychain, but explicit)
    assert_eq!(loaded.get_keys().vanilla_keychain, Some(KEYCHAIN_BTC));
    assert_eq!(
        loaded.get_wallet_data().bitcoin_network,
        wallet_data.bitcoin_network
    );
    drop(loaded);

    // but None and Some(KEYCHAIN_BTC) mean the same keychain, so spelling it either way is not a
    // change and must not be rejected
    Wallet::new(
        wallet_data.clone(),
        SinglesigKeys::from_keys(&keys, Some(KEYCHAIN_BTC)),
    )
    .unwrap();
    Wallet::new(wallet_data.clone(), wallet_keys.clone()).unwrap();
}

#[test]
#[parallel]
fn new_address_reuse_fail() {
    let keys = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot);
    let wallet_keys = SinglesigKeys::from_keys(&keys, None);
    let with_setting = |wallet_data: &WalletData, setting: &str, value: bool| -> WalletData {
        let mut wallet_data = wallet_data.clone();
        match setting {
            "address_reuse_vanilla" => wallet_data.address_reuse_vanilla = value,
            "address_reuse_colored_auto" => wallet_data.address_reuse_colored_auto = value,
            _ => unreachable!(),
        }
        wallet_data
    };

    for setting in ["address_reuse_vanilla", "address_reuse_colored_auto"] {
        // a new wallet can turn the setting on, which it's then created with
        let test_data_dir = PrivateDataDir::new();
        let test_data_dir_str = test_data_dir.string();
        let wallet_data = get_test_wallet_data(&test_data_dir_str);
        let reusing_wallet_data = with_setting(&wallet_data, setting, true);
        let wallet = Wallet::new(reusing_wallet_data.clone(), wallet_keys.clone()).unwrap();
        drop(wallet);
        let loaded = Wallet::load(&test_data_dir_str, &keys.master_fingerprint, None).unwrap();
        assert_eq!(
            reuse_settings(&loaded),
            reuse_settings_of(&reusing_wallet_data)
        );
        drop(loaded);

        // it can't turn it off then
        let err = Wallet::new(wallet_data.clone(), wallet_keys.clone())
            .err()
            .unwrap();
        assert_matches!(err, Error::WalletSettingMismatch { setting: s, .. } if s == setting);

        // an existing wallet from before manifest support was created without it, so it can't turn
        // it on, even if it has used no address
        let test_data_dir = PrivateDataDir::new();
        let test_data_dir_str = test_data_dir.string();
        let wallet_data = get_test_wallet_data(&test_data_dir_str);
        let wallet = Wallet::new(wallet_data.clone(), wallet_keys.clone()).unwrap();
        let wallet_dir = wallet.get_wallet_dir();
        drop(wallet);
        fs::remove_file(wallet_dir.join(WALLET_MANIFEST_FILE)).unwrap();
        let err = Wallet::new(
            with_setting(&wallet_data, setting, true),
            wallet_keys.clone(),
        )
        .err()
        .unwrap();
        assert_matches!(err, Error::WalletSettingMismatch { setting: s, .. } if s == setting);
        // it still opens without it, recording it as off
        Wallet::new(wallet_data.clone(), wallet_keys.clone()).unwrap();
        let loaded = Wallet::load(&test_data_dir_str, &keys.master_fingerprint, None).unwrap();
        assert_eq!(reuse_settings(&loaded), (false, false));
    }
}

fn reuse_settings_of(wallet_data: &WalletData) -> (bool, bool) {
    (
        wallet_data.address_reuse_vanilla,
        wallet_data.address_reuse_colored_auto,
    )
}

fn reuse_settings(wallet: &Wallet) -> (bool, bool) {
    reuse_settings_of(&wallet.get_wallet_data())
}

#[test]
#[parallel]
fn new_immutable_settings_watch_only_fail() {
    let test_data_dir = PrivateDataDir::new();
    let test_data_dir_str = test_data_dir.string();

    let keys = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot);
    let wallet = Wallet::new(
        get_test_wallet_data(&test_data_dir_str),
        SinglesigKeys::from_keys(&keys, None),
    )
    .unwrap();
    drop(wallet);

    let other_keys = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot);
    let mut wrong_xpub_keys = SinglesigKeys::from_keys_no_mnemonic(&keys, None);
    wrong_xpub_keys.account_xpub_colored = other_keys.account_xpub_colored.clone();
    let err = Wallet::new(get_test_wallet_data(&test_data_dir_str), wrong_xpub_keys)
        .err()
        .unwrap();
    assert_matches!(err, Error::WalletSettingMismatch { setting, .. } if setting == "account_xpub_colored");
}

#[test]
#[parallel]
fn new_mutable_settings_success() {
    let test_data_dir = PrivateDataDir::new();
    let test_data_dir_str = test_data_dir.string();

    let keys = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot);
    let wallet = Wallet::new(
        get_test_wallet_data(&test_data_dir_str),
        SinglesigKeys::from_keys(&keys, None),
    )
    .unwrap();
    drop(wallet);

    // the guard doesn't get in the way of the settings new is meant to update, nor of the
    // watch-only toggle or moving the wallet directory
    let mut wallet_data = get_test_wallet_data(&test_data_dir_str);
    wallet_data.max_allocations_per_utxo = MAX_ALLOCATIONS_PER_UTXO + 1;
    wallet_data.supported_schemas = vec![AssetSchema::Nia];
    let wallet = Wallet::new(
        wallet_data.clone(),
        SinglesigKeys::from_keys_no_mnemonic(&keys, None),
    )
    .unwrap();
    assert!(wallet.get_keys().mnemonic.is_none());
    drop(wallet);

    let loaded = Wallet::load(&test_data_dir_str, &keys.master_fingerprint, None).unwrap();
    assert_eq!(
        loaded.get_wallet_data().max_allocations_per_utxo,
        wallet_data.max_allocations_per_utxo
    );
    assert_eq!(
        loaded.get_wallet_data().supported_schemas,
        wallet_data.supported_schemas
    );
}

#[test]
#[parallel]
fn restored_backup_success() {
    let test_data_dir = PrivateDataDir::new();
    let test_data_dir_str = test_data_dir.string();

    let keys = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot);
    let wallet = Wallet::new(
        get_test_wallet_data(&test_data_dir_str),
        SinglesigKeys::from_keys(&keys, None),
    )
    .unwrap();
    let descriptors = wallet.get_descriptors();

    let backup_file_path = test_data_dir.sub_path("test_load_backup.rgb-lib_backup");
    let backup_file = backup_file_path.to_str().unwrap();
    wallet.backup(backup_file, PASSWORD).unwrap();
    drop(wallet);

    let target_dir_path = test_data_dir.sub_path("restored");
    let target_dir = target_dir_path.to_str().unwrap();
    restore_backup(backup_file, PASSWORD, target_dir).unwrap();
    assert!(
        target_dir_path
            .join(&keys.master_fingerprint)
            .join(WALLET_LOCK_FILE)
            .exists()
    );

    // the manifest lives in the wallet directory, so it rides along in the backup and the wallet
    // can be loaded from where it was restored, not just from where it was created
    let loaded = Wallet::load(target_dir, &keys.master_fingerprint, Some(keys.mnemonic)).unwrap();
    assert_eq!(loaded.get_descriptors(), descriptors);
    assert_eq!(loaded.get_wallet_data().data_dir, target_dir);
    assert!(loaded.get_wallet_dir().join(WALLET_LOCK_FILE).exists());
}

#[test]
#[parallel]
fn inexistent_data_dir_fail() {
    let err = Wallet::load("/inexistent/data/dir", "deadbeef", None)
        .err()
        .unwrap();
    assert_matches!(err, Error::InexistentDataDir);
}

#[test]
#[parallel]
fn invalid_fingerprint_has_no_write_side_effects() {
    let parent = PrivateDataDir::new();
    let data_dir = parent.sub_path("data");
    fs::create_dir(&data_dir).unwrap();
    // Include existing directories to catch writes before the manifest lookup fails.
    fs::create_dir(data_dir.join("child")).unwrap();
    for fingerprint in [
        "",
        ".",
        "..",
        "child/..",
        "child/",
        "./child",
        "child/other",
    ] {
        let error = Wallet::load(data_dir.to_str().unwrap(), fingerprint, None)
            .err()
            .unwrap();
        assert_matches!(error, Error::InvalidFingerprint);
        assert!(!parent.sub_path(WALLET_LOCK_FILE).exists());
        assert!(!data_dir.join(WALLET_LOCK_FILE).exists());
        assert!(!data_dir.join("child").join(WALLET_LOCK_FILE).exists());
    }
    let absolute_path = fs::canonicalize(parent.path()).unwrap();
    let error = Wallet::load(
        data_dir.to_str().unwrap(),
        absolute_path.to_str().unwrap(),
        None,
    )
    .err()
    .unwrap();
    assert_matches!(error, Error::InvalidFingerprint);
    assert_eq!(fs::read_dir(parent.path()).unwrap().count(), 1);
    assert_eq!(fs::read_dir(&data_dir).unwrap().count(), 1);
    assert_eq!(fs::read_dir(data_dir.join("child")).unwrap().count(), 0);
}

#[test]
#[parallel]
fn inexistent_manifest_fail() {
    let test_data_dir = PrivateDataDir::new();
    let test_data_dir_str = test_data_dir.string();

    let keys = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot);
    let wallet = Wallet::new(
        get_test_wallet_data(&test_data_dir_str),
        SinglesigKeys::from_keys(&keys, None),
    )
    .unwrap();
    let wallet_dir = wallet.get_wallet_dir();
    drop(wallet);

    // a wallet directory from before manifest support looks like one with the manifest removed
    fs::remove_file(wallet_dir.join(WALLET_MANIFEST_FILE)).unwrap();

    let err = Wallet::load(&test_data_dir_str, &keys.master_fingerprint, None)
        .err()
        .unwrap();
    assert_matches!(err, Error::InexistentWalletManifest { .. });

    // calling new once writes the manifest, after which load works
    Wallet::new(
        get_test_wallet_data(&test_data_dir_str),
        SinglesigKeys::from_keys(&keys, None),
    )
    .unwrap();
    Wallet::load(&test_data_dir_str, &keys.master_fingerprint, None).unwrap();
}

#[test]
#[parallel]
fn unsupported_manifest_version_fail() {
    let test_data_dir = PrivateDataDir::new();
    let test_data_dir_str = test_data_dir.string();

    let keys = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot);
    let wallet = Wallet::new(
        get_test_wallet_data(&test_data_dir_str),
        SinglesigKeys::from_keys(&keys, None),
    )
    .unwrap();
    let manifest_path = wallet.get_wallet_dir().join(WALLET_MANIFEST_FILE);
    drop(wallet);

    let mut manifest: Value =
        serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
    manifest["version"] = Value::from(u8::MAX);
    fs::write(&manifest_path, serde_json::to_string(&manifest).unwrap()).unwrap();

    let err = Wallet::load(&test_data_dir_str, &keys.master_fingerprint, None)
        .err()
        .unwrap();
    assert_matches!(
        err,
        Error::UnsupportedWalletManifestVersion { version } if version == u8::MAX.to_string()
    );
}

#[test]
#[parallel]
fn zero_allocations_in_manifest_fail() {
    let data_dir = PrivateDataDir::new();
    let wallet = data_dir.wallet(true, None);
    let keys = wallet.get_keys();
    let manifest_path = wallet.get_wallet_dir().join(WALLET_MANIFEST_FILE);
    drop(wallet);

    let mut manifest: Value =
        serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
    manifest["max_allocations_per_utxo"] = Value::from(0);
    fs::write(manifest_path, serde_json::to_string(&manifest).unwrap()).unwrap();
    let error = Wallet::load(&data_dir.string(), &keys.master_fingerprint, None)
        .err()
        .unwrap();
    assert_matches!(error, Error::NoMaxAllocationsPerUtxo);
}

#[test]
#[parallel]
fn wrong_mnemonic_fail() {
    let test_data_dir = PrivateDataDir::new();
    let test_data_dir_str = test_data_dir.string();

    let keys = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot);
    let wallet = Wallet::new(
        get_test_wallet_data(&test_data_dir_str),
        SinglesigKeys::from_keys(&keys, None),
    )
    .unwrap();
    drop(wallet);

    // a mnemonic that doesn't derive the manifest's xpubs is caught before it can be used
    let other_keys = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot);
    let err = Wallet::load(
        &test_data_dir_str,
        &keys.master_fingerprint,
        Some(other_keys.mnemonic),
    )
    .err()
    .unwrap();
    assert_matches!(err, Error::InvalidBitcoinKeys);
}

#[test]
#[parallel]
fn manifest_fingerprint_mismatch_fail() {
    let test_data_dir = PrivateDataDir::new();
    let test_data_dir_str = test_data_dir.string();

    let keys_1 = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot);
    let wallet_1 = Wallet::new(
        get_test_wallet_data(&test_data_dir_str),
        SinglesigKeys::from_keys(&keys_1, None),
    )
    .unwrap();
    let manifest_1 = wallet_1.get_wallet_dir().join(WALLET_MANIFEST_FILE);

    let keys_2 = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot);
    let wallet_2 = Wallet::new(
        get_test_wallet_data(&test_data_dir_str),
        SinglesigKeys::from_keys(&keys_2, None),
    )
    .unwrap();
    let manifest_2 = wallet_2.get_wallet_dir().join(WALLET_MANIFEST_FILE);

    drop(wallet_1);
    drop(wallet_2);

    // a manifest that doesn't belong to the directory holding it would otherwise have `new` set up
    // a second, unrelated wallet at the fingerprint the manifest names
    fs::copy(manifest_1, &manifest_2).unwrap();

    let err = Wallet::load(&test_data_dir_str, &keys_2.master_fingerprint, None)
        .err()
        .unwrap();
    assert_matches!(err, Error::FingerprintMismatch);
}

// Manifests written before a setting existed don't carry it, so loading one has to fall back to
// the behavior the wallet was created with instead of failing to read the manifest.
#[test]
#[parallel]
fn manifest_without_optional_settings_success() {
    let test_data_dir = PrivateDataDir::new();
    let test_data_dir_str = test_data_dir.string();

    let keys = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot);
    let wallet = Wallet::new(
        get_test_wallet_data(&test_data_dir_str),
        SinglesigKeys::from_keys(&keys, None),
    )
    .unwrap();
    let manifest_path = wallet.get_wallet_dir().join(WALLET_MANIFEST_FILE);
    drop(wallet);

    let mut manifest: Value =
        serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
    assert!(
        manifest
            .as_object_mut()
            .unwrap()
            .remove("allow_reckless_schemas")
            .is_some()
    );
    fs::write(&manifest_path, serde_json::to_string(&manifest).unwrap()).unwrap();

    let loaded = Wallet::load(&test_data_dir_str, &keys.master_fingerprint, None).unwrap();
    assert!(!loaded.get_wallet_data().allow_reckless_schemas);
}

#[test]
#[parallel]
fn exclusive_ownership_and_role_switches() {
    let data_dir = PrivateDataDir::new();
    let mut wallet = data_dir.wallet(true, None);
    let wallet_data = wallet.get_wallet_data();
    let keys = wallet.get_keys();
    let wallet_dir = wallet.get_wallet_dir();
    let first_address = wallet.get_address().unwrap();
    let manifest = fs::read(wallet_dir.join(WALLET_MANIFEST_FILE)).unwrap();

    for private_keys in [false, true] {
        let mut requested_keys = keys.clone();
        if !private_keys {
            requested_keys.mnemonic = None;
        }
        let mut requested_data = wallet_data.clone();
        requested_data.max_allocations_per_utxo += 1;
        let err = Wallet::new(requested_data, requested_keys).err().unwrap();
        assert_matches!(err, Error::WalletAlreadyOpen { path } if Path::new(&path) == wallet_dir);
    }
    for mnemonic in [None, keys.mnemonic.clone()] {
        let err = Wallet::load(&data_dir.string(), &keys.master_fingerprint, mnemonic)
            .err()
            .unwrap();
        assert_matches!(err, Error::WalletAlreadyOpen { .. });
    }
    assert_eq!(
        fs::read(wallet_dir.join(WALLET_MANIFEST_FILE)).unwrap(),
        manifest
    );

    let other_dir = PrivateDataDir::new();
    let _other = Wallet::new(other_dir.wallet_data(), keys.clone()).unwrap();
    drop(wallet);
    assert!(wallet_dir.join(WALLET_LOCK_FILE).exists());

    let mut watch_only = Wallet::load(&data_dir.string(), &keys.master_fingerprint, None).unwrap();
    assert!(watch_only.get_keys().mnemonic.is_none());
    assert_ne!(watch_only.get_address().unwrap(), first_address);
    let next_index = watch_only
        .bdk_wallet()
        .spk_index()
        .last_revealed_index(KeychainKind::Internal)
        .map_or(0, |index| index + 1);
    let next_watch_address = watch_only
        .bdk_wallet()
        .peek_address(KeychainKind::Internal, next_index)
        .address
        .to_string();
    let err = Wallet::new(wallet_data, keys.clone()).err().unwrap();
    assert_matches!(err, Error::WalletAlreadyOpen { .. });
    drop(watch_only);
    let mut signing =
        Wallet::load(&data_dir.string(), &keys.master_fingerprint, keys.mnemonic).unwrap();
    assert_eq!(signing.get_address().unwrap(), next_watch_address);
}

#[test]
#[parallel]
fn locked_open_does_not_read_or_migrate_state() {
    let data_dir = PrivateDataDir::new();
    let keys = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot);
    let (wallet_dir, _lock) =
        lock_wallet_dir(&data_dir.string(), &keys.master_fingerprint, true).unwrap();
    for name in [WALLET_MANIFEST_FILE, RGB_LIB_DB_NAME, BDK_PENDING_FILE] {
        fs::write(wallet_dir.join(name), b"must not be read or changed").unwrap();
    }
    let err = Wallet::load(&data_dir.string(), &keys.master_fingerprint, None)
        .err()
        .unwrap();
    assert_matches!(err, Error::WalletAlreadyOpen { .. });
    let err = Wallet::new(
        data_dir.wallet_data(),
        SinglesigKeys::from_keys(&keys, None),
    )
    .err()
    .unwrap();
    assert_matches!(err, Error::WalletAlreadyOpen { .. });
    assert!(!wallet_dir.join(LOG_FILE).exists());
    for name in [WALLET_MANIFEST_FILE, RGB_LIB_DB_NAME, BDK_PENDING_FILE] {
        assert_eq!(
            fs::read(wallet_dir.join(name)).unwrap(),
            b"must not be read or changed"
        );
    }
}

#[cfg(unix)]
#[test]
#[parallel]
fn directory_alias_cannot_bypass_ownership() {
    let data_dir = PrivateDataDir::new();
    let wallet = data_dir.wallet(true, None);
    let alias = data_dir.sub_path("alias");
    std::os::unix::fs::symlink(data_dir.path(), &alias).unwrap();
    let err = Wallet::load(
        alias.to_str().unwrap(),
        &wallet.get_keys().master_fingerprint,
        None,
    )
    .err()
    .unwrap();
    assert_matches!(err, Error::WalletAlreadyOpen { .. });

    let alias_dir = PrivateDataDir::new();
    std::os::unix::fs::symlink(
        wallet.get_wallet_dir(),
        alias_dir.sub_path(&wallet.get_keys().master_fingerprint),
    )
    .unwrap();
    let err = Wallet::new(alias_dir.wallet_data(), wallet.get_keys())
        .err()
        .unwrap();
    assert_matches!(err, Error::WalletAlreadyOpen { .. });
}

// Subprocess helper; closing stdin also lets it exit if the parent fails.
#[test]
fn lock_subprocess() {
    use std::io::{Read, Write};
    let Ok(data_dir) = std::env::var("RGB_LIB_LOCK_TEST_DIR") else {
        return;
    };
    let fingerprint = std::env::var("RGB_LIB_LOCK_TEST_FINGERPRINT").unwrap();
    let _wallet = Wallet::load(&data_dir, &fingerprint, None).unwrap();
    println!("WALLET_LOCK_READY");
    std::io::stdout().flush().unwrap();
    let _ = std::io::stdin().read_exact(&mut [0]);
}

#[test]
#[parallel]
fn process_exit_releases_ownership() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Command, Stdio};

    struct ChildGuard(std::process::Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let data_dir = PrivateDataDir::new();
    let wallet = data_dir.wallet(true, None);
    let keys = wallet.get_keys();
    let wallet_dir = wallet.get_wallet_dir();
    drop(wallet);

    for kill in [false, true] {
        let mut child = ChildGuard(
            Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "wallet::test::load::lock_subprocess",
                    "--nocapture",
                ])
                .env("RGB_LIB_LOCK_TEST_DIR", data_dir.path())
                .env("RGB_LIB_LOCK_TEST_FINGERPRINT", &keys.master_fingerprint)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let output = BufReader::new(child.0.stdout.take().unwrap());
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(1);
        let reader = std::thread::spawn(move || {
            for line in output.lines() {
                if line.is_ok_and(|line| line.contains("WALLET_LOCK_READY")) {
                    let _ = ready_tx.send(());
                }
            }
        });
        ready_rx
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("child did not acquire the lock in time");
        let err = Wallet::load(&data_dir.string(), &keys.master_fingerprint, None)
            .err()
            .unwrap();
        assert_matches!(err, Error::WalletAlreadyOpen { .. });
        if kill {
            child.0.kill().unwrap();
        } else {
            child.0.stdin.take().unwrap().write_all(&[0]).unwrap();
        }
        let status = child.0.wait().unwrap();
        reader.join().unwrap();
        assert_eq!(status.success(), !kill);
        assert!(wallet_dir.join(WALLET_LOCK_FILE).exists());
        let _reopened = Wallet::load(&data_dir.string(), &keys.master_fingerprint, None).unwrap();
    }
}
