use super::*;

#[test]
#[parallel]
fn missing_prevouts() {
    use bitcoin::{OutPoint, TxIn, TxOut, Txid, absolute, transaction};

    let data_dir = PrivateDataDir::new();
    let mut wallet = data_dir.wallet(true, None);
    let script_pubkey = wallet
        .bdk_wallet_mut()
        .reveal_next_address(KeychainKind::Internal)
        .address
        .script_pubkey();
    let previous_output = OutPoint::new(Txid::from_str(FAKE_TXID).unwrap(), 0);
    let tx = BdkTransaction {
        version: transaction::Version::TWO,
        lock_time: absolute::LockTime::ZERO,
        input: vec![TxIn {
            previous_output,
            ..Default::default()
        }],
        output: vec![TxOut {
            value: BdkAmount::from_sat(1000),
            script_pubkey,
        }],
    };
    wallet
        .bdk_wallet_mut()
        .apply_unconfirmed_txs([(tx.clone(), 1)]);

    let transactions = wallet.list_transactions(None, true).unwrap();
    assert_eq!(transactions.len(), 1);
    let transaction = &transactions[0];
    assert_eq!(transaction.txid, tx.compute_txid().to_string());
    assert_eq!(transaction.transaction_type, TransactionType::Incoming);
    assert_eq!(transaction.received, 1000);
    assert_eq!(transaction.sent, 0);
    assert_eq!(transaction.fee, None);
    assert!(transaction.confirmation_time.is_none());

    // Once the foreign input value is known, the same transaction has a calculable fee.
    wallet.bdk_wallet_mut().insert_txout(
        previous_output,
        TxOut {
            value: BdkAmount::from_sat(1200),
            script_pubkey: ScriptBuf::new(),
        },
    );
    let transactions = wallet.list_transactions(None, true).unwrap();
    assert_eq!(transactions.len(), 1);
    assert_eq!(transactions[0].fee, Some(200));
}

#[cfg(feature = "bitcoind")]
#[test]
#[parallel]
fn bitcoind() {
    initialize();

    let mut party = get_empty_party!(BITCOIND_URL.to_string());
    let _guard = stop_mining_when_alone();
    let txid = send_to_address(party.get_address());

    let transactions = party
        .wallet
        .list_transactions(Some(party.online), false)
        .unwrap();
    assert_eq!(transactions.len(), 1);
    let transaction = &transactions[0];
    assert_eq!(transaction.txid, txid);
    assert_eq!(transaction.transaction_type, TransactionType::Incoming);
    assert_eq!(transaction.received, 100_000_000);
    assert_eq!(transaction.sent, 0);
    assert_eq!(transaction.fee, None);
    assert!(transaction.confirmation_time.is_none());

    force_mine_no_resume_when_alone(false);
    let transactions = party
        .wallet
        .list_transactions(Some(party.online), false)
        .unwrap();
    assert_eq!(transactions.len(), 1);
    assert_eq!(transactions[0].txid, txid);
    assert_eq!(transactions[0].fee, None);
    assert!(transactions[0].confirmation_time.is_some());

    party.create_utxos_default();
    let transactions = party.wallet.list_transactions(None, true).unwrap();
    let transaction = transactions
        .iter()
        .find(|t| t.transaction_type == TransactionType::CreateUtxos)
        .unwrap();
    assert!(transaction.sent > transaction.received);
    assert_eq!(
        transaction.fee,
        Some(transaction.sent - transaction.received)
    );
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn success() {
    initialize();

    let amount: u64 = 66;

    let _guard = stop_mining_when_alone();
    let mut party = get_empty_party!();
    let mut rcv_party = get_empty_party!();

    send_to_address(party.get_address());
    send_to_address(rcv_party.get_address());
    force_mine_no_resume_when_alone(false);
    party.create_utxos_default();
    rcv_party.create_utxos_default();
    force_mine_no_resume_when_alone(false);

    // don't sync wallet without online
    let bak_info_before = party.db_backup_info();
    let transactions = party.list_transactions();
    let bak_info_after = party.db_backup_info();
    assert_eq!(
        bak_info_after.last_operation_timestamp,
        bak_info_before.last_operation_timestamp
    );
    let rcv_transactions = party.list_transactions();
    assert_eq!(transactions.len(), 2);
    assert_eq!(rcv_transactions.len(), 2);
    assert!(
        transactions
            .iter()
            .any(|t| matches!(t.transaction_type, TransactionType::Incoming))
    );
    assert!(
        transactions
            .iter()
            .any(|t| matches!(t.transaction_type, TransactionType::CreateUtxos))
    );
    assert!(
        rcv_transactions
            .iter()
            .any(|t| matches!(t.transaction_type, TransactionType::Incoming))
    );
    assert!(
        rcv_transactions
            .iter()
            .any(|t| matches!(t.transaction_type, TransactionType::CreateUtxos))
    );
    assert!(transactions.iter().any(|t| t.confirmation_time.is_none()));
    assert!(
        rcv_transactions
            .iter()
            .any(|t| t.confirmation_time.is_none())
    );
    // sync wallet when online is provided
    drop(_guard);
    let transactions = party.list_transactions_with_sync();
    let rcv_transactions = rcv_party.list_transactions_with_sync();
    assert!(transactions.iter().all(|t| t.confirmation_time.is_some()));
    assert!(
        rcv_transactions
            .iter()
            .all(|t| t.confirmation_time.is_some())
    );

    let asset = party.issue_asset_nia(None);
    let receive_data = rcv_party.witness_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id,
        vec![Recipient {
            assignment: Assignment::Fungible(amount),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: Some(WitnessData {
                amount_sat: 1000,
                blinding: None,
            }),
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    party.send_retry(&recipient_map);
    // settle the transfer so the tx gets broadcasted and receiver sees the new UTXO
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(None);
    mine(false);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(None);
    let transactions = party.list_transactions_with_sync();
    let rcv_transactions = rcv_party.list_transactions_with_sync();
    assert_eq!(transactions.len(), 3);
    assert_eq!(rcv_transactions.len(), 3);
    assert!(
        transactions
            .iter()
            .any(|t| matches!(t.transaction_type, TransactionType::RgbSend))
    );
    assert!(
        rcv_transactions
            .iter()
            .any(|t| matches!(t.transaction_type, TransactionType::RgbSend))
    );
    assert!(transactions.iter().all(|t| t.confirmation_time.is_some()));
    assert!(
        rcv_transactions
            .iter()
            .all(|t| t.confirmation_time.is_some())
    );

    party.drain_wallet();
    mine(false);
    let transactions = party.list_transactions_with_sync();
    assert_eq!(transactions.len(), 4);
    assert!(
        transactions
            .iter()
            .any(|t| matches!(t.transaction_type, TransactionType::Drain))
    );
    assert!(transactions.iter().all(|t| t.confirmation_time.is_some()));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn skip_sync() {
    initialize();

    let check_timeout = 10;
    let check_interval = 1000;

    let mut party = get_empty_party!();

    send_to_address(party.get_address());

    // transaction list doesn't report the TX if sync is skipped
    let transactions = party.list_transactions();
    assert_eq!(transactions.len(), 0);

    // transaction list reports the TX after manually syncing
    assert!(wait_for_function(
        || {
            party
                .wallet
                .sync(
                    party.online,
                    SyncOptions {
                        keychain: SyncKeychain::Vanilla {
                            lookback: INDEXER_SYNC_LOOKBACK as u32,
                        },
                        strategy: SyncStrategy::FastSync,
                    },
                )
                .unwrap();
            let transactions = party.list_transactions();
            transactions.len() == 1
        },
        check_timeout,
        check_interval,
    ));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn fail() {
    initialize();

    let mut offline_party = {
        let wallet = get_test_wallet(true, None);
        party!(wallet, Online { id: 0 })
    };
    let result = offline_party
        .wallet
        .list_transactions(Some(Online { id: 0 }), false);
    assert_matches!(result, Err(Error::Offline));
}
