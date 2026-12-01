use super::*;

#[test]
#[parallel]
fn success() {
    let data_dir = PrivateDataDir::new();
    let mut party = offline_party!(data_dir.wallet(false, None));
    let bak_info_before = party.db_backup_info_opt();
    assert!(bak_info_before.is_none());
    assert_eq!(
        party.wlt().get_wallet_data().data_dir,
        party.wlt_mut().get_wallet_data().data_dir
    );
    let address = party.wallet.get_address().unwrap();
    let bak_info_after = party.db_backup_info();
    assert!(
        bak_info_after
            .last_operation_timestamp
            .parse::<i128>()
            .unwrap()
            > 0
    );
    assert!(!address.is_empty());
}

// A revealed address index must not be lost when the transaction that wrote it rolls back. This
// is the in-process case: the change stays in the in-memory pending buffer and the next persist
// writes it again.
#[test]
#[parallel]
fn reveal_survives_rolled_back_txn() {
    let data_dir = PrivateDataDir::new();
    let mut wallet = data_dir.wallet(true, None);

    // reveal an address and write it, then roll the transaction back instead of committing
    let txn = wallet.database().begin_transaction().unwrap();
    let address = wallet.get_new_address().unwrap();
    wallet.persist_bdk(&txn).unwrap();
    drop(txn);

    // the reveal didn't reach the DB
    let txn = wallet.database().begin_transaction().unwrap();
    let changeset = txn.get_bdk_changeset().unwrap();
    txn.commit().unwrap();
    assert!(changeset.indexer.last_revealed.is_empty());

    // ...but it's still pending, so the next commit writes it
    let txn = wallet.database().begin_transaction().unwrap();
    wallet.persist_and_commit(txn).unwrap();

    let txn = wallet.database().begin_transaction().unwrap();
    let changeset = txn.get_bdk_changeset().unwrap();
    txn.commit().unwrap();
    assert!(!changeset.indexer.last_revealed.is_empty());

    // reloading the BDK wallet from the DB gives back the same address
    let reloaded = setup_bdk(
        wallet.database(),
        wallet.get_wallet_dir(),
        wallet.get_descriptors().colored,
        wallet.get_descriptors().vanilla,
        BitcoinNetwork::Regtest,
    )
    .unwrap();
    assert_eq!(
        reloaded
            .spk_index()
            .last_revealed_index(KeychainKind::External),
        wallet
            .bdk_wallet()
            .spk_index()
            .last_revealed_index(KeychainKind::External),
    );
    assert_eq!(
        reloaded
            .peek_address(
                KeychainKind::External,
                reloaded
                    .spk_index()
                    .last_revealed_index(KeychainKind::External)
                    .unwrap()
            )
            .address,
        address,
    );
}

// A crash after a broadcast must not lose the wallet's view of a TX that is already on the
// network: the pending changes are on disk and are folded back in when the wallet is reloaded.
#[test]
#[parallel]
fn bdk_pending_file_survives_a_crash() {
    let data_dir = PrivateDataDir::new();
    let mut wallet = data_dir.wallet(true, None);
    let wallet_dir = wallet.get_wallet_dir();
    let descriptors = wallet.get_descriptors();

    // reveal an address and flush it the way a broadcast does, then lose the transaction
    let txn = wallet.database().begin_transaction().unwrap();
    let address = wallet.get_new_address().unwrap();
    wallet.flush_bdk_pending().unwrap();
    drop(txn);
    assert!(wallet_dir.join(BDK_PENDING_FILE).exists());

    // nothing reached the DB
    let txn = wallet.database().begin_transaction().unwrap();
    assert!(
        txn.get_bdk_changeset()
            .unwrap()
            .indexer
            .last_revealed
            .is_empty()
    );
    txn.commit().unwrap();

    // reloading the BDK wallet (as a restart would) recovers the reveal from the file
    let reloaded = setup_bdk(
        wallet.database(),
        &wallet_dir,
        descriptors.colored,
        descriptors.vanilla,
        BitcoinNetwork::Regtest,
    )
    .unwrap();

    let index = reloaded
        .spk_index()
        .last_revealed_index(KeychainKind::External)
        .expect("the revealed index must have survived");
    assert_eq!(
        reloaded.peek_address(KeychainKind::External, index).address,
        address
    );
    // the file is dropped once its contents are durably in the DB
    assert!(!wallet_dir.join(BDK_PENDING_FILE).exists());
}

// Recovery of the pending file happens while the wallet is being built, not at some later commit:
// a fresh instance must see the recovered state immediately, before any operation of its own.
#[test]
#[parallel]
fn recovered_pending_is_visible_right_after_load() {
    let keys = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot);
    let wallet_keys = SinglesigKeys::from_keys(&keys, None);
    let data_dir = PrivateDataDir::new();

    // a wallet that revealed an address, flushed it as a broadcast does, then died
    let (wallet_dir, address) = {
        let mut wallet = data_dir.wallet_raw(&wallet_keys, None, BitcoinNetwork::Regtest);
        let txn = wallet.database().begin_transaction().unwrap();
        let address = wallet.get_new_address().unwrap();
        wallet.flush_bdk_pending().unwrap();
        drop(txn);
        (wallet.get_wallet_dir(), address)
    };
    assert!(wallet_dir.join(BDK_PENDING_FILE).exists());

    // restart: no commit of our own, just construction
    let wallet = data_dir.wallet_raw(&wallet_keys, None, BitcoinNetwork::Regtest);
    assert_eq!(wallet.get_wallet_dir(), wallet_dir);

    let index = wallet
        .bdk_wallet()
        .spk_index()
        .last_revealed_index(KeychainKind::External)
        .expect("the recovered index must be visible immediately after load");
    assert_eq!(
        wallet
            .bdk_wallet()
            .peek_address(KeychainKind::External, index)
            .address,
        address
    );
    // and it is already durable, so the file is gone
    assert!(!wallet_dir.join(BDK_PENDING_FILE).exists());
}

// A crash between the temporary write and the rename leaves the newest changes in the .tmp file
// only: they must still be recovered, and must not be silently truncated by the next flush.
#[test]
#[parallel]
fn pending_tmp_file_left_by_a_crash_is_recovered() {
    let keys = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot);
    let wallet_keys = SinglesigKeys::from_keys(&keys, None);
    let data_dir = PrivateDataDir::new();

    let (wallet_dir, address) = {
        let mut wallet = data_dir.wallet_raw(&wallet_keys, None, BitcoinNetwork::Regtest);
        let txn = wallet.database().begin_transaction().unwrap();
        let address = wallet.get_new_address().unwrap();
        wallet.flush_bdk_pending().unwrap();
        drop(txn);
        (wallet.get_wallet_dir(), address)
    };

    // simulate the crash: the write and fsync completed, the rename did not
    let pending = wallet_dir.join(BDK_PENDING_FILE);
    let tmp = atomic_tmp_path(&pending).unwrap();
    fs::rename(&pending, &tmp).unwrap();
    assert!(!pending.exists() && tmp.exists());

    // restart: the reveal is recovered from the temporary file alone
    let wallet = data_dir.wallet_raw(&wallet_keys, None, BitcoinNetwork::Regtest);
    assert_eq!(wallet.get_wallet_dir(), wallet_dir);
    let index = wallet
        .bdk_wallet()
        .spk_index()
        .last_revealed_index(KeychainKind::External)
        .expect("the index written to the temporary file must have survived");
    assert_eq!(
        wallet
            .bdk_wallet()
            .peek_address(KeychainKind::External, index)
            .address,
        address
    );
    assert!(!tmp.exists());
}

// Only the network broadcast is stubbed: the BDK update, failing recovery write and database
// updates all run through the production path.
#[cfg(feature = "_online")]
#[test]
#[parallel]
fn broadcast_flush_failure_still_commits_db_updates() {
    struct BroadcastWallet(Wallet);

    impl WalletCore for BroadcastWallet {
        fn internals(&self) -> &WalletInternals {
            self.0.internals()
        }

        fn internals_mut(&mut self) -> &mut WalletInternals {
            self.0.internals_mut()
        }
    }

    impl WalletBackup for BroadcastWallet {}
    impl WalletOffline for BroadcastWallet {}
    impl WalletOnline for BroadcastWallet {
        fn broadcast_tx(&self, tx: BdkTransaction) -> Result<BdkTransaction, Error> {
            Ok(tx)
        }

        fn wallet_specific_consistency_checks(&mut self, _txn: &DbTxn) -> Result<(), Error> {
            Ok(())
        }
    }

    let data_dir = PrivateDataDir::new();
    let mut wallet = BroadcastWallet(data_dir.wallet(true, None));
    let wallet_dir = wallet.wallet_dir().clone();
    let address = wallet.get_new_address().unwrap();
    let input = BdkOutPoint::new(bdk_wallet::bitcoin::Txid::from_byte_array([1; 32]), 0);
    let tx = BdkTransaction {
        version: Version::TWO,
        lock_time: LockTime::ZERO,
        input: vec![TxIn {
            previous_output: input,
            ..Default::default()
        }],
        output: vec![TxOut {
            value: BdkAmount::from_sat(1000),
            script_pubkey: address.script_pubkey(),
        }],
    };
    let txid = tx.compute_txid();
    let output = Outpoint::from(BdkOutPoint::new(txid, 0));
    let pending_tmp = atomic_tmp_path(&wallet_dir.join(BDK_PENDING_FILE)).unwrap();
    fs::create_dir(&pending_tmp).unwrap();

    let txn = wallet.database().begin_transaction().unwrap();
    txn.set_txo(DbTxoActMod {
        txid: ActiveValue::Set(input.txid.to_string()),
        vout: ActiveValue::Set(input.vout),
        btc_amount: ActiveValue::Set(s!("2000")),
        spent: ActiveValue::Set(false),
        exists: ActiveValue::Set(true),
        pending_witness: ActiveValue::Set(false),
        ..Default::default()
    })
    .unwrap();
    // Both DB updates must run even though writing the crash-recovery file fails
    wallet.broadcast_signed_tx(&txn, tx).unwrap();
    assert!(txn.get_txo(&output).unwrap().unwrap().exists);
    assert!(txn.get_txo(&Outpoint::from(input)).unwrap().unwrap().spent);
    wallet.persist_and_commit(txn).unwrap();
    fs::remove_dir(pending_tmp).unwrap();
    drop(wallet);

    let wallet = Wallet::load(
        &data_dir.string(),
        wallet_dir.file_name().unwrap().to_str().unwrap(),
        None,
    )
    .unwrap();
    assert!(wallet.bdk_wallet().tx_graph().get_tx(txid).is_some());
    let txn = wallet.database().begin_transaction().unwrap();
    assert!(txn.get_txo(&output).unwrap().unwrap().exists);
    assert!(txn.get_txo(&Outpoint::from(input)).unwrap().unwrap().spent);
    txn.commit().unwrap();
}
