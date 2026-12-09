use super::*;

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn success() {
    initialize();

    let amount: u64 = 66;
    let backup_file_path = get_test_data_dir_path().join("test_backup_success.rgb-lib_backup");
    let backup_file = backup_file_path.to_str().unwrap();
    let _ = std::fs::remove_file(backup_file);

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();
    let mut wallet_data = party.get_wallet_data();
    let keys = party.get_keys();
    let wallet_dir = party.wallet.get_wallet_dir();

    // issue
    let asset = party.issue_asset_nia(None);

    // send
    let receive_data = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount),
            recipient_id: receive_data.recipient_id,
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
    rcv_party.wait_for_refresh(Some(&asset.asset_id));
    party.wait_for_refresh(Some(&asset.asset_id));

    // pre-backup wallet data
    party.check_test_wallet_data(&asset, None, 1, amount);

    // backup
    println!("\nbacking up...");
    party.wallet.backup(backup_file, PASSWORD).unwrap();

    // backup not required after doing one
    let backup_required = party.wallet.backup_info().unwrap();
    assert!(!backup_required);

    // drop wallets
    drop(party);

    // restore
    println!("\nrestoring...");
    let target_dir_path = get_restore_dir_path(Some("success"));
    let target_dir = target_dir_path.to_str().unwrap();
    restore_backup(backup_file, PASSWORD, target_dir).unwrap();

    // check original and restored data are the same
    println!("\ncomparing data...");
    let restore_wallet_dir = target_dir_path.join(wallet_dir.file_name().unwrap());
    compare_test_directories(&wallet_dir, &restore_wallet_dir, &["log"]);

    // post-restore wallet data
    wallet_data.data_dir = target_dir.to_string();
    let mut party = offline_party!(Wallet::new(wallet_data, keys.clone()).unwrap());
    let online = party.go_online(true, None);
    let mut party = party!(party.wallet, online);
    party.check_test_wallet_data(&asset, None, 1, amount);

    // backup not required after restoring one
    let backup_required = party.wallet.backup_info().unwrap();
    assert!(!backup_required);

    // spend asset once more and check wallet data again
    let receive_data = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount),
            recipient_id: receive_data.recipient_id,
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
    rcv_party.wait_for_refresh(Some(&asset.asset_id));
    party.wait_for_refresh(Some(&asset.asset_id));
    party.check_test_wallet_data(&asset, None, 2, amount * 2);

    // issue a second asset with the restored wallet
    let _asset = party.issue_asset_nia(None);
}

#[test]
#[parallel]
fn fail() {
    let data_dir = PrivateDataDir::new();
    let restore_dir = |last: &str| data_dir.sub_path("restored").join(last);

    let backup_file_path = data_dir.sub_path("test_backup_fail.rgb-lib_backup");
    let backup_file = backup_file_path.to_str().unwrap();

    let wallet = data_dir.wallet(true, None);

    // backup
    wallet.backup(backup_file, PASSWORD).unwrap();

    // backup on same file twice
    let result = wallet.backup(backup_file, PASSWORD);
    assert!(matches!(result, Err(Error::FileAlreadyExists { path: _ })));

    // restore on existing wallet directory
    let wallet_dir = wallet.get_wallet_dir();
    let target_dir = wallet_dir.parent().unwrap();
    let result = restore_backup(backup_file, PASSWORD, target_dir.to_str().unwrap());
    assert!(
        matches!(result, Err(Error::WalletAlreadyOpen { path: td }) if td == wallet_dir.to_str().unwrap())
    );

    // restore with wrong password
    let target_dir_path = restore_dir("wrong_password");
    let target_dir = target_dir_path.to_str().unwrap();
    let result = restore_backup(backup_file, "wrong password", target_dir);
    assert!(matches!(result, Err(Error::WrongPassword)));

    // restore with wrong version
    let target_dir_path = restore_dir("wrong_version");
    let target_dir = target_dir_path.to_str().unwrap();
    let backup_parent = backup_file_path.parent().unwrap().to_path_buf();
    let files = get_backup_paths(&backup_parent).unwrap();
    std::fs::create_dir_all(target_dir).unwrap();
    let (logger, _logger_guard) =
        setup_logger(Path::new(&target_dir), Some("restore_bad_version")).unwrap();
    unzip(
        &backup_file_path,
        &PathBuf::from(files.tempdir.path()),
        &logger,
    )
    .unwrap();
    let json_pub_data = fs::read_to_string(&files.backup_pub_data).unwrap();
    let mut backup_pub_data: BackupPubData = serde_json::from_str(json_pub_data.as_str()).unwrap();
    let wrong_ver = 0;
    backup_pub_data.version = wrong_ver;
    fs::write(
        &files.backup_pub_data,
        serde_json::to_string(&backup_pub_data).unwrap(),
    )
    .unwrap();
    let backup_file_wrong_ver_path = data_dir.sub_path("test_backup_fail.rgb-lib_backup.wrong_ver");
    let backup_file_wrong_ver = backup_file_wrong_ver_path.to_str().unwrap();
    zip_dir(
        &PathBuf::from(files.tempdir.path()),
        &PathBuf::from(backup_file_wrong_ver),
        false,
        &logger,
    )
    .unwrap();
    let result = restore_backup(backup_file_wrong_ver, PASSWORD, target_dir);
    assert!(
        matches!(result, Err(Error::UnsupportedBackupVersion { version: v }) if v == wrong_ver.to_string())
    );

    // restore from inexistent backup file
    let inexistent_backup_path = data_dir.sub_path("test_backup_inexistent.rgb-lib_backup");
    let target_dir_path = restore_dir("inexistent_backup");
    let target_dir = target_dir_path.to_str().unwrap();
    let result = restore_backup(
        inexistent_backup_path.to_str().unwrap(),
        PASSWORD,
        target_dir,
    );
    assert!(
        matches!(result, Err(Error::InvalidFilePath { file_path: fp }) if fp == inexistent_backup_path.to_str().unwrap())
    );

    // restore from invalid backup file
    let invalid_backup_path = data_dir.sub_path("test_backup_invalid.rgb-lib_backup");
    fs::write(&invalid_backup_path, b"not a valid backup file").unwrap();
    let target_dir_path = restore_dir("invalid_backup");
    let target_dir = target_dir_path.to_str().unwrap();
    let result = restore_backup(invalid_backup_path.to_str().unwrap(), PASSWORD, target_dir);
    assert!(
        matches!(result, Err(Error::InvalidFilePath { file_path: fp }) if fp == invalid_backup_path.to_str().unwrap())
    );
}

#[test]
#[parallel]
fn failed_backup_without_backup_info() {
    let data_dir = PrivateDataDir::new();
    let party = offline_party!(data_dir.wallet(true, None));
    let backup_path = data_dir.sub_path("existing_backup");
    fs::write(&backup_path, b"existing backup").unwrap();
    assert!(party.db_backup_info_opt().is_none());

    let result = party.wallet.backup(backup_path.to_str().unwrap(), PASSWORD);
    assert!(matches!(result, Err(Error::FileAlreadyExists { .. })));
    assert!(party.db_backup_info_opt().is_none());
    assert!(!party.wallet.backup_info().unwrap());
}

#[test]
#[parallel]
fn failed_backup_preserves_backup_info() {
    for previous_backup in [false, true] {
        let data_dir = PrivateDataDir::new();
        let mut party = offline_party!(data_dir.wallet(true, None));
        let backup_path = data_dir.sub_path("backup");
        party.wallet.get_address().unwrap();
        if previous_backup {
            party
                .wallet
                .backup_customize(
                    backup_path.to_str().unwrap(),
                    PASSWORD,
                    Some(ScryptParams::new(Some(1), Some(1), Some(1))),
                )
                .unwrap();
            assert!(!party.wallet.backup_info().unwrap());
            party.wallet.get_address().unwrap();
        } else {
            fs::write(&backup_path, b"existing backup").unwrap();
        }
        let backup_info_before = party.db_backup_info();
        assert!(party.wallet.backup_info().unwrap());

        // Failure before archiving must restore the previous backup timestamp.
        let result = party.wallet.backup(backup_path.to_str().unwrap(), PASSWORD);
        assert!(matches!(result, Err(Error::FileAlreadyExists { .. })));
        assert_eq!(party.db_backup_info(), backup_info_before);
        assert!(party.wallet.backup_info().unwrap());

        // Invalid scrypt parameters fail after the wallet data has been archived.
        let result = party.wallet.backup_customize(
            data_dir.sub_path("invalid_params").to_str().unwrap(),
            PASSWORD,
            Some(ScryptParams::new(Some(0), Some(0), Some(0))),
        );
        assert!(matches!(result, Err(Error::Internal { .. })));
        assert_eq!(party.db_backup_info(), backup_info_before);
        assert!(party.wallet.backup_info().unwrap());
    }
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn double_restore() {
    initialize();

    let amount: u64 = 66;
    let backup_file_1_path = get_test_data_dir_path().join("test_double_restore_1.rgb-lib_backup");
    let backup_file_1 = backup_file_1_path.to_str().unwrap();
    let _ = std::fs::remove_file(backup_file_1);
    let backup_file_2_path = get_test_data_dir_path().join("test_double_restore_2.rgb-lib_backup");
    let backup_file_2 = backup_file_2_path.to_str().unwrap();
    let _ = std::fs::remove_file(backup_file_2);
    let password_1 = "password1";
    let password_2 = "password2";

    // wallets
    let mut party_1 = get_funded_party!();
    let mut party_2 = get_funded_party!();
    let mut rcv_party = get_funded_party!();
    let mut wallet_1_data = party_1.get_wallet_data();
    let keys_1 = party_1.get_keys();
    let mut wallet_2_data = party_2.get_wallet_data();
    let keys_2 = party_2.get_keys();
    let wallet_1_dir = party_1.wallet.get_wallet_dir();
    let wallet_2_dir = party_2.wallet.get_wallet_dir();
    let asset_2_supply = AMOUNT * 2;

    // issue
    let asset_1 = party_1.issue_asset_nia(None);
    let asset_2 = party_2.issue_asset_nia(Some(&[asset_2_supply]));

    // send
    let receive_data_1 = rcv_party.blind_receive();
    let receive_data_2 = rcv_party.blind_receive();
    let recipient_map_1 = HashMap::from([(
        asset_1.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount),
            recipient_id: receive_data_1.recipient_id,
            public_key: Some(receive_data_1.public_key.clone()),
            expiration_timestamp: Some(receive_data_1.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let recipient_map_2 = HashMap::from([(
        asset_2.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount * 2),
            recipient_id: receive_data_2.recipient_id,
            public_key: Some(receive_data_2.public_key.clone()),
            expiration_timestamp: Some(receive_data_2.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid_1 = party_1.send_retry(&recipient_map_1);
    let txid_2 = party_2.send_retry(&recipient_map_2);
    assert!(!txid_1.is_empty());
    assert!(!txid_2.is_empty());
    // take transfers from WaitingCounterparty to Settled
    rcv_party.wait_for_refresh(None);
    party_1.wait_for_refresh(Some(&asset_1.asset_id));
    party_2.wait_for_refresh(Some(&asset_2.asset_id));
    mine(false);
    rcv_party.wait_for_refresh(Some(&asset_1.asset_id));
    party_1.wait_for_refresh(Some(&asset_1.asset_id));
    party_2.wait_for_refresh(Some(&asset_2.asset_id));

    // pre-backup wallet data
    party_1.check_test_wallet_data(&asset_1, None, 1, amount);
    party_2.check_test_wallet_data(&asset_2, Some(asset_2_supply), 1, amount * 2);

    // backup
    println!("\nbacking up...");
    party_1.wallet.backup(backup_file_1, password_1).unwrap();
    let custom_params = ScryptParams::new(
        Some(Params::RECOMMENDED_LOG_N + 1),
        Some(Params::RECOMMENDED_R + 1),
        Some(Params::RECOMMENDED_P + 1),
    );
    party_2
        .wallet
        .backup_customize(backup_file_2, password_2, Some(custom_params))
        .unwrap();

    // drop wallets
    drop(party_1);
    drop(party_2);

    // restore
    println!("\nrestoring...");
    let target_dir_path_1 = get_restore_dir_path(Some("double_1"));
    let target_dir_path_2 = get_restore_dir_path(Some("double_2"));
    let target_dir_1 = target_dir_path_1.to_str().unwrap();
    let target_dir_2 = target_dir_path_2.to_str().unwrap();
    restore_backup(backup_file_1, password_1, target_dir_1).unwrap();
    restore_backup(backup_file_2, password_2, target_dir_2).unwrap();

    // check original and restored data are the same
    println!("\ncomparing data for wallet 1...");
    let restore_wallet_1_dir = target_dir_path_1.join(wallet_1_dir.file_name().unwrap());
    compare_test_directories(&wallet_1_dir, &restore_wallet_1_dir, &["log"]);
    let restore_wallet_2_dir = target_dir_path_2.join(wallet_2_dir.file_name().unwrap());
    compare_test_directories(&wallet_2_dir, &restore_wallet_2_dir, &["log"]);

    // post-restore wallet data
    wallet_1_data.data_dir = target_dir_1.to_string();
    wallet_2_data.data_dir = target_dir_2.to_string();
    let mut party_1 = offline_party!(Wallet::new(wallet_1_data, keys_1.clone()).unwrap());
    let mut party_2 = offline_party!(Wallet::new(wallet_2_data, keys_2.clone()).unwrap());
    let online_1 = party_1.go_online(true, None);
    let online_2 = party_2.go_online(true, None);
    let mut party_1 = party!(party_1.wallet, online_1);
    let mut party_2 = party!(party_2.wallet, online_2);
    party_1.check_test_wallet_data(&asset_1, None, 1, amount);
    party_2.check_test_wallet_data(&asset_2, Some(asset_2_supply), 1, amount * 2);

    // issue a second asset with the restored wallets
    party_1.issue_asset_nia(None);
    party_2.issue_asset_nia(None);
}

#[test]
#[parallel]
fn backup_info() {
    // wallets
    let data_dir = PrivateDataDir::new();
    let wallet = data_dir.wallet(true, None);

    // backup not required for new wallets
    let backup_required = wallet.backup_info().unwrap();
    assert!(!backup_required);
}

/// Recovering a wallet without a client-side data backup: a new wallet with the same keys and a
/// fresh data directory finds the bitcoins back but not the RGB state. Its colored UTXOs, the
/// one holding an asset included, are registered with no allocations, the consistency check
/// passes and they're handed out as free UTXOs. The TX history is found back too, but every TX
/// made before the recovery is listed as incoming, as the types of the wallet's own TXs were
/// only kept in the lost data. The recovered sats are usable: an asset can be issued on the
/// recovered colored UTXO, sent, and the rest drained.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn recover_without_backup() {
    initialize();

    // a wallet with a single colored UTXO, holding an issued asset
    let mut party = get_funded_noutxo_party!();
    party.create_utxos(false, Some(1), None, FEE_RATE, None);
    mine(false);
    let asset = party.issue_asset_nia(None);
    let colored: Vec<Unspent> = party
        .list_unspents_with_sync(false)
        .into_iter()
        .filter(|u| u.utxo.colorable)
        .collect();
    assert_eq!(colored.len(), 1);
    let asset_outpoint = colored[0].utxo.outpoint.clone();
    assert!(
        colored[0]
            .rgb_allocations
            .iter()
            .any(|a| a.asset_id == Some(asset.asset_id.clone()))
    );
    let btc_balance = party.get_btc_balance_with_sync();
    let mut wallet_data = party.get_wallet_data();
    let keys = party.get_keys();
    drop(party);

    // a new wallet with the same keys and a fresh data directory, going online with the
    // consistency check, which scans both keychains
    let data_dir = get_restore_dir_path(Some("recover_without_backup"));
    let _ = std::fs::remove_dir_all(&data_dir);
    std::fs::create_dir_all(&data_dir).unwrap();
    wallet_data.data_dir = data_dir.to_str().unwrap().to_string();
    let mut party = offline_party!(Wallet::new(wallet_data, keys).unwrap());
    let online = party.go_online(false, None);
    let mut party = party!(party.wallet, online);

    // the bitcoins are recovered
    assert_eq!(party.get_btc_balance(), btc_balance);

    // the TX history is recovered, but the wallet's own TXs are no longer told apart: the TX that
    // created the colored UTXO is listed as incoming, with the fee as the only amount leaving the
    // wallet
    let transactions = party.list_transactions();
    let create_utxos_tx = transactions
        .iter()
        .find(|t| t.txid == asset_outpoint.txid)
        .unwrap();
    assert_eq!(create_utxos_tx.transaction_type, TransactionType::Incoming);
    assert_eq!(
        create_utxos_tx.sent - create_utxos_tx.received,
        create_utxos_tx.fee.unwrap()
    );
    assert!(
        transactions
            .iter()
            .all(|t| t.transaction_type == TransactionType::Incoming)
    );

    // the RGB state is not
    let assets = party.list_assets(&[]);
    assert!(assets.nia.unwrap().is_empty());
    assert!(matches!(
        party.get_asset_balance_result(&asset.asset_id),
        Err(Error::AssetNotFound { .. })
    ));

    // the UTXO holding the asset is registered as an ordinary UTXO with no allocations
    let colored: Vec<Unspent> = party
        .list_unspents(false)
        .into_iter()
        .filter(|u| u.utxo.colorable)
        .collect();
    assert_eq!(colored.len(), 1);
    assert_eq!(colored[0].utxo.outpoint, asset_outpoint);
    assert!(colored[0].rgb_allocations.is_empty());
    let txo = party.db_txo(&asset_outpoint).unwrap();
    assert!(txo.exists);
    assert!(!txo.spent);
    assert!(!txo.pending_witness);

    // and it is handed out as a free UTXO
    let receive_data = party.blind_receive();
    let transfer = party.get_test_transfer_recipient(&receive_data.recipient_id);
    assert_eq!(
        transfer.recipient_type,
        Some(RecipientTypeFull::Blind {
            unblinded_utxo: asset_outpoint.clone()
        })
    );
    // fail the receive, as a UTXO with a pending blinded receive can't be spent
    assert!(party.fail_transfers_single(receive_data.batch_transfer_idx));

    // the recovered sats are usable: a new asset lands on the recovered UTXO
    let new_asset = party.issue_asset_nia(None);
    let unspents = party.list_unspents(false);
    let recovered = unspents
        .iter()
        .find(|u| u.utxo.outpoint == asset_outpoint)
        .unwrap();
    assert!(
        recovered
            .rgb_allocations
            .iter()
            .any(|a| a.asset_id == Some(new_asset.asset_id.clone()))
    );

    // part of it can be sent, which spends the recovered UTXO
    let amount: u64 = 66;
    let mut rcv_party = get_funded_party!();
    let receive_data = rcv_party.blind_receive();
    let recipient_map = blind_recipient_map(
        &new_asset.asset_id,
        &receive_data,
        Assignment::Fungible(amount),
    );
    let txid = party.send_retry(&recipient_map);
    assert!(!txid.is_empty());
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&new_asset.asset_id));
    mine(false);
    rcv_party.wait_for_refresh(Some(&new_asset.asset_id));
    party.wait_for_refresh(Some(&new_asset.asset_id));
    let txo = party.db_txo(&asset_outpoint).unwrap();
    assert!(txo.spent);
    assert_eq!(
        rcv_party.get_asset_balance(&new_asset.asset_id).settled,
        amount
    );

    // and the rest can be drained (send_btc won't spend colored UTXOs, drain_to does), burning
    // the change of the new asset along with it
    party.drain_to(&rcv_party.get_address());
    mine(false);
    party.wait_for_unspents(false, 0);
    let btc_balance = party.get_btc_balance_with_sync();
    assert_eq!(btc_balance.vanilla.settled, 0);
    assert_eq!(btc_balance.vanilla.future, 0);
    assert_eq!(btc_balance.colored.settled, 0);
    assert_eq!(btc_balance.colored.future, 0);
}
