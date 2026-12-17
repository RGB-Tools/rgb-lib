use super::*;

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn success() {
    initialize();

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // issue
    let issue_amounts = [AMOUNT, AMOUNT];
    let inflation_rights = [100, 500, 200];
    let asset = party.issue_asset_ifa(Some(&issue_amounts), Some(&inflation_rights), None);
    party.show_unspent_colorings("after issue");
    let initial_supply = issue_amounts.iter().sum::<u64>();
    let total_inflatable = inflation_rights.iter().sum::<u64>();
    let max_supply = initial_supply + total_inflatable;
    assert_eq!(asset.initial_supply, initial_supply);
    assert_eq!(asset.known_circulating_supply, initial_supply);
    assert_eq!(asset.max_supply, max_supply);
    let transfers = party.list_transfers(Some(&asset.asset_id));
    assert_eq!(transfers.len(), 1);
    assert_eq!(transfers.first().unwrap().kind, TransferKind::Issuance);
    let unspents: Vec<Unspent> = party
        .list_unspents(false)
        .into_iter()
        .filter(|u| u.utxo.colorable)
        .collect();
    assert_eq!(unspents.len(), 5);
    assert!(unspents.iter().all(|u| u.rgb_allocations.len() == 1));

    // inflate
    party.create_utxos_default();
    let inflation_amounts = [199, 42];
    let bak_info_before = party.db_backup_info();
    let res = party.inflate(&asset.asset_id, &inflation_amounts);
    let bak_info_after = party.db_backup_info();
    assert!(bak_info_after.last_operation_timestamp > bak_info_before.last_operation_timestamp);
    party.show_unspent_colorings("after inflate");
    let total_inflated = inflation_amounts.iter().sum::<u64>();
    let total_issued = initial_supply + total_inflated;
    // check updated balance
    let balance = party.get_asset_balance(&asset.asset_id);
    assert_eq!(
        balance,
        Balance {
            settled: initial_supply,
            future: total_issued,
            spendable: initial_supply,
        }
    );

    mine(false);

    assert!(party.refresh_asset(&asset.asset_id));
    party.show_unspent_colorings("after inflate mine + refresh");

    let transfers = party.list_transfers(Some(&asset.asset_id));
    assert_eq!(transfers.len(), 3);
    let mut created_at = None;
    let mut updated_at = None;
    let mut recipient_id_set = HashSet::new();
    let mut receive_utxo_set = HashSet::new();
    let mut change_utxos = None;
    let mut inflation_rights_sorted = inflation_rights;
    inflation_rights_sorted.sort();
    let inflation_change = inflation_rights_sorted.iter().take(2).sum::<u64>() - total_inflated;
    for (i, amt) in inflation_amounts.iter().enumerate() {
        let transfer = transfers.get(i + 1).unwrap();
        assert_eq!(transfer.batch_transfer_idx, 2);
        if created_at.is_none() {
            created_at = Some(transfer.created_at);
        } else {
            assert_eq!(created_at, Some(transfer.created_at));
        }
        if updated_at.is_none() {
            updated_at = Some(transfer.updated_at);
        } else {
            assert_eq!(updated_at, Some(transfer.updated_at));
        }
        assert_eq!(transfer.status, TransferStatus::Settled);
        assert_eq!(
            transfer.requested_assignment.as_ref().unwrap(),
            &Assignment::Fungible(*amt)
        );
        assert_eq!(
            transfer.assignments,
            vec![
                Assignment::InflationRight(inflation_change),
                Assignment::Fungible(inflation_amounts[0]),
                Assignment::Fungible(inflation_amounts[1])
            ]
        );
        assert_eq!(transfer.kind, TransferKind::Inflation);
        assert_eq!(transfer.txid.as_ref().unwrap(), &res.txid);
        assert!(transfer.recipient_id.is_some());
        recipient_id_set.insert(&transfer.recipient_id);
        assert!(transfer.receive_utxo.is_some());
        receive_utxo_set.insert(&transfer.receive_utxo);
        assert!(!transfer.change_utxos.is_empty());
        if change_utxos.is_none() {
            change_utxos = Some(transfer.change_utxos.clone());
        } else {
            assert_eq!(change_utxos.as_ref(), Some(&transfer.change_utxos))
        }
        assert!(transfer.expiration_timestamp.is_none());
        assert!(transfer.transport_endpoints.is_empty());
        assert!(transfer.invoice_string.is_none());
        assert!(transfer.consignment_path.is_none());
    }
    assert_eq!(recipient_id_set.len(), inflation_amounts.len());
    assert_eq!(receive_utxo_set.len(), inflation_amounts.len());

    // check balance + remaining inflation rights
    let balance = party.get_asset_balance(&asset.asset_id);
    assert_eq!(
        balance,
        Balance {
            settled: total_issued,
            future: total_issued,
            spendable: total_issued,
        }
    );
    let unspents = party.list_unspents_with_sync(false);
    let inflation_allocations = unspents.iter().flat_map(|u| {
        u.rgb_allocations
            .iter()
            .filter(|a| matches!(a.assignment, Assignment::InflationRight(_)))
    });
    let sum = inflation_allocations
        .map(|a| a.assignment.inflation_amount())
        .sum::<u64>();
    assert_eq!(sum, total_inflatable - total_inflated);

    // send
    let receive_data = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(total_issued),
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
    party.show_unspent_colorings("after send");
    let (transfer, _, _) = party.get_test_transfer_sender(&txid);
    let tte_data = party.db_transfer_transport_endpoints_data(transfer.idx);
    assert_eq!(tte_data.len(), 1);
    let ce = tte_data.first().unwrap();
    assert_eq!(ce.1.endpoint, PROXY_URL);
    assert!(ce.0.used);

    // check balance (no assets left) + remaining inflation rights
    let balance = party.get_asset_balance(&asset.asset_id);
    assert_eq!(
        balance,
        Balance {
            settled: total_issued,
            future: 0,
            spendable: 0,
        }
    );
    let unspents = party.list_unspents(false);
    let inflation_allocations = unspents.iter().flat_map(|u| {
        u.rgb_allocations
            .iter()
            .filter(|a| matches!(a.assignment, Assignment::InflationRight(_)))
    });
    let sum = inflation_allocations
        .map(|a: &RgbAllocation| a.assignment.inflation_amount())
        .sum::<u64>();
    assert_eq!(sum, total_inflatable - total_inflated);

    // transfers progress to status WaitingConfirmations after a refresh (v1.0: the recipient's ACK
    // releases the TX, which it then decrypts and broadcasts)
    rcv_party.wait_for_refresh(None);
    let rcv_transfer = rcv_party.get_test_transfer_recipient(&receive_data.recipient_id);
    let (rcv_transfer_data, _rcv_asset_transfer) = rcv_party.get_test_transfer_data(&rcv_transfer);
    party.wait_for_refresh(Some(&asset.asset_id));
    let (transfer, _, _) = party.get_test_transfer_sender(&txid);
    let (transfer_data, _) = party.get_test_transfer_data(&transfer);
    assert_eq!(
        rcv_transfer_data.status,
        TransferStatus::WaitingConfirmations
    );
    assert_eq!(transfer_data.status, TransferStatus::WaitingConfirmations);

    // asset has been received correctly
    let rcv_assets = rcv_party.list_assets(&[]);
    let ifa_assets = rcv_assets.ifa.unwrap();
    assert_eq!(ifa_assets.len(), 1);
    let rcv_asset = ifa_assets.last().unwrap();
    assert_eq!(rcv_asset.asset_id, asset.asset_id);
    assert_eq!(rcv_asset.ticker.as_deref(), Some(TICKER));
    assert_eq!(rcv_asset.name, NAME);
    assert_eq!(rcv_asset.precision, PRECISION);
    assert_eq!(
        rcv_asset.balance,
        Balance {
            settled: 0,
            future: total_issued,
            spendable: 0,
        }
    );
    assert_eq!(rcv_asset.initial_supply, initial_supply);
    assert_eq!(rcv_asset.max_supply, max_supply);
    assert_eq!(
        rcv_asset.known_circulating_supply,
        initial_supply + total_inflated
    );
    party.show_unspent_colorings("after send refresh 1");

    // transfers progress to status Settled after tx mining + refresh
    mine(false);
    std::thread::sleep(Duration::from_millis(1000)); // make sure updated_at will be at least +1s
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    party.show_unspent_colorings("after send mine + refresh 2");

    // check balance (no assets left) + remaining inflation rights
    let balance = party.get_asset_balance(&asset.asset_id);
    assert_eq!(
        balance,
        Balance {
            settled: 0,
            future: 0,
            spendable: 0,
        }
    );
    let unspents = party.list_unspents(false);
    let inflation_allocations = unspents.iter().flat_map(|u| {
        u.rgb_allocations
            .iter()
            .filter(|a| matches!(a.assignment, Assignment::InflationRight(_)))
    });
    let sum = inflation_allocations
        .map(|a: &RgbAllocation| a.assignment.inflation_amount())
        .sum::<u64>();
    assert_eq!(sum, total_inflatable - total_inflated);

    let rcv_transfer = rcv_party.get_test_transfer_recipient(&receive_data.recipient_id);
    let (rcv_transfer_data, _) = rcv_party.get_test_transfer_data(&rcv_transfer);
    let (transfer, _, _) = party.get_test_transfer_sender(&txid);
    let (transfer_data, _) = party.get_test_transfer_data(&transfer);
    assert_eq!(rcv_transfer_data.status, TransferStatus::Settled);
    assert_eq!(transfer_data.status, TransferStatus::Settled);
    assert!(transfer_data.change_utxos.is_empty());

    let asset_metadata = rcv_party.get_asset_metadata(&asset.asset_id);
    assert_eq!(asset_metadata.initial_supply, initial_supply);
    assert_eq!(asset_metadata.max_supply, max_supply);
    assert_eq!(
        asset_metadata.known_circulating_supply,
        initial_supply + total_inflated
    );

    // check there's no change (sent all)
    assert!(transfer_data.change_utxos.is_empty());

    // exhaust all inflation rights by doing a last call to inflate
    party.create_utxos_default();
    let remaining_inflatable = total_inflatable - total_inflated;
    let last_inflation_amounts = [remaining_inflatable];
    party.inflate(&asset.asset_id, &last_inflation_amounts);
    mine(false);
    party.wait_for_refresh(Some(&asset.asset_id));
    party.show_unspent_colorings("after last inflate mine + refresh");

    // check all inflation rights are exhausted
    let unspents = party.list_unspents(false);
    let inflation_allocations = unspents.iter().flat_map(|u| {
        u.rgb_allocations
            .iter()
            .filter(|a| matches!(a.assignment, Assignment::InflationRight(_)))
    });
    let sum = inflation_allocations
        .map(|a: &RgbAllocation| a.assignment.inflation_amount())
        .sum::<u64>();
    assert_eq!(sum, 0);

    // check balance reflects the last inflate
    let balance = party.get_asset_balance(&asset.asset_id);
    assert_eq!(
        balance,
        Balance {
            settled: remaining_inflatable,
            future: remaining_inflatable,
            spendable: remaining_inflatable,
        }
    );

    // check known circulating supply equals max supply (all rights exhausted)
    let asset_metadata = party.get_asset_metadata(&asset.asset_id);
    assert_eq!(asset_metadata.known_circulating_supply, max_supply);

    // send the last inflated tokens to rcv_wallet to validate the full consignment history,
    // including the inflate transition that had no inflation change
    let receive_data_2 = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(remaining_inflatable),
            recipient_id: receive_data_2.recipient_id.clone(),
            public_key: Some(receive_data_2.public_key.clone()),
            expiration_timestamp: Some(receive_data_2.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid2 = party.send_retry(&recipient_map);
    assert!(!txid2.is_empty());

    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    mine(false);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));

    let rcv_transfer_2 = rcv_party.get_test_transfer_recipient(&receive_data_2.recipient_id);
    let (rcv_transfer_data_2, _) = rcv_party.get_test_transfer_data(&rcv_transfer_2);
    assert_eq!(rcv_transfer_data_2.status, TransferStatus::Settled);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn fail() {
    initialize();

    // === offline tests

    let mut offline_party = {
        let wallet = get_test_wallet(true, None);
        party!(wallet, Online { id: 0 })
    };
    let result = offline_party.wallet.inflate(
        Online { id: 0 },
        s!(""),
        vec![],
        FEE_RATE,
        MIN_CONFIRMATIONS,
    );
    assert_matches!(result, Err(Error::Offline));
    let result = offline_party.wallet.inflate_begin(
        Online { id: 0 },
        s!(""),
        vec![],
        FEE_RATE,
        MIN_CONFIRMATIONS,
        false,
    );
    assert_matches!(result, Err(Error::Offline));
    let result = offline_party.wallet.inflate_end(Online { id: 0 }, s!(""));
    assert_matches!(result, Err(Error::Offline));

    // === online tests

    let max_inflation = 1000;

    let mut party = get_funded_party!();

    let asset_ifa = party.issue_asset_ifa(None, Some(&[max_inflation]), None);

    // don't check inflate input params (checked in _begin/_end sections below)

    // inflate errors
    // - watch-only (_check_xprv)
    let mut wallet_wo = get_test_wallet(false, None);
    let online_wo = wallet_wo.go_online(test_go_online_options(None)).unwrap();
    let mut party_wo = party!(wallet_wo, online_wo);
    let result = party_wo.inflate_result(&asset_ifa.asset_id, &[1]);
    assert_matches!(result, Err(Error::WatchOnly));

    // - wrong online
    let wrong_online = Online { id: 1 };

    // inflate_begin input params
    // - check online is correct
    let good_online = party.online;
    party.online = wrong_online;
    let result = party.inflate_begin_result(&asset_ifa.asset_id, &[1]);
    party.online = good_online;
    assert_matches!(result, Err(Error::CannotChangeOnline));
    // - invalid asset_id
    let result = party.inflate_begin_result("malformed", &[]);
    assert_matches!(result, Err(Error::AssetNotFound { asset_id: _ }));
    // - check empty inflation_amounts
    let result = party.inflate_begin_result(&asset_ifa.asset_id, &[]);
    assert_matches!(result, Err(Error::NoInflationAmounts));
    // - check inflation_amounts sum > u64 max
    let result = party.inflate_begin_result(&asset_ifa.asset_id, &[u64::MAX, 1]);
    assert_matches!(result, Err(Error::TooHighInflationAmounts));
    // - check inflation_amounts sum > max inflation
    let result = party.inflate_begin_result(&asset_ifa.asset_id, &[max_inflation + 1]);
    assert_matches!(
        result,
        Err(Error::InsufficientAssignments {
            asset_id: _,
            available: _
        })
    );
    // - check fee_rate
    //   - low
    let result = party.wallet.inflate_begin(
        party.online,
        asset_ifa.asset_id.clone(),
        vec![1],
        0,
        MIN_CONFIRMATIONS,
        false,
    );
    assert_matches!(result, Err(Error::InvalidFeeRate { details: m }) if m == FEE_MSG_LOW);
    //   - overflow
    let result = party.wallet.inflate_begin(
        party.online,
        asset_ifa.asset_id.clone(),
        vec![1],
        u64::MAX,
        MIN_CONFIRMATIONS,
        false,
    );
    assert_matches!(result, Err(Error::InvalidFeeRate { details: m }) if m == FEE_MSG_OVER);

    // inflate_begin errors
    // - inexistent asset
    let result = party.inflate_begin_result("rgb1nexistent", &[]);
    assert_matches!(result, Err(Error::AssetNotFound { asset_id: _ }));
    // - schema not supported
    create_test_data_dir();
    let bitcoin_network = BitcoinNetwork::Regtest;
    let keys = generate_keys(bitcoin_network, WitnessVersion::Taproot);
    let mut wallet_nia = Wallet::new(
        WalletData {
            data_dir: get_test_data_dir_string(),
            bitcoin_network,
            database_type: DatabaseType::Sqlite,
            max_allocations_per_utxo: MAX_ALLOCATIONS_PER_UTXO,
            supported_schemas: vec![AssetSchema::Nia, AssetSchema::Ifa],
            allow_reckless_schemas: false,
            address_reuse_vanilla: false,
            address_reuse_colored_auto: false,
        },
        SinglesigKeys::from_keys(&keys, None),
    )
    .unwrap();
    let online_nia = wallet_nia
        .go_online(test_go_online_options(Some(ELECTRUM_URL)))
        .unwrap();
    let mut party_nia = party!(wallet_nia, online_nia);
    fund_wallet(party_nia.get_address());
    party_nia.create_utxos_default();
    let receive_data = party_nia.blind_receive();
    let recipient_map = HashMap::from([(
        asset_ifa.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(1),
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
    party_nia.wait_for_refresh(None);
    party.wait_for_refresh(None);
    mine(false);
    party_nia.wait_for_refresh(None);
    party.wait_for_refresh(None);
    let transfer_recv = party_nia.get_test_transfer_recipient(&receive_data.recipient_id);
    let (transfer_send, _, _) = party.get_test_transfer_sender(&txid);
    let (transfer_data_recv, _) = party_nia.get_test_transfer_data(&transfer_recv);
    let (transfer_data_send, _) = party.get_test_transfer_data(&transfer_send);
    assert_eq!(transfer_data_recv.status, TransferStatus::Settled);
    assert_eq!(transfer_data_send.status, TransferStatus::Settled);
    drop(party_nia);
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
    let online_nia = wallet_nia
        .go_online(test_go_online_options(Some(ELECTRUM_URL)))
        .unwrap();
    let mut party_nia = party!(wallet_nia, online_nia);
    let result = party_nia.inflate_begin_result(&asset_ifa.asset_id, &[1]);
    assert_matches!(result, Err(Error::UnsupportedSchema { asset_schema: _ }));
    // - inflation not supported (the match is exhaustive, so that a new schema has to be sorted)
    party.create_utxos_default(); // more UTXOs to have free allocation slots for the issuances
    for schema in AssetSchema::iter() {
        match schema {
            AssetSchema::Ifa => continue,
            AssetSchema::Nia | AssetSchema::Uda | AssetSchema::Cfa | AssetSchema::Bfa => {}
        }
        let asset_id = party.issue_asset_of_schema(schema);
        let result = party.inflate_result(&asset_id, &[200, 42]);
        assert_matches!(result, Err(Error::UnsupportedInflation { asset_schema }) if asset_schema == schema);
    }
    // - inflation amounts (none, zero)
    let result = party.inflate_begin_result(&asset_ifa.asset_id, &[]);
    assert_matches!(result, Err(Error::NoInflationAmounts));
    let result = party.inflate_begin_result(&asset_ifa.asset_id, &[1, 0, 2]);
    assert_matches!(result, Err(Error::InvalidAmountZero));

    // inflate_end input params
    let address = party.get_address();
    let unsigned_psbt = party
        .wallet
        .send_btc_begin(party.online, address, 1000, FEE_RATE, false, true)
        .unwrap();
    let signed_psbt = party.wallet.sign_psbt(unsigned_psbt, None).unwrap();
    // - check online is correct
    let good_online = party.online;
    party.online = wrong_online;
    let result = party.inflate_end_result(&signed_psbt);
    party.online = good_online;
    assert_matches!(result, Err(Error::CannotChangeOnline));
    // - check signed_psbt is valid
    let result = party.inflate_end_result("");
    assert_matches!(result, Err(Error::InvalidPsbt { details: _ }));

    // inflate_end errors
    // - no prior inflate_begin
    party.create_utxos(false, Some(1), None, FEE_RATE, None);
    let unsigned_psbt = party.inflate_begin(&asset_ifa.asset_id, &[1]);
    let signed_psbt = party.wallet.sign_psbt(unsigned_psbt, None).unwrap();
    let psbt_txid = Psbt::from_str(&signed_psbt)
        .unwrap()
        .extract_tx()
        .unwrap()
        .compute_txid()
        .to_string();
    let mut empty_party = get_empty_party!();
    let result = empty_party.inflate_end_result(&signed_psbt);
    assert_matches!(result, Err(Error::UnknownTransfer { txid }) if txid == psbt_txid);
    // - PSBT of another operation
    let unsigned_psbt = party.burn_begin(&asset_ifa.asset_id, 1, None);
    let signed_psbt = party.wallet.sign_psbt(unsigned_psbt, None).unwrap();
    let txid = Psbt::from_str(&signed_psbt)
        .unwrap()
        .unsigned_tx
        .compute_txid()
        .to_string();
    let result = party.inflate_end_result(&signed_psbt);
    assert_matches!(result, Err(Error::WrongOperation { txid: t }) if t == txid);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn begin_end() {
    initialize();

    let mut party = get_funded_party!();
    let asset = party.issue_asset_ifa(None, Some(&[1000]), None);

    // begin does not update backup_info with dry_run=true
    let bak_info_before = party.db_backup_info();
    let _res = party
        .wallet
        .inflate_begin(
            party.online,
            asset.asset_id.clone(),
            vec![1000],
            FEE_RATE,
            MIN_CONFIRMATIONS,
            true,
        )
        .unwrap();
    let bak_info_after = party.db_backup_info();
    assert_eq!(
        bak_info_after.last_operation_timestamp,
        bak_info_before.last_operation_timestamp
    );

    // begin does update backup_info with dry_run=false
    let bak_info_before = party.db_backup_info();
    let res = party
        .wallet
        .inflate_begin(
            party.online,
            asset.asset_id.clone(),
            vec![1000],
            FEE_RATE,
            MIN_CONFIRMATIONS,
            false,
        )
        .unwrap();
    let bak_info_after = party.db_backup_info();
    assert!(bak_info_after.last_operation_timestamp > bak_info_before.last_operation_timestamp);

    let signed_psbt = party.wallet.sign_psbt(res.psbt, None).unwrap();

    // end updates backup_info
    let bak_info_before = party.db_backup_info();
    party.wallet.inflate_end(party.online, signed_psbt).unwrap();
    let bak_info_after = party.db_backup_info();
    assert!(bak_info_after.last_operation_timestamp > bak_info_before.last_operation_timestamp);
}

/// when `dry_run` is `false`, `inflate_begin` persists the operation to DB as `Initiated` with
/// `consignment_hash` set to `None`, which will never change since Inflation doesn't produce a
/// consignment; `inflate_end` must still complete and settle correctly
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn no_dry_run() {
    initialize();

    let mut party = get_funded_party!();
    let asset = party.issue_asset_ifa(None, Some(&[1000]), None);

    let inflation_amount = 500;
    let res = party
        .wallet
        .inflate_begin(
            party.online,
            asset.asset_id.clone(),
            vec![inflation_amount],
            FEE_RATE,
            MIN_CONFIRMATIONS,
            false,
        )
        .unwrap();
    let batch_transfer_idx = res.batch_transfer_idx.unwrap();

    let signed_psbt = party.wallet.sign_psbt(res.psbt, None).unwrap();
    let end_res = party.wallet.inflate_end(party.online, signed_psbt).unwrap();
    assert_eq!(end_res.batch_transfer_idx, batch_transfer_idx);

    // settle
    mine(false);
    assert!(party.refresh_asset(&asset.asset_id));

    let total_issued = AMOUNT + inflation_amount;
    let balance = party.get_asset_balance(&asset.asset_id);
    assert_eq!(
        balance,
        Balance {
            settled: total_issued,
            future: total_issued,
            spendable: total_issued,
        }
    );

    let transfers = party.list_transfers(Some(&asset.asset_id));
    let transfer = transfers.last().unwrap();
    assert_eq!(transfer.status, TransferStatus::Settled);
    assert_eq!(transfer.kind, TransferKind::Inflation);
    assert_eq!(transfer.txid.as_ref().unwrap(), &end_res.txid);
    // inflation never produces a consignment; consignment_hash correctly stays None
    assert!(transfer.consignment_path.is_none());
}

/// An inflation ended again (e.g. retried after a crash) is completed only while it's still
/// initiated: one that has failed or already been ended must not be broadcast again nor have its
/// status changed.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn end_after_fail_or_end() {
    initialize();

    let mut party = get_funded_party!();
    let asset = party.issue_asset_ifa(None, Some(&[1000]), None);

    // begin an inflation and sign its PSBT
    let begin = |party: &mut SinglesigParty| {
        let res = party
            .wallet
            .inflate_begin(
                party.online,
                asset.asset_id.clone(),
                vec![1000],
                FEE_RATE,
                MIN_CONFIRMATIONS,
                false,
            )
            .unwrap();
        let signed_psbt = party.wallet.sign_psbt(res.psbt, None).unwrap();
        let txid = Psbt::from_str(&signed_psbt)
            .unwrap()
            .unsigned_tx
            .compute_txid()
            .to_string();
        (res.batch_transfer_idx.unwrap(), txid, signed_psbt)
    };

    // a failed inflation is not ended
    let (batch_transfer_idx, txid, signed_psbt) = begin(&mut party);
    assert!(party.fail_transfers_single(batch_transfer_idx));
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::Failed));
    let result = party.inflate_end_result(&signed_psbt);
    assert_matches!(result, Err(Error::CannotEndTransfer { txid: t }) if t == txid);
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::Failed));

    // an ended inflation is not ended again
    let (_, txid, signed_psbt) = begin(&mut party);
    party.inflate_end_result(&signed_psbt).unwrap();
    mine(false);
    party.wait_for_transfer_status_sender(None, &txid, TransferStatus::Settled);
    let result = party.inflate_end_result(&signed_psbt);
    assert_matches!(result, Err(Error::CannotEndTransfer { txid: t }) if t == txid);
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::Settled));
}

/// An inflation doesn't spend the inflation rights rejected by the asset's reject list: it selects
/// other inputs to make up for them, failing if there aren't enough.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn ifa_reject_list() {
    initialize();

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let list_name = "reject_inflate.list";
    write_opouts_to_reject_list(list_name, &[]);
    let asset = party.issue_asset_ifa(
        Some(&[AMOUNT]),
        Some(&[AMOUNT_INFLATION]),
        Some(format!("http://localhost:8140/lists/{list_name}")),
    );

    // the receiver gets two inflation rights, the first of which is then rejected
    let inflation_rejected = 60;
    let inflation_allowed = 40;
    let txid_rejected = send_and_settle(
        &mut party,
        &mut rcv_party,
        &asset.asset_id,
        Assignment::InflationRight(inflation_rejected),
    );
    send_and_settle(
        &mut party,
        &mut rcv_party,
        &asset.asset_id,
        Assignment::InflationRight(inflation_allowed),
    );
    let opouts = rcv_party.extract_opouts_from_transfer(&asset.asset_id, &txid_rejected);
    assert_eq!(opouts.len(), 1);
    write_opouts_to_reject_list(list_name, &[opouts[0].to_string()]);

    // an inflation only the rejected right could cover fails
    let result = rcv_party.inflate_result(&asset.asset_id, &[inflation_allowed + 1]);
    assert_matches!(
        result,
        Err(Error::InsufficientAssignments { asset_id: ref t, .. }) if t == &asset.asset_id
    );

    // an inflation the allowed right covers spends it, leaving the rejected one out
    let inflation_amount = 30;
    let res = rcv_party.inflate(&asset.asset_id, &[inflation_amount]);
    mine(false);
    assert!(rcv_party.refresh_asset(&asset.asset_id));
    assert!(rcv_party.check_test_transfer_status_sender(&res.txid, TransferStatus::Settled));
    let allocations: Vec<Assignment> = rcv_party
        .list_unspents(false)
        .iter()
        .flat_map(|u| &u.rgb_allocations)
        .filter(|a| a.asset_id.as_deref() == Some(&asset.asset_id))
        .map(|a| a.assignment.clone())
        .collect();
    let mut inflation_rights: Vec<u64> = allocations
        .iter()
        .filter_map(|a| match a {
            Assignment::InflationRight(amt) => Some(*amt),
            _ => None,
        })
        .collect();
    inflation_rights.sort();
    assert_eq!(
        inflation_rights,
        vec![inflation_allowed - inflation_amount, inflation_rejected]
    );
    assert!(allocations.contains(&Assignment::Fungible(inflation_amount)));
}
