use super::*;

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn success() {
    initialize();

    let amount: u64 = 66;
    // allow operations expiring within seconds
    MOCK_CLOCK_SKEW_MARGIN.replace(Some(1));
    let expiration_secs = 60i64;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // issue
    let asset = party.issue_asset_nia(None);
    let transfers = party.list_transfers(Some(&asset.asset_id));
    assert_eq!(transfers.len(), 1);
    assert_eq!(transfers.first().unwrap().kind, TransferKind::Issuance);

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
    let expiration_timestamp = (now().unix_timestamp() + expiration_secs) as u64;
    let bak_info_before = party.db_backup_info();
    let operation_result = party.send(recipient_map, FEE_RATE, Some(expiration_timestamp));
    let bak_info_after = party.db_backup_info();
    let txid = operation_result.txid;
    assert!(bak_info_after.last_operation_timestamp > bak_info_before.last_operation_timestamp);
    assert!(!txid.is_empty());
    let (transfer, _, _) = party.get_test_transfer_sender(&txid);
    let tte_data = party.db_transfer_transport_endpoints_data(transfer.idx);
    // v1.0: outgoing transfers also store the sender's own proxy endpoint, so filter to the used
    // (recipient) one
    let used_tte: Vec<_> = tte_data.iter().filter(|(t, _)| t.used).collect();
    assert_eq!(used_tte.len(), 1);
    let ce = used_tte.first().unwrap();
    assert_eq!(ce.1.endpoint, PROXY_URL);
    assert!(ce.0.used);
    let (transfer_data, _) = party.get_test_transfer_data(&transfer);
    assert_eq!(
        transfer_data.expiration_timestamp,
        Some(expiration_timestamp as i64)
    );

    let rcv_transfer = rcv_party.get_test_transfer_recipient(&receive_data.recipient_id);
    let (rcv_transfer_data, rcv_asset_transfer) = rcv_party.get_test_transfer_data(&rcv_transfer);
    let (transfer, _, send_batch_transfer) = party.get_test_transfer_sender(&txid);
    let (transfer_data, asset_transfer) = party.get_test_transfer_data(&transfer);
    let (_, rcv_batch_transfer) = rcv_party.get_test_transfer_related(&rcv_transfer);

    // ack is None
    assert_eq!(rcv_transfer.ack, None);
    assert_eq!(transfer.ack, None);
    // amount is set only for the sender
    assert_eq!(rcv_transfer.requested_assignment, Some(Assignment::Any));
    assert_eq!(
        transfer.requested_assignment,
        Some(Assignment::Fungible(amount))
    );
    // recipient_id is set
    assert_eq!(
        rcv_transfer.recipient_id,
        Some(receive_data.recipient_id.clone())
    );
    assert_eq!(
        transfer.recipient_id,
        Some(receive_data.recipient_id.clone())
    );
    // incoming
    assert!(rcv_batch_transfer.incoming);
    assert!(!send_batch_transfer.incoming);

    // only the sender has change UTXOs
    assert!(rcv_transfer_data.change_utxos.is_empty());
    assert!(!transfer_data.change_utxos.is_empty());
    // create and update timestamps are the same
    assert_eq!(rcv_transfer_data.created_at, rcv_transfer_data.updated_at);
    // transfer is incoming for receiver and outgoing for sender
    assert_eq!(rcv_transfer_data.kind, TransferKind::ReceiveBlind);
    assert_eq!(transfer_data.kind, TransferKind::Send);
    // transfers start in WaitingCounterparty status
    assert_eq!(
        rcv_transfer_data.status,
        TransferStatus::WaitingCounterparty
    );
    assert_eq!(transfer_data.status, TransferStatus::WaitingCounterparty);
    // txid is set only for the sender
    assert_eq!(rcv_transfer_data.txid, None);
    assert_eq!(transfer_data.txid, Some(txid.clone()));
    // received UTXO is set only for the receiver
    assert!(rcv_transfer_data.receive_utxo.is_some());
    assert!(transfer_data.receive_utxo.is_none());

    // asset id is set only for the sender
    assert!(rcv_asset_transfer.asset_id.is_none());
    assert_eq!(asset_transfer.asset_id, Some(asset.asset_id.clone()));
    // transfers are user-driven on both sides
    assert!(rcv_asset_transfer.user_driven);
    assert!(asset_transfer.user_driven);

    // transfers progress to status WaitingConfirmations after a refresh (v1.0: the recipient's ACK
    // releases the TX, which it then decrypts and broadcasts)
    std::thread::sleep(Duration::from_millis(1000)); // make sure updated_at will be at least +1s
    rcv_party.wait_for_refresh(None);
    let rcv_transfer = rcv_party.get_test_transfer_recipient(&receive_data.recipient_id);
    let (rcv_transfer_data, rcv_asset_transfer) = rcv_party.get_test_transfer_data(&rcv_transfer);
    party.wait_for_refresh(Some(&asset.asset_id));
    let (transfer, _, _) = party.get_test_transfer_sender(&txid);
    let (transfer_data, _) = party.get_test_transfer_data(&transfer);

    assert_eq!(
        rcv_transfer_data.status,
        TransferStatus::WaitingConfirmations
    );
    assert_eq!(transfer_data.status, TransferStatus::WaitingConfirmations);
    // ack is now true on the sender side
    assert_eq!(transfer.ack, Some(true));
    // amount is now set on the receiver side
    assert_eq!(
        rcv_transfer_data.assignments,
        vec![Assignment::Fungible(amount)]
    );
    // asset id is now set on the receiver side
    assert_eq!(rcv_asset_transfer.asset_id, Some(asset.asset_id.clone()));
    // update timestamp has been updated
    let rcv_updated_at = rcv_transfer_data.updated_at;
    let updated_at = transfer_data.updated_at;
    assert!(rcv_updated_at > rcv_transfer_data.created_at);
    assert!(updated_at > transfer_data.created_at);

    // asset has been received correctly
    let rcv_assets = rcv_party.list_assets(&[]);
    let nia_assets = rcv_assets.nia.unwrap();
    let cfa_assets = rcv_assets.cfa.unwrap();
    assert_eq!(nia_assets.len(), 1);
    assert_eq!(cfa_assets.len(), 0);
    let rcv_asset = nia_assets.last().unwrap();
    assert_eq!(rcv_asset.asset_id, asset.asset_id);
    assert_eq!(rcv_asset.ticker, TICKER);
    assert_eq!(rcv_asset.name, NAME);
    assert_eq!(rcv_asset.precision, PRECISION);
    assert_eq!(
        rcv_asset.balance,
        Balance {
            settled: 0,
            future: amount,
            spendable: 0,
        }
    );

    // transfers progress to status Settled after tx mining + refresh
    mine(false);
    std::thread::sleep(Duration::from_millis(1000)); // make sure updated_at will be at least +1s
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));

    let rcv_transfer = rcv_party.get_test_transfer_recipient(&receive_data.recipient_id);
    let (rcv_transfer_data, _) = rcv_party.get_test_transfer_data(&rcv_transfer);
    let (transfer, _, _) = party.get_test_transfer_sender(&txid);
    let (transfer_data, _) = party.get_test_transfer_data(&transfer);
    assert_eq!(rcv_transfer_data.status, TransferStatus::Settled);
    assert_eq!(transfer_data.status, TransferStatus::Settled);
    // update timestamp has been updated
    assert!(rcv_transfer_data.updated_at > rcv_updated_at);
    assert!(transfer_data.updated_at > updated_at);

    // change is unspent once transfer is Settled
    let unspents = party.list_unspents(true);
    let change_unspent = unspents
        .into_iter()
        .find(|u| transfer_data.change_utxos.contains(&u.utxo.outpoint));
    assert!(change_unspent.is_some());

    // more transport endpoints than allowed, to check the ones that can't be used are skipped
    MOCK_MAX_TRANSPORT_ENDPOINTS.replace(Some(3));

    // send, ignoring rgbhttpjsonrpc transport endpoints with non-compliant APIs or unsupported
    // protocol version
    let transport_endpoints = vec![
        format!("rpc://{PROXY_HOST_MOD_API}"),
        format!("rpc://{PROXY_HOST_MOD_PROTO}"),
        format!("rpc://{PROXY_HOST}"),
    ];
    let receive_data_api_proto =
        rcv_party.blind_receive_with_endpoints(None, transport_endpoints.clone());
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount),
            recipient_id: receive_data_api_proto.recipient_id.clone(),
            public_key: Some(receive_data_api_proto.public_key.clone()),
            expiration_timestamp: Some(receive_data_api_proto.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints,
        }],
    )]);
    let unspents = party.list_unspents(false);
    let unspents_color_count_before = unspents.iter().filter(|u| u.utxo.colorable).count();
    let txid = party.send_retry(&recipient_map);
    assert!(!txid.is_empty());
    let (transfer, _, _) = party.get_test_transfer_sender(&txid);
    let tte_data = party.db_transfer_transport_endpoints_data(transfer.idx);
    assert_eq!(tte_data.len(), 3);
    let mut tte_data_iter = tte_data.iter();
    let (ce_0, ce_1, ce_2) = (
        &tte_data_iter.next().unwrap(),
        &tte_data_iter.next().unwrap(),
        &tte_data_iter.next().unwrap(),
    );
    assert_eq!(ce_0.1.endpoint, PROXY_URL_MOD_API);
    assert_eq!(ce_1.1.endpoint, PROXY_URL_MOD_PROTO);
    assert_eq!(ce_2.1.endpoint, PROXY_URL);
    assert!(!ce_0.0.used);
    assert!(!ce_1.0.used);
    assert!(ce_2.0.used);
    let transfer_id = transfer.proxy_transfer_id.clone().unwrap();
    let proxy_client_mod_api = get_proxy_client(Some(PROXY_URL_MOD_API));
    let consignment = proxy_client_mod_api.get_consignment(&transfer_id).unwrap();
    assert!(consignment.error.is_some());
    let proxy_client_mod_proto = get_proxy_client(Some(PROXY_URL_MOD_PROTO));
    let consignment = proxy_client_mod_proto
        .get_consignment(&transfer_id)
        .unwrap();
    assert!(consignment.error.is_some());
    let proxy_client = get_proxy_client(Some(PROXY_URL));
    let consignment = proxy_client.get_consignment(&transfer_id).unwrap();
    assert!(consignment.result.is_some());
    // settle transfer
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    mine(false);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    let rcv_transfer = rcv_party.get_test_transfer_recipient(&receive_data_api_proto.recipient_id);
    let (rcv_transfer_data, _) = rcv_party.get_test_transfer_data(&rcv_transfer);
    let (transfer, _, _) = party.get_test_transfer_sender(&txid);
    let (transfer_data, _) = party.get_test_transfer_data(&transfer);
    assert_eq!(rcv_transfer_data.status, TransferStatus::Settled);
    assert_eq!(transfer_data.status, TransferStatus::Settled);
    let unspents = party.list_unspents(false);
    let unspents_color_count_after = unspents.iter().filter(|u| u.utxo.colorable).count();
    assert_eq!(unspents_color_count_after, unspents_color_count_before);

    // send, ignoring invalid or unreachable rpc transport endpoints and using a fee
    // rate that requires additional inputs be added to cover fee costs
    let transport_endpoints = vec![
        format!("rpc://{PROXY_HOST_MOD_PROTO}"),
        "rpc://127.6.6.6:7777/json-rpc".to_string(),
        format!("rpc://{PROXY_HOST}"),
    ];
    let receive_data_invalid_unreachable = rcv_party.blind_receive_with_endpoints(
        None,
        transport_endpoints.clone().into_iter().skip(1).collect(),
    );
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount),
            recipient_id: receive_data_invalid_unreachable.recipient_id.clone(),
            public_key: Some(receive_data_invalid_unreachable.public_key.clone()),
            expiration_timestamp: Some(receive_data_invalid_unreachable.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints,
        }],
    )]);
    let unspents = party.list_unspents(false);
    let unspents_color_count_before = unspents.iter().filter(|u| u.utxo.colorable).count();
    let txid = party.send(recipient_map, 7, None).txid;
    assert!(!txid.is_empty());
    let (transfer, _, _) = party.get_test_transfer_sender(&txid);
    let tte_data = party.db_transfer_transport_endpoints_data(transfer.idx);
    assert_eq!(tte_data.len(), 3);
    let mut tte_data_iter = tte_data.iter();
    let (ce_0, ce_1, ce_2) = (
        &tte_data_iter.next().unwrap(),
        &tte_data_iter.next().unwrap(),
        &tte_data_iter.next().unwrap(),
    );
    assert_eq!(ce_0.1.endpoint, PROXY_URL_MOD_PROTO);
    assert_eq!(ce_1.1.endpoint, "http://127.6.6.6:7777/json-rpc");
    assert_eq!(ce_2.1.endpoint, PROXY_URL);
    assert!(!ce_0.0.used);
    assert!(!ce_1.0.used);
    assert!(ce_2.0.used);
    let transfer_id = transfer.proxy_transfer_id.clone().unwrap();
    let consignment = proxy_client_mod_proto
        .get_consignment(&transfer_id)
        .unwrap();
    assert!(consignment.error.is_some());
    let consignment = proxy_client.get_consignment(&transfer_id).unwrap();
    assert!(consignment.result.is_some());
    // settle transfer
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    mine(false);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    let (transfer, _, _) = party.get_test_transfer_sender(&txid);
    let (transfer_data, _) = party.get_test_transfer_data(&transfer);
    assert_eq!(transfer_data.status, TransferStatus::Settled);
    let unspents = party.list_unspents(false);
    let unspents_color_count_after = unspents.iter().filter(|u| u.utxo.colorable).count();
    assert_eq!(unspents_color_count_after, unspents_color_count_before - 2);
    MOCK_MAX_TRANSPORT_ENDPOINTS.replace(None);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn encryption_variants() {
    initialize();

    let amount: u64 = AMOUNT_SMALL;

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let asset = party.issue_asset_nia(None);

    // (recipient encryption preference, whether the consignment stored on the proxy must be encrypted)
    for (encryption, expect_encrypted) in [
        (Encryption::Required, true),
        (Encryption::Unsupported, false),
    ] {
        let receive_data = rcv_party
            .wallet
            .blind_receive(
                Some(rcv_party.online),
                None,
                Assignment::Any,
                ReceiveAmountPolicy::Whatever,
                default_rcv_expiration(),
                TRANSPORT_ENDPOINTS.clone(),
                MIN_CONFIRMATIONS,
                Some(encryption),
                None,
            )
            .unwrap();
        let recipient_map = HashMap::from([(
            asset.asset_id.clone(),
            vec![Recipient {
                assignment: Assignment::Fungible(amount),
                recipient_id: receive_data.recipient_id.clone(),
                public_key: Some(receive_data.public_key.clone()),
                expiration_timestamp: Some(receive_data.expiration_timestamp),
                encryption,
                witness_data: None,
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            }],
        )]);
        let txid = party.send(recipient_map, FEE_RATE, None).txid;
        assert!(!txid.is_empty());

        // the consignment stored on the proxy carries the encryption version prefix (0x01) only when
        // the recipient's preference is not Unsupported (Required/Optional encrypt, Unsupported posts
        // cleartext)
        let consignment_b64 = get_proxy_client(Some(PROXY_URL))
            .get_consignment(&party.transfer_id_sender(&txid))
            .unwrap()
            .result
            .unwrap()
            .consignment;
        let consignment_bytes = general_purpose::STANDARD.decode(&consignment_b64).unwrap();
        let is_encrypted = consignment_bytes.first() == Some(&ENC_VERSION);
        assert_eq!(
            is_encrypted, expect_encrypted,
            "unexpected on-proxy encryption for {encryption:?}"
        );

        // the transfer settles end-to-end, proving the recipient reads the consignment with the
        // matching scheme (decrypt for Required, raw for Unsupported)
        rcv_party.wait_for_refresh(None);
        party.wait_for_refresh(Some(&asset.asset_id));
        mine(false);
        rcv_party.wait_for_transfer_status_recipient(
            None,
            &receive_data.recipient_id,
            TransferStatus::Settled,
        );
        party.wait_for_transfer_status_sender(
            Some(&asset.asset_id),
            &txid,
            TransferStatus::Settled,
        );
    }
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn spend_all() {
    initialize();

    // wallets
    let mut party = get_funded_noutxo_party!();
    let mut rcv_party = get_funded_party!();
    party.create_utxos(false, Some(1), None, FEE_RATE, None);

    // issue
    let asset = party.issue_asset_nia(None);
    let asset_extra = party.issue_asset_cfa(Some(&[AMOUNT * 2]), Some(FILE_STR.to_string()));

    // check both assets are allocated to the same UTXO
    let unspents = party.list_unspents(true);
    let unspents_with_rgb_allocations: Vec<Unspent> = unspents
        .into_iter()
        .filter(|u| !u.rgb_allocations.is_empty())
        .collect();
    assert_eq!(unspents_with_rgb_allocations.len(), 1);
    let allocation_asset_ids: Vec<String> = unspents_with_rgb_allocations
        .first()
        .unwrap()
        .rgb_allocations
        .clone()
        .into_iter()
        .map(|a| a.asset_id.unwrap_or_else(|| s!("")))
        .collect();
    assert!(allocation_asset_ids.contains(&asset.asset_id));
    assert!(allocation_asset_ids.contains(&asset_extra.asset_id));

    // send
    party.create_utxos(false, Some(1), None, FEE_RATE, None);
    let receive_data = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(AMOUNT),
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

    let rcv_transfer = rcv_party.get_test_transfer_recipient(&receive_data.recipient_id);
    let (rcv_transfer_data, rcv_asset_transfer) = rcv_party.get_test_transfer_data(&rcv_transfer);
    let (transfers, asset_transfers, _) = party.get_test_transfers_sender(&txid);
    let transfers_for_asset = transfers.get(&asset.asset_id).unwrap();
    assert_eq!(transfers_for_asset.len(), 1);
    let transfer = transfers_for_asset.first().unwrap();
    let (transfer_data, _) = party.get_test_transfer_data(transfer);
    assert_eq!(asset_transfers.len(), 2);
    let asset_transfer = asset_transfers
        .iter()
        .find(|a| a.asset_id == Some(asset.asset_id.clone()))
        .unwrap();
    let asset_extra_asset_transfer = asset_transfers
        .iter()
        .find(|a| a.asset_id == Some(asset_extra.asset_id.clone()))
        .unwrap();

    // no change UTXOs (the sender has no asset change)
    assert!(rcv_transfer_data.change_utxos.is_empty());
    assert!(transfer_data.change_utxos.is_empty());
    // transfers start in WaitingCounterparty status
    assert_eq!(
        rcv_transfer_data.status,
        TransferStatus::WaitingCounterparty
    );
    assert_eq!(transfer_data.status, TransferStatus::WaitingCounterparty);

    // asset transfers are user-driven on both sides
    assert!(rcv_asset_transfer.user_driven);
    assert!(asset_transfer.user_driven);
    // asset_extra asset transfer is not user driven
    assert!(!asset_extra_asset_transfer.user_driven);

    // transfers progress to status WaitingConfirmations after a refresh
    rcv_party.wait_for_refresh(None);

    let rcv_transfer = rcv_party.get_test_transfer_recipient(&receive_data.recipient_id);
    let (rcv_transfer_data, _) = rcv_party.get_test_transfer_data(&rcv_transfer);
    party.wait_for_refresh(Some(&asset.asset_id));
    let (transfers, _, _) = party.get_test_transfers_sender(&txid);
    let transfers_for_asset = transfers.get(&asset.asset_id).unwrap();
    assert_eq!(transfers_for_asset.len(), 1);
    let transfer = transfers_for_asset.first().unwrap();
    let (transfer_data, _) = party.get_test_transfer_data(transfer);
    assert_eq!(
        rcv_transfer_data.status,
        TransferStatus::WaitingConfirmations
    );
    assert_eq!(transfer_data.status, TransferStatus::WaitingConfirmations);

    // transfers progress to status Settled after tx mining + refresh
    mine(false);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));

    let rcv_transfer = rcv_party.get_test_transfer_recipient(&receive_data.recipient_id);
    let (rcv_transfer_data, _) = rcv_party.get_test_transfer_data(&rcv_transfer);
    let (transfers, _, _) = party.get_test_transfers_sender(&txid);
    let transfers_for_asset = transfers.get(&asset.asset_id).unwrap();
    assert_eq!(transfers_for_asset.len(), 1);
    let transfer = transfers_for_asset.first().unwrap();
    let (transfer_data, _) = party.get_test_transfer_data(transfer);
    assert_eq!(rcv_transfer_data.status, TransferStatus::Settled);
    assert_eq!(transfer_data.status, TransferStatus::Settled);

    // check the completely spent asset doesn't show up in unspents anymore
    let unspents = party.list_unspents(true);
    let found = unspents.iter().any(|u| {
        u.rgb_allocations
            .iter()
            .any(|a| a.asset_id == Some(asset.asset_id.clone()))
    });
    assert!(!found);
    // check the extra asset shows up in unspents
    let unspents = party.list_unspents(true);
    let found = unspents.iter().any(|u| {
        u.rgb_allocations
            .iter()
            .any(|a| a.asset_id == Some(asset_extra.asset_id.clone()))
    });
    assert!(found);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn send_twice_success() {
    initialize();

    let amount_1: u64 = 66;
    let amount_2: u64 = 33;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // issue
    let asset = party.issue_asset_nia(None);

    //
    // 1st transfer
    //

    // send
    let receive_data_1 = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount_1),
            recipient_id: receive_data_1.recipient_id.clone(),
            public_key: Some(receive_data_1.public_key.clone()),
            expiration_timestamp: Some(receive_data_1.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid_1 = party.send_retry(&recipient_map);
    assert!(!txid_1.is_empty());

    // take transfers from WaitingCounterparty to Settled
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    mine(false);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));

    // transfer 1 checks
    let rcv_transfer = rcv_party.get_test_transfer_recipient(&receive_data_1.recipient_id);
    let (rcv_transfer_data, _) = rcv_party.get_test_transfer_data(&rcv_transfer);
    let (transfer, _, _) = party.get_test_transfer_sender(&txid_1);
    let (transfer_data, _) = party.get_test_transfer_data(&transfer);
    assert_eq!(
        rcv_transfer_data.assignments,
        vec![Assignment::Fungible(amount_1)]
    );
    assert_eq!(
        transfer_data.assignments,
        vec![Assignment::Fungible(AMOUNT - amount_1)]
    );
    assert_eq!(rcv_transfer_data.status, TransferStatus::Settled);
    assert_eq!(transfer_data.status, TransferStatus::Settled);

    let unspents = party.list_unspents(true);
    let change_unspent = unspents
        .into_iter()
        .find(|u| transfer_data.change_utxos.contains(&u.utxo.outpoint))
        .unwrap();
    let change_allocations = change_unspent.rgb_allocations;
    assert_eq!(change_allocations.len(), 1);
    assert_eq!(
        change_allocations.first().unwrap().assignment,
        Assignment::Fungible(AMOUNT - amount_1)
    );

    //
    // 2nd transfer
    //

    // send
    let receive_data_2 = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount_2),
            recipient_id: receive_data_2.recipient_id.clone(),
            public_key: Some(receive_data_2.public_key.clone()),
            expiration_timestamp: Some(receive_data_2.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid_2 = party.send_retry(&recipient_map);
    assert!(!txid_2.is_empty());

    // take transfers from WaitingCounterparty to Settled
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    mine(false);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));

    // transfer 2 checks
    let rcv_transfer = rcv_party.get_test_transfer_recipient(&receive_data_2.recipient_id);
    let (rcv_transfer_data, _) = rcv_party.get_test_transfer_data(&rcv_transfer);
    let (transfer, _, _) = party.get_test_transfer_sender(&txid_2);
    let (transfer_data, _) = party.get_test_transfer_data(&transfer);
    assert_eq!(
        rcv_transfer_data.assignments,
        vec![Assignment::Fungible(amount_2)]
    );
    assert_eq!(
        transfer_data.assignments,
        vec![Assignment::Fungible(AMOUNT - amount_1 - amount_2)]
    );
    assert_eq!(rcv_transfer_data.status, TransferStatus::Settled);
    assert_eq!(transfer_data.status, TransferStatus::Settled);

    let unspents = party.list_unspents(true);
    let change_unspent = unspents
        .into_iter()
        .find(|u| transfer_data.change_utxos.contains(&u.utxo.outpoint))
        .unwrap();
    let change_allocations = change_unspent.rgb_allocations;
    assert_eq!(change_allocations.len(), 1);
    assert_eq!(
        change_allocations.first().unwrap().assignment,
        Assignment::Fungible(AMOUNT - amount_1 - amount_2)
    );
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn send_extra_success() {
    initialize();

    let supply_nia = AMOUNT;
    let supply_cfa = AMOUNT * 2;
    let amount_1: u64 = 66;
    let amount_2: u64 = 22;
    let amount_3: u64 = 7;
    let amount_4: u64 = 3;
    let amount_5: u64 = amount_1 + amount_2;

    // wallets
    let mut party_1 = get_funded_noutxo_party!();
    let mut party_2 = get_funded_noutxo_party!();

    // start with 1 UTXO only so blind receives all use the same one
    party_1.create_utxos(true, Some(1), None, FEE_RATE, None);
    party_2.create_utxos(true, Some(1), None, FEE_RATE, None);

    // issue
    let asset_nia = party_1.issue_asset_nia(None);
    let asset_cfa = party_1.issue_asset_cfa(Some(&[supply_cfa]), None);

    // check both assets are allocated to the same UTXO
    let unspents = party_1.list_unspents(true);
    let unspents_with_rgb_allocations: Vec<Unspent> = unspents
        .into_iter()
        .filter(|u| !u.rgb_allocations.is_empty())
        .collect();
    assert_eq!(unspents_with_rgb_allocations.len(), 1);
    let allocation_asset_ids: Vec<String> = unspents_with_rgb_allocations
        .first()
        .unwrap()
        .rgb_allocations
        .clone()
        .into_iter()
        .map(|a| a.asset_id.unwrap_or_else(|| s!("")))
        .collect();
    assert!(allocation_asset_ids.contains(&asset_nia.asset_id));
    assert!(allocation_asset_ids.contains(&asset_cfa.asset_id));
    party_1.show_unspent_colorings("wallet 1 after issuance");

    //
    // 1st transfer, asset_nia: wallet 1 > wallet 2
    //

    // send
    println!("\n=== send 1");
    let receive_data_1 = party_2.blind_receive();
    let recipient_map = HashMap::from([(
        asset_nia.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount_1),
            recipient_id: receive_data_1.recipient_id.clone(),
            public_key: Some(receive_data_1.public_key.clone()),
            expiration_timestamp: Some(receive_data_1.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid_1 = party_1.send_retry(&recipient_map);
    assert!(!txid_1.is_empty());
    party_1.show_unspent_colorings("wallet 1 after send 1, WaitingCounterparty");

    // take transfers from WaitingCounterparty to Settled
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(None);
    mine(false);
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(None);

    // transfer 1 checks
    let transfers_w1 = party_1.list_transfers(Some(&asset_nia.asset_id));
    let transfer_w1 = transfers_w1.last().unwrap();
    let transfers_w2 = party_2.list_transfers(Some(&asset_nia.asset_id));
    let transfer_w2 = transfers_w2.last().unwrap();
    // transfers data
    assert_eq!(transfer_w1.status, TransferStatus::Settled);
    assert_eq!(
        transfer_w1.requested_assignment,
        Some(Assignment::Fungible(amount_1))
    );
    assert_eq!(
        transfer_w1.assignments,
        vec![Assignment::Fungible(supply_nia - amount_1)]
    );
    assert_eq!(transfer_w1.kind, TransferKind::Send);
    assert_eq!(transfer_w2.status, TransferStatus::Settled);
    assert_eq!(transfer_w2.requested_assignment, Some(Assignment::Any));
    assert_eq!(
        transfer_w2.assignments,
        vec![Assignment::Fungible(amount_1)]
    );
    assert_eq!(transfer_w2.kind, TransferKind::ReceiveBlind);
    // check balances
    let balance_nia_w1 = party_1.get_asset_balance(&asset_nia.asset_id);
    let balance_cfa_w1 = party_1.get_asset_balance(&asset_cfa.asset_id);
    assert_eq!(balance_nia_w1.settled, supply_nia - amount_1);
    assert_eq!(balance_cfa_w1.settled, supply_cfa);
    let balance_nia_w2 = party_2.get_asset_balance(&asset_nia.asset_id);
    assert_eq!(balance_nia_w2.settled, amount_1);
    // sender change
    let [change_utxo]: [Outpoint; 1] = transfer_w1.change_utxos.clone().try_into().unwrap();
    let unspents = party_1.list_unspents(true);
    let change_unspent = unspents
        .into_iter()
        .find(|u| u.utxo.outpoint == change_utxo)
        .unwrap();
    let change_allocations = change_unspent.rgb_allocations;
    assert_eq!(change_allocations.len(), 2);
    let ca_a1 = change_allocations
        .iter()
        .find(|a| a.asset_id == Some(asset_nia.asset_id.clone()))
        .unwrap();
    let ca_a2 = change_allocations
        .iter()
        .find(|a| a.asset_id == Some(asset_cfa.asset_id.clone()))
        .unwrap();
    assert_eq!(
        ca_a1.assignment,
        Assignment::Fungible(supply_nia - amount_1)
    );
    assert_eq!(ca_a1.asset_id, Some(asset_nia.asset_id.clone()));
    assert!(ca_a1.settled);
    assert_eq!(ca_a2.assignment, Assignment::Fungible(supply_cfa));
    assert_eq!(ca_a2.asset_id, Some(asset_cfa.asset_id.clone()));
    assert!(ca_a2.settled);

    //
    // 2nd transfer, asset_nia: wallet 1 > wallet 2 (re-using the same recipient UTXO)
    //

    let receive_data_1b = party_2.blind_receive();
    println!("\n=== send 2");
    let recipient_map = HashMap::from([(
        asset_nia.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount_2),
            recipient_id: receive_data_1b.recipient_id.clone(),
            public_key: Some(receive_data_1b.public_key.clone()),
            expiration_timestamp: Some(receive_data_1b.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid_2 = party_1.send_retry(&recipient_map);
    assert!(!txid_2.is_empty());
    party_1.show_unspent_colorings("wallet 1 after send 2, WaitingCounterparty");

    // take transfers from WaitingCounterparty to Settled
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(None);
    mine(false);
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(None);

    // transfer 2 checks
    let transfers_w1 = party_1.list_transfers(Some(&asset_nia.asset_id));
    let transfer_w1 = transfers_w1.last().unwrap();
    let transfers_w2 = party_2.list_transfers(Some(&asset_nia.asset_id));
    let transfer_w2 = transfers_w2.last().unwrap();
    // transfers data
    assert_eq!(transfer_w1.status, TransferStatus::Settled);
    assert_eq!(
        transfer_w1.requested_assignment,
        Some(Assignment::Fungible(amount_2))
    );
    assert_eq!(
        transfer_w1.assignments,
        vec![Assignment::Fungible(supply_nia - amount_1 - amount_2)]
    );
    assert_eq!(transfer_w1.kind, TransferKind::Send);
    assert_eq!(transfer_w2.status, TransferStatus::Settled);
    assert_eq!(transfer_w2.requested_assignment, Some(Assignment::Any));
    assert_eq!(
        transfer_w2.assignments,
        vec![Assignment::Fungible(amount_2)]
    );
    assert_eq!(transfer_w2.kind, TransferKind::ReceiveBlind);
    // check balances
    let balance_nia_w1 = party_1.get_asset_balance(&asset_nia.asset_id);
    let balance_cfa_w1 = party_1.get_asset_balance(&asset_cfa.asset_id);
    assert_eq!(balance_nia_w1.settled, supply_nia - amount_1 - amount_2);
    assert_eq!(balance_cfa_w1.settled, supply_cfa);
    let balance_nia_w2 = party_2.get_asset_balance(&asset_nia.asset_id);
    assert_eq!(balance_nia_w2.settled, amount_1 + amount_2);
    // sender change
    let [change_utxo]: [Outpoint; 1] = transfer_w1.change_utxos.clone().try_into().unwrap();
    let unspents = party_1.list_unspents(true);
    let change_unspent = unspents
        .into_iter()
        .find(|u| u.utxo.outpoint == change_utxo)
        .unwrap();
    let change_allocations = change_unspent.rgb_allocations;
    assert_eq!(change_allocations.len(), 2);
    let ca_a1 = change_allocations
        .iter()
        .find(|a| a.asset_id == Some(asset_nia.asset_id.clone()))
        .unwrap();
    let ca_a2 = change_allocations
        .iter()
        .find(|a| a.asset_id == Some(asset_cfa.asset_id.clone()))
        .unwrap();
    assert_eq!(
        ca_a1.assignment,
        Assignment::Fungible(supply_nia - amount_1 - amount_2)
    );
    assert_eq!(ca_a1.asset_id, Some(asset_nia.asset_id.clone()));
    assert!(ca_a1.settled);
    assert_eq!(ca_a2.assignment, Assignment::Fungible(supply_cfa));
    assert_eq!(ca_a2.asset_id, Some(asset_cfa.asset_id.clone()));
    assert!(ca_a2.settled);
    // recipient allocations
    let unspents = party_2.list_unspents(true);
    let allocations: Vec<&RgbAllocation> =
        unspents.iter().flat_map(|u| &u.rgb_allocations).collect();
    let a_a1: Vec<&&RgbAllocation> = allocations
        .iter()
        .filter(|a| a.asset_id == Some(asset_nia.asset_id.clone()))
        .collect();
    assert_eq!(a_a1.len(), 2);

    //
    // 3rd transfer, asset_cfa (extra in previous sends): wallet 1 > wallet 2
    //

    party_1.create_utxos(true, Some(2), None, FEE_RATE, Some(1));

    // send
    let receive_data_2 = party_2.blind_receive();
    println!("\n=== send 3");
    let recipient_map = HashMap::from([(
        asset_cfa.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount_3),
            recipient_id: receive_data_2.recipient_id.clone(),
            public_key: Some(receive_data_2.public_key.clone()),
            expiration_timestamp: Some(receive_data_2.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid_3 = party_1.send_retry(&recipient_map);
    assert!(!txid_3.is_empty());
    party_1.show_unspent_colorings("wallet 1 after send 3, WaitingCounterparty");

    // take transfers from WaitingCounterparty to Settled
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(None);
    mine(false);
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(None);

    // transfer 3 checks
    let transfers_w2 = party_2.list_transfers(Some(&asset_cfa.asset_id));
    let transfer_w2 = transfers_w2.last().unwrap();
    let transfers_w1 = party_1.list_transfers(Some(&asset_cfa.asset_id));
    let transfer_w1 = transfers_w1.last().unwrap();
    // transfers data
    assert_eq!(transfer_w1.status, TransferStatus::Settled);
    assert_eq!(
        transfer_w1.requested_assignment,
        Some(Assignment::Fungible(amount_3))
    );
    assert_eq!(
        transfer_w1.assignments,
        vec![Assignment::Fungible(supply_cfa - amount_3)]
    );
    assert_eq!(transfer_w1.kind, TransferKind::Send);
    assert_eq!(transfer_w2.status, TransferStatus::Settled);
    assert_eq!(transfer_w2.requested_assignment, Some(Assignment::Any));
    assert_eq!(
        transfer_w2.assignments,
        vec![Assignment::Fungible(amount_3)]
    );
    assert_eq!(transfer_w2.kind, TransferKind::ReceiveBlind);
    // check balances
    let balance_nia_w1 = party_1.get_asset_balance(&asset_nia.asset_id);
    let balance_cfa_w1 = party_1.get_asset_balance(&asset_cfa.asset_id);
    assert_eq!(balance_nia_w1.settled, supply_nia - amount_1 - amount_2);
    assert_eq!(balance_cfa_w1.settled, supply_cfa - amount_3);
    let balance_nia_w2 = party_2.get_asset_balance(&asset_nia.asset_id);
    let balance_cfa_w2 = party_2.get_asset_balance(&asset_cfa.asset_id);
    assert_eq!(balance_nia_w2.settled, amount_1 + amount_2);
    assert_eq!(balance_cfa_w2.settled, amount_3);
    // sender change
    let [change_utxo]: [Outpoint; 1] = transfer_w1.change_utxos.clone().try_into().unwrap();
    let unspents = party_1.list_unspents(true);
    let change_unspent = unspents
        .into_iter()
        .find(|u| u.utxo.outpoint == change_utxo)
        .unwrap();
    let change_allocations = change_unspent.rgb_allocations;
    assert_eq!(change_allocations.len(), 2);
    let ca_a1 = change_allocations
        .iter()
        .find(|a| a.asset_id == Some(asset_nia.asset_id.clone()))
        .unwrap();
    let ca_a2 = change_allocations
        .iter()
        .find(|a| a.asset_id == Some(asset_cfa.asset_id.clone()))
        .unwrap();
    assert_eq!(
        ca_a1.assignment,
        Assignment::Fungible(supply_nia - amount_1 - amount_2)
    );
    assert_eq!(ca_a1.asset_id, Some(asset_nia.asset_id.clone()));
    assert!(ca_a1.settled);
    assert_eq!(
        ca_a2.assignment,
        Assignment::Fungible(supply_cfa - amount_3)
    );
    assert_eq!(ca_a2.asset_id, Some(asset_cfa.asset_id.clone()));
    assert!(ca_a2.settled);

    party_2.show_unspent_colorings("wallet 2 after send 3, Settled");

    //
    // 4th transfer, asset_cfa (2 asset_nia extra transitions): wallet 2 > wallet 1
    //

    let receive_data_4 = party_1.blind_receive();
    println!("\n=== send 4");
    let recipient_map = HashMap::from([(
        asset_cfa.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount_4),
            recipient_id: receive_data_4.recipient_id.clone(),
            public_key: Some(receive_data_4.public_key.clone()),
            expiration_timestamp: Some(receive_data_4.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid_4 = party_2.send_retry(&recipient_map);
    assert!(!txid_4.is_empty());
    party_2.show_unspent_colorings("wallet 2 after send 4, WaitingCounterparty");

    // take transfers from WaitingCounterparty to Settled
    party_1.wait_for_refresh(None);
    party_2.wait_for_refresh(None);
    mine(false);
    party_1.wait_for_refresh(None);
    party_2.wait_for_refresh(None);

    // transfer 4 checks
    let transfers_w2 = party_2.list_transfers(Some(&asset_cfa.asset_id));
    let transfer_w2 = transfers_w2.last().unwrap();
    let transfers_w1 = party_1.list_transfers(Some(&asset_cfa.asset_id));
    let transfer_w1 = transfers_w1.last().unwrap();
    // transfers data
    assert_eq!(transfer_w2.status, TransferStatus::Settled);
    assert_eq!(
        transfer_w2.requested_assignment,
        Some(Assignment::Fungible(amount_4))
    );
    assert_eq!(
        transfer_w2.assignments,
        vec![Assignment::Fungible(amount_3 - amount_4)]
    );
    assert_eq!(transfer_w2.kind, TransferKind::Send);
    assert_eq!(transfer_w1.status, TransferStatus::Settled);
    assert_eq!(transfer_w1.requested_assignment, Some(Assignment::Any));
    assert_eq!(
        transfer_w1.assignments,
        vec![Assignment::Fungible(amount_4)]
    );
    assert_eq!(transfer_w1.kind, TransferKind::ReceiveBlind);
    // check balances
    let balance_nia_w1 = party_1.get_asset_balance(&asset_nia.asset_id);
    let balance_cfa_w1 = party_1.get_asset_balance(&asset_cfa.asset_id);
    assert_eq!(balance_nia_w1.settled, supply_nia - amount_1 - amount_2);
    assert_eq!(balance_cfa_w1.settled, supply_cfa - amount_3 + amount_4);
    let balance_nia_w2 = party_2.get_asset_balance(&asset_nia.asset_id);
    let balance_cfa_w2 = party_2.get_asset_balance(&asset_cfa.asset_id);
    assert_eq!(balance_nia_w2.settled, amount_1 + amount_2);
    assert_eq!(balance_cfa_w2.settled, amount_3 - amount_4);
    // sender change
    let [change_utxo]: [Outpoint; 1] = transfer_w2.change_utxos.clone().try_into().unwrap();
    let unspents = party_2.list_unspents(true);
    let change_unspent = unspents
        .into_iter()
        .find(|u| u.utxo.outpoint == change_utxo)
        .unwrap();
    println!("change_unspent {change_unspent:?}");
    let change_allocations = change_unspent.rgb_allocations;
    assert_eq!(change_allocations.len(), 3);
    let ca_a1: Vec<&RgbAllocation> = change_allocations
        .iter()
        .filter(|a| a.asset_id == Some(asset_nia.asset_id.clone()))
        .collect();
    assert_eq!(ca_a1.len(), 2);
    let ca_a2 = change_allocations
        .iter()
        .find(|a| a.asset_id == Some(asset_cfa.asset_id.clone()))
        .unwrap();
    assert!(
        ca_a1
            .iter()
            .any(|a| if let Assignment::Fungible(amt) = a.assignment {
                amt == amount_1
            } else {
                false
            })
    );
    assert!(
        ca_a1
            .iter()
            .any(|a| if let Assignment::Fungible(amt) = a.assignment {
                amt == amount_2
            } else {
                false
            })
    );
    assert!(
        ca_a1
            .iter()
            .all(|a| a.asset_id == Some(asset_nia.asset_id.clone()))
    );
    assert!(ca_a1.iter().all(|a| a.settled));
    assert_eq!(ca_a2.assignment, Assignment::Fungible(amount_3 - amount_4));
    assert_eq!(ca_a2.asset_id, Some(asset_cfa.asset_id.clone()));
    assert!(ca_a2.settled);

    //
    // 5th transfer, asset_nia (merging 2 allocations, no change): wallet 2 > wallet 1
    //

    let receive_data_5 = party_1.blind_receive();
    println!("\n=== send 5");
    let recipient_map = HashMap::from([(
        asset_nia.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount_5),
            recipient_id: receive_data_5.recipient_id.clone(),
            public_key: Some(receive_data_5.public_key.clone()),
            expiration_timestamp: Some(receive_data_5.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid_5 = party_2.send_retry(&recipient_map);
    assert!(!txid_5.is_empty());
    party_2.show_unspent_colorings("wallet 2 after send 5, WaitingCounterparty");

    // take transfers from WaitingCounterparty to Settled
    party_1.wait_for_refresh(None);
    party_2.wait_for_refresh(None);
    mine(false);
    party_1.wait_for_refresh(None);
    party_2.wait_for_refresh(None);

    // transfer 5 checks
    let transfers_w2 = party_2.list_transfers(Some(&asset_nia.asset_id));
    let transfer_w2 = transfers_w2.last().unwrap();
    let transfers_w1 = party_1.list_transfers(Some(&asset_nia.asset_id));
    let transfer_w1 = transfers_w1.last().unwrap();
    // transfers data
    assert_eq!(transfer_w2.status, TransferStatus::Settled);
    assert_eq!(
        transfer_w2.requested_assignment,
        Some(Assignment::Fungible(amount_5))
    );
    assert_eq!(transfer_w2.assignments, vec![]);
    assert_eq!(transfer_w2.kind, TransferKind::Send);
    assert_eq!(transfer_w1.status, TransferStatus::Settled);
    assert_eq!(transfer_w1.requested_assignment, Some(Assignment::Any));
    assert_eq!(
        transfer_w1.assignments,
        vec![Assignment::Fungible(amount_5)]
    );
    assert_eq!(transfer_w1.kind, TransferKind::ReceiveBlind);
    // check balances
    let balance_nia_w1 = party_1.get_asset_balance(&asset_nia.asset_id);
    let balance_cfa_w1 = party_1.get_asset_balance(&asset_cfa.asset_id);
    assert_eq!(balance_nia_w1.settled, supply_nia);
    assert_eq!(balance_cfa_w1.settled, supply_cfa - amount_3 + amount_4);
    let balance_nia_w2 = party_2.get_asset_balance(&asset_nia.asset_id);
    let balance_cfa_w2 = party_2.get_asset_balance(&asset_cfa.asset_id);
    assert_eq!(balance_nia_w2.settled, 0);
    assert_eq!(balance_cfa_w2.settled, amount_3 - amount_4);

    //
    // 6th transfer, asset_nia (send all, 2 allocations, no change): wallet 1 > wallet 2
    //

    let receive_data_6 = party_2.blind_receive();
    println!("\n=== send 6");
    let recipient_map = HashMap::from([(
        asset_nia.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(supply_nia),
            recipient_id: receive_data_6.recipient_id.clone(),
            public_key: Some(receive_data_6.public_key.clone()),
            expiration_timestamp: Some(receive_data_6.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid_6 = party_1.send_retry(&recipient_map);
    assert!(!txid_6.is_empty());
    party_1.show_unspent_colorings("wallet 1 after send 6, WaitingCounterparty");

    // take transfers from WaitingCounterparty to Settled
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(None);
    mine(false);
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(None);

    // transfer 6 checks
    let transfers_w1 = party_1.list_transfers(Some(&asset_nia.asset_id));
    let transfer_w1 = transfers_w1.last().unwrap();
    let transfers_w2 = party_2.list_transfers(Some(&asset_nia.asset_id));
    let transfer_w2 = transfers_w2.last().unwrap();
    // transfers data
    assert_eq!(transfer_w1.status, TransferStatus::Settled);
    assert_eq!(
        transfer_w1.requested_assignment,
        Some(Assignment::Fungible(supply_nia))
    );
    assert_eq!(transfer_w1.assignments, vec![]);
    assert_eq!(transfer_w1.kind, TransferKind::Send);
    assert_eq!(transfer_w2.status, TransferStatus::Settled);
    assert_eq!(transfer_w2.requested_assignment, Some(Assignment::Any));
    assert_eq!(
        transfer_w2.assignments,
        vec![Assignment::Fungible(supply_nia)]
    );
    assert_eq!(transfer_w2.kind, TransferKind::ReceiveBlind);
    // check balances
    let balance_nia_w2 = party_2.get_asset_balance(&asset_nia.asset_id);
    let balance_cfa_w2 = party_2.get_asset_balance(&asset_cfa.asset_id);
    assert_eq!(balance_nia_w2.settled, supply_nia);
    assert_eq!(balance_cfa_w2.settled, amount_3 - amount_4);
    let balance_nia_w1 = party_1.get_asset_balance(&asset_nia.asset_id);
    let balance_cfa_w1 = party_1.get_asset_balance(&asset_cfa.asset_id);
    assert_eq!(balance_nia_w1.settled, 0);
    assert_eq!(balance_cfa_w1.settled, supply_cfa - amount_3 + amount_4);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn send_received_success() {
    initialize();

    let amount_1a: u64 = 66;
    let amount_1b: u64 = 33;
    let amount_2a: u64 = 7;
    let amount_2b: u64 = 4;

    // wallets
    let mut party_1 = get_funded_party!();
    let mut party_2 = get_funded_party!();
    let mut party_3 = get_funded_party!();

    // issue
    let asset_nia = party_1.issue_asset_nia(None);
    let asset_cfa = party_1.issue_asset_cfa(Some(&[AMOUNT * 2]), Some(FILE_STR.to_string()));

    //
    // 1st transfer: wallet 1 > wallet 2
    //

    // send
    let receive_data_a20 = party_2.blind_receive();
    let receive_data_a25 = party_2.blind_receive();
    let recipient_map = HashMap::from([
        (
            asset_nia.asset_id.clone(),
            vec![Recipient {
                assignment: Assignment::Fungible(amount_1a),
                recipient_id: receive_data_a20.recipient_id.clone(),
                public_key: Some(receive_data_a20.public_key.clone()),
                expiration_timestamp: Some(receive_data_a20.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            }],
        ),
        (
            asset_cfa.asset_id.clone(),
            vec![Recipient {
                assignment: Assignment::Fungible(amount_1b),
                recipient_id: receive_data_a25.recipient_id.clone(),
                public_key: Some(receive_data_a25.public_key.clone()),
                expiration_timestamp: Some(receive_data_a25.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            }],
        ),
    ]);
    let txid_1 = party_1.send_retry(&recipient_map);
    assert!(!txid_1.is_empty());

    // take transfers from WaitingCounterparty to Settled
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(None);
    mine(false);
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(None);

    // transfer 1 checks
    let (transfers_w1, _, _) = party_1.get_test_transfers_sender(&txid_1);
    let transfers_for_asset_nia = transfers_w1.get(&asset_nia.asset_id).unwrap();
    let transfers_for_asset_cfa = transfers_w1.get(&asset_cfa.asset_id).unwrap();
    assert_eq!(transfers_for_asset_nia.len(), 1);
    assert_eq!(transfers_for_asset_cfa.len(), 1);
    let transfer_w1a = transfers_for_asset_nia.first().unwrap();
    let transfer_w1b = transfers_for_asset_cfa.first().unwrap();
    let transfer_w2a = party_2.get_test_transfer_recipient(&receive_data_a20.recipient_id);
    let transfer_w2b = party_2.get_test_transfer_recipient(&receive_data_a25.recipient_id);
    let (transfer_data_w1a, _) = party_1.get_test_transfer_data(transfer_w1a);
    let (transfer_data_w1b, _) = party_1.get_test_transfer_data(transfer_w1b);
    let (transfer_data_w2a, _) = party_2.get_test_transfer_data(&transfer_w2a);
    let (transfer_data_w2b, _) = party_2.get_test_transfer_data(&transfer_w2b);
    assert_eq!(
        transfer_w1a.requested_assignment,
        Some(Assignment::Fungible(amount_1a))
    );
    assert_eq!(
        transfer_w1b.requested_assignment,
        Some(Assignment::Fungible(amount_1b))
    );
    assert_eq!(
        transfer_data_w2a.assignments,
        vec![Assignment::Fungible(amount_1a)]
    );
    assert_eq!(
        transfer_data_w2b.assignments,
        vec![Assignment::Fungible(amount_1b)]
    );
    assert_eq!(transfer_data_w1a.status, TransferStatus::Settled);
    assert_eq!(transfer_data_w1b.status, TransferStatus::Settled);
    assert_eq!(transfer_data_w2a.status, TransferStatus::Settled);
    assert_eq!(transfer_data_w2b.status, TransferStatus::Settled);

    let unspents = party_1.list_unspents(true);
    let change_unspent = unspents
        .into_iter()
        .find(|u| transfer_data_w1a.change_utxos.contains(&u.utxo.outpoint))
        .unwrap();
    let change_allocations = change_unspent.rgb_allocations;
    let change_allocation_a = change_allocations
        .iter()
        .find(|a| a.asset_id == Some(asset_nia.asset_id.clone()))
        .unwrap();
    let change_allocation_b = change_allocations
        .iter()
        .find(|a| a.asset_id == Some(asset_cfa.asset_id.clone()))
        .unwrap();
    assert_eq!(change_allocations.len(), 2);
    assert_eq!(
        change_allocation_a.assignment,
        Assignment::Fungible(AMOUNT - amount_1a)
    );
    assert_eq!(
        change_allocation_b.assignment,
        Assignment::Fungible(AMOUNT * 2 - amount_1b)
    );

    //
    // 2nd transfer: wallet 2 > wallet 3
    //

    // send
    let receive_data_b20 = party_3.blind_receive();
    let receive_data_b25 = party_3.blind_receive();
    let recipient_map = HashMap::from([
        (
            asset_nia.asset_id.clone(),
            vec![Recipient {
                assignment: Assignment::Fungible(amount_2a),
                recipient_id: receive_data_b20.recipient_id.clone(),
                public_key: Some(receive_data_b20.public_key.clone()),
                expiration_timestamp: Some(receive_data_b20.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            }],
        ),
        (
            asset_cfa.asset_id.clone(),
            vec![Recipient {
                assignment: Assignment::Fungible(amount_2b),
                recipient_id: receive_data_b25.recipient_id.clone(),
                public_key: Some(receive_data_b25.public_key.clone()),
                expiration_timestamp: Some(receive_data_b25.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            }],
        ),
    ]);
    let txid_2 = party_2.send_retry(&recipient_map);
    assert!(!txid_2.is_empty());

    // take transfers from WaitingCounterparty to Settled
    party_3.wait_for_refresh(None);
    party_2.wait_for_refresh(None);
    mine(false);
    party_3.wait_for_refresh(None);
    party_2.wait_for_refresh(None);

    // transfer 2 checks
    let (transfers_w2, _, _) = party_2.get_test_transfers_sender(&txid_2);
    let transfers_for_asset_nia = transfers_w2.get(&asset_nia.asset_id).unwrap();
    let transfers_for_asset_cfa = transfers_w2.get(&asset_cfa.asset_id).unwrap();
    assert_eq!(transfers_for_asset_nia.len(), 1);
    assert_eq!(transfers_for_asset_cfa.len(), 1);
    let transfer_w2a = transfers_for_asset_nia.first().unwrap();
    let transfer_w2b = transfers_for_asset_cfa.first().unwrap();
    let transfer_w3a = party_3.get_test_transfer_recipient(&receive_data_b20.recipient_id);
    let transfer_w3b = party_3.get_test_transfer_recipient(&receive_data_b25.recipient_id);
    let (transfer_data_w2a, _) = party_2.get_test_transfer_data(transfer_w2a);
    let (transfer_data_w2b, _) = party_2.get_test_transfer_data(transfer_w2b);
    let (transfer_data_w3a, _) = party_3.get_test_transfer_data(&transfer_w3a);
    let (transfer_data_w3b, _) = party_3.get_test_transfer_data(&transfer_w3b);
    assert_eq!(
        transfer_w2a.requested_assignment,
        Some(Assignment::Fungible(amount_2a))
    );
    assert_eq!(
        transfer_w2b.requested_assignment,
        Some(Assignment::Fungible(amount_2b))
    );
    assert_eq!(
        transfer_data_w3a.assignments,
        vec![Assignment::Fungible(amount_2a)]
    );
    assert_eq!(
        transfer_data_w3b.assignments,
        vec![Assignment::Fungible(amount_2b)]
    );
    assert_eq!(transfer_data_w2a.status, TransferStatus::Settled);
    assert_eq!(transfer_data_w2b.status, TransferStatus::Settled);
    assert_eq!(transfer_data_w3a.status, TransferStatus::Settled);
    assert_eq!(transfer_data_w3b.status, TransferStatus::Settled);

    let unspents = party_2.list_unspents(true);
    let change_unspent = unspents
        .into_iter()
        .find(|u| transfer_data_w2a.change_utxos.contains(&u.utxo.outpoint))
        .unwrap();
    let change_allocations = change_unspent.rgb_allocations;
    let change_allocation_a = change_allocations
        .iter()
        .find(|a| a.asset_id == Some(asset_nia.asset_id.clone()))
        .unwrap();
    let change_allocation_b = change_allocations
        .iter()
        .find(|a| a.asset_id == Some(asset_cfa.asset_id.clone()))
        .unwrap();
    assert_eq!(change_allocations.len(), 2);
    assert_eq!(
        change_allocation_a.assignment,
        Assignment::Fungible(amount_1a - amount_2a)
    );
    assert_eq!(
        change_allocation_b.assignment,
        Assignment::Fungible(amount_1b - amount_2b)
    );

    // check CFA asset has the correct media after being received
    let cfa_assets = party_3.list_assets(&[AssetSchema::Cfa]).cfa.unwrap();
    assert_eq!(cfa_assets.len(), 1);
    let recv_asset = cfa_assets.first().unwrap();
    let dst_path = recv_asset.media.as_ref().unwrap().file_path.clone();
    let src_bytes = std::fs::read(PathBuf::from(FILE_STR)).unwrap();
    let dst_bytes = std::fs::read(PathBuf::from(dst_path.clone())).unwrap();
    assert_eq!(src_bytes, dst_bytes);
    let src_digest = hash_bytes_hex(&src_bytes[..]);
    let dst_digest = Path::new(&dst_path).file_name().unwrap().to_string_lossy();
    assert_eq!(src_digest, dst_digest);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn send_received_uda_success() {
    initialize();

    let amount_1: u64 = 1;
    let image_str = ["tests", "qrcode.png"].join(MAIN_SEPARATOR_STR);

    // wallets
    let mut party_1 = get_funded_party!();
    let mut party_2 = get_funded_party!();
    let mut party_3 = get_funded_party!();

    // issue
    let asset = party_1.issue_asset_uda(Some(DETAILS), Some(FILE_STR), vec![&image_str, FILE_STR]);
    assert!(party_1.db_asset(&asset.asset_id).media_idx.is_none());

    //
    // 1st transfer: wallet 1 > wallet 2
    //

    // send
    let receive_data_1 = party_2.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::NonFungible,
            recipient_id: receive_data_1.recipient_id.clone(),
            public_key: Some(receive_data_1.public_key.clone()),
            expiration_timestamp: Some(receive_data_1.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid_1 = party_1.send_retry(&recipient_map);
    assert!(!txid_1.is_empty());

    // take transfers from WaitingCounterparty to Settled
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(Some(&asset.asset_id));
    mine(false);
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(Some(&asset.asset_id));

    // transfer 1 checks
    let (transfer_w1, _, _) = party_1.get_test_transfer_sender(&txid_1);
    let transfer_w2 = party_2.get_test_transfer_recipient(&receive_data_1.recipient_id);
    let (transfer_data_w1, _) = party_1.get_test_transfer_data(&transfer_w1);
    let (transfer_data_w2, _) = party_2.get_test_transfer_data(&transfer_w2);
    assert_eq!(transfer_data_w1.assignments, vec![]);
    assert_eq!(transfer_data_w2.assignments, vec![Assignment::NonFungible]);
    assert_eq!(transfer_data_w1.status, TransferStatus::Settled);
    assert_eq!(transfer_data_w2.status, TransferStatus::Settled);

    //
    // 2nd transfer: wallet 2 > wallet 3
    //

    // send
    let receive_data_2 = party_3.witness_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::NonFungible,
            recipient_id: receive_data_2.recipient_id.clone(),
            public_key: Some(receive_data_2.public_key.clone()),
            expiration_timestamp: Some(receive_data_2.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: Some(WitnessData {
                amount_sat: 1000,
                blinding: None,
            }),
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid_2 = party_2.send_retry(&recipient_map);
    assert!(!txid_2.is_empty());

    // take transfers from WaitingCounterparty to Settled
    party_3.wait_for_refresh(None);
    assert!(party_3.db_asset(&asset.asset_id).media_idx.is_none());
    party_2.wait_for_refresh(Some(&asset.asset_id));
    mine(false);
    party_3.wait_for_refresh(None);
    party_2.wait_for_refresh(Some(&asset.asset_id));

    // transfer 2 checks
    let transfer_w3 = party_3.get_test_transfer_recipient(&receive_data_2.recipient_id);
    let (transfer_w2, _, _) = party_2.get_test_transfer_sender(&txid_2);
    let (transfer_data_w3, _) = party_3.get_test_transfer_data(&transfer_w3);
    let (transfer_data_w2, _) = party_2.get_test_transfer_data(&transfer_w2);
    assert_eq!(transfer_data_w3.assignments, vec![Assignment::NonFungible]);
    assert_eq!(transfer_data_w2.assignments, vec![]);
    assert_eq!(transfer_data_w3.status, TransferStatus::Settled);
    assert_eq!(transfer_data_w2.status, TransferStatus::Settled);

    // check asset has been received correctly
    let uda_assets = party_3.list_assets(&[AssetSchema::Uda]).uda.unwrap();
    assert_eq!(uda_assets.len(), 1);
    let recv_asset = uda_assets.first().unwrap();
    assert_eq!(recv_asset.asset_id, asset.asset_id);
    assert_eq!(recv_asset.name, NAME.to_string());
    assert_eq!(recv_asset.details, Some(DETAILS.to_string()));
    assert_eq!(recv_asset.precision, PRECISION);
    assert_eq!(
        recv_asset.balance,
        Balance {
            settled: amount_1,
            future: amount_1,
            spendable: amount_1,
        }
    );
    let token = recv_asset.token.as_ref().unwrap();
    // check media mime-type
    let media = token.media.as_ref().unwrap();
    assert_eq!(media.mime, "text/plain");
    // check media data matches
    let dst_path = media.file_path.clone();
    let src_bytes = std::fs::read(PathBuf::from(FILE_STR)).unwrap();
    let dst_bytes = std::fs::read(PathBuf::from(dst_path.clone())).unwrap();
    assert_eq!(src_bytes, dst_bytes);
    // check digest for provided file matches
    let src_digest = hash_bytes_hex(&src_bytes[..]);
    let dst_digest = Path::new(&dst_path).file_name().unwrap().to_string_lossy();
    assert_eq!(src_digest, dst_digest);
    // check attachments
    let media = token.attachments.get(&0).unwrap();
    assert_eq!(media.mime, "image/png");
    let dst_path = media.file_path.clone();
    let src_bytes = std::fs::read(PathBuf::from(image_str)).unwrap();
    let dst_bytes = std::fs::read(PathBuf::from(dst_path.clone())).unwrap();
    assert_eq!(src_bytes, dst_bytes);
    let src_digest = hash_bytes_hex(&src_bytes[..]);
    let dst_digest = Path::new(&dst_path).file_name().unwrap().to_string_lossy();
    assert_eq!(src_digest, dst_digest);
    let media = token.attachments.get(&1).unwrap();
    assert_eq!(media.mime, "text/plain");
    let dst_path = media.file_path.clone();
    let src_bytes = std::fs::read(PathBuf::from(FILE_STR)).unwrap();
    let dst_bytes = std::fs::read(PathBuf::from(dst_path.clone())).unwrap();
    assert_eq!(src_bytes, dst_bytes);
    let src_digest = hash_bytes_hex(&src_bytes[..]);
    let dst_digest = Path::new(&dst_path).file_name().unwrap().to_string_lossy();
    assert_eq!(src_digest, dst_digest);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn send_received_cfa_success() {
    initialize();

    let amount_1: u64 = 66;
    let amount_2: u64 = 7;

    // wallets
    let mut party_1 = get_funded_party!();
    let mut party_2 = get_funded_party!();
    let mut party_3 = get_funded_party!();

    // issue
    let asset = party_1.issue_asset_cfa(None, Some(FILE_STR.to_string()));

    //
    // 1st transfer: wallet 1 > wallet 2
    //

    // send
    let receive_data_1 = party_2.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount_1),
            recipient_id: receive_data_1.recipient_id.clone(),
            public_key: Some(receive_data_1.public_key.clone()),
            expiration_timestamp: Some(receive_data_1.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid_1 = party_1.send_retry(&recipient_map);
    assert!(!txid_1.is_empty());

    // take transfers from WaitingCounterparty to Settled
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(Some(&asset.asset_id));
    mine(false);
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(Some(&asset.asset_id));

    // transfer 1 checks
    let (transfer_w1, _, _) = party_1.get_test_transfer_sender(&txid_1);
    let transfer_w2 = party_2.get_test_transfer_recipient(&receive_data_1.recipient_id);
    let (transfer_data_w1, _) = party_1.get_test_transfer_data(&transfer_w1);
    let (transfer_data_w2, _) = party_2.get_test_transfer_data(&transfer_w2);
    assert_eq!(
        transfer_data_w1.assignments,
        vec![Assignment::Fungible(AMOUNT - amount_1)]
    );
    assert_eq!(
        transfer_data_w2.assignments,
        vec![Assignment::Fungible(amount_1)]
    );
    assert_eq!(transfer_data_w1.status, TransferStatus::Settled);
    assert_eq!(transfer_data_w2.status, TransferStatus::Settled);

    let unspents = party_1.list_unspents(true);
    let change_unspent = unspents
        .into_iter()
        .find(|u| transfer_data_w1.change_utxos.contains(&u.utxo.outpoint))
        .unwrap();
    let change_allocations = change_unspent.rgb_allocations;
    assert_eq!(change_allocations.len(), 1);
    assert_eq!(
        change_allocations.first().unwrap().assignment,
        Assignment::Fungible(AMOUNT - amount_1)
    );

    //
    // 2nd transfer: wallet 2 > wallet 3
    //

    // send
    let receive_data_2 = party_3.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount_2),
            recipient_id: receive_data_2.recipient_id.clone(),
            public_key: Some(receive_data_2.public_key.clone()),
            expiration_timestamp: Some(receive_data_2.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid_2 = party_2.send_retry(&recipient_map);
    assert!(!txid_2.is_empty());

    // take transfers from WaitingCounterparty to Settled
    party_3.wait_for_refresh(None);
    party_2.wait_for_refresh(Some(&asset.asset_id));
    mine(false);
    party_3.wait_for_refresh(None);
    party_2.wait_for_refresh(Some(&asset.asset_id));

    // transfer 2 checks
    let transfer_w3 = party_3.get_test_transfer_recipient(&receive_data_2.recipient_id);
    let (transfer_w2, _, _) = party_2.get_test_transfer_sender(&txid_2);
    let (transfer_data_w3, _) = party_3.get_test_transfer_data(&transfer_w3);
    let (transfer_data_w2, _) = party_2.get_test_transfer_data(&transfer_w2);
    assert_eq!(
        transfer_data_w3.assignments,
        vec![Assignment::Fungible(amount_2)]
    );
    assert_eq!(
        transfer_data_w2.assignments,
        vec![Assignment::Fungible(amount_1 - amount_2)]
    );
    assert_eq!(transfer_data_w3.status, TransferStatus::Settled);
    assert_eq!(transfer_data_w2.status, TransferStatus::Settled);

    let unspents = party_2.list_unspents(true);
    let change_unspent = unspents
        .into_iter()
        .find(|u| transfer_data_w2.change_utxos.contains(&u.utxo.outpoint))
        .unwrap();
    let change_allocations = change_unspent.rgb_allocations;
    assert_eq!(change_allocations.len(), 1);
    assert_eq!(
        change_allocations.first().unwrap().assignment,
        Assignment::Fungible(amount_1 - amount_2)
    );
    // check asset has been received correctly
    let cfa_assets = party_3.list_assets(&[AssetSchema::Cfa]).cfa.unwrap();
    assert_eq!(cfa_assets.len(), 1);
    let recv_asset = cfa_assets.first().unwrap();
    assert_eq!(recv_asset.asset_id, asset.asset_id);
    assert_eq!(recv_asset.name, NAME.to_string());
    assert_eq!(recv_asset.details, Some(DETAILS.to_string()));
    assert_eq!(recv_asset.precision, PRECISION);
    assert_eq!(
        recv_asset.balance,
        Balance {
            settled: amount_2,
            future: amount_2,
            spendable: amount_2,
        }
    );
    // check media mime-type
    let media = recv_asset.media.as_ref().unwrap();
    assert_eq!(media.mime, "text/plain");
    // check media data matches
    let dst_path = media.file_path.clone();
    let src_bytes = std::fs::read(PathBuf::from(FILE_STR)).unwrap();
    let dst_bytes = std::fs::read(PathBuf::from(dst_path.clone())).unwrap();
    assert_eq!(src_bytes, dst_bytes);
    // check digest for provided file matches
    let src_digest = hash_bytes_hex(&src_bytes[..]);
    let dst_digest = Path::new(&dst_path).file_name().unwrap().to_string_lossy();
    assert_eq!(src_digest, dst_digest);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn receive_multiple_same_asset_success() {
    initialize();

    let amount_1: u64 = 66;
    let amount_2: u64 = 33;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // issue
    let asset = party.issue_asset_nia(None);

    // send
    let receive_data_1 = rcv_party.blind_receive();
    let receive_data_2 = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![
            Recipient {
                assignment: Assignment::Fungible(amount_1),
                recipient_id: receive_data_1.recipient_id.clone(),
                public_key: Some(receive_data_1.public_key.clone()),
                expiration_timestamp: Some(receive_data_1.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            },
            Recipient {
                assignment: Assignment::Fungible(amount_2),
                recipient_id: receive_data_2.recipient_id.clone(),
                public_key: Some(receive_data_2.public_key.clone()),
                expiration_timestamp: Some(receive_data_2.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            },
        ],
    )]);
    // no blocks until the transfers have been checked in status WaitingConfirmations
    let guard = stop_mining();
    let txid = party.send_retry(&recipient_map);
    assert!(!txid.is_empty());

    let rcv_transfer_1 = rcv_party.get_test_transfer_recipient(&receive_data_1.recipient_id);
    let rcv_transfer_2 = rcv_party.get_test_transfer_recipient(&receive_data_2.recipient_id);
    let (rcv_transfer_data_1, rcv_asset_transfer_1) =
        rcv_party.get_test_transfer_data(&rcv_transfer_1);
    let (rcv_transfer_data_2, rcv_asset_transfer_2) =
        rcv_party.get_test_transfer_data(&rcv_transfer_2);
    let (transfers, asset_transfers, _) = party.get_test_transfers_sender(&txid);
    assert_eq!(asset_transfers.len(), 1);
    assert_eq!(transfers.len(), 1);
    let asset_transfer = asset_transfers.first().unwrap();
    let transfers_for_asset = transfers.get(&asset.asset_id).unwrap();
    assert_eq!(transfers_for_asset.len(), 2);
    let transfer_1 = transfers_for_asset
        .iter()
        .find(|t| t.recipient_id == Some(receive_data_1.recipient_id.clone()))
        .unwrap();
    let transfer_2 = transfers_for_asset
        .iter()
        .find(|t| t.recipient_id == Some(receive_data_2.recipient_id.clone()))
        .unwrap();
    let (transfer_data_1, _) = party.get_test_transfer_data(transfer_1);
    let (transfer_data_2, _) = party.get_test_transfer_data(transfer_2);

    // ack is None
    assert_eq!(rcv_transfer_1.ack, None);
    assert_eq!(rcv_transfer_2.ack, None);
    assert_eq!(transfer_1.ack, None);
    assert_eq!(transfer_2.ack, None);
    // amount is set only for the sender
    assert_eq!(rcv_transfer_1.requested_assignment, Some(Assignment::Any));
    assert_eq!(rcv_transfer_2.requested_assignment, Some(Assignment::Any));
    assert_eq!(
        transfer_1.requested_assignment,
        Some(Assignment::Fungible(amount_1))
    );
    assert_eq!(
        transfer_2.requested_assignment,
        Some(Assignment::Fungible(amount_2))
    );
    // recipient_id is set
    assert_eq!(
        rcv_transfer_1.recipient_id,
        Some(receive_data_1.recipient_id.clone())
    );
    assert_eq!(
        rcv_transfer_2.recipient_id,
        Some(receive_data_2.recipient_id.clone())
    );
    assert_eq!(
        transfer_1.recipient_id,
        Some(receive_data_1.recipient_id.clone())
    );
    assert_eq!(
        transfer_2.recipient_id,
        Some(receive_data_2.recipient_id.clone())
    );

    // only the sender has change UTXOs, the same for all transfers
    assert!(rcv_transfer_data_1.change_utxos.is_empty());
    assert!(rcv_transfer_data_2.change_utxos.is_empty());
    assert!(!transfer_data_1.change_utxos.is_empty());
    assert!(!transfer_data_2.change_utxos.is_empty());
    assert_eq!(transfer_data_1.change_utxos, transfer_data_2.change_utxos);
    // create and update timestamps are the same
    assert_eq!(
        rcv_transfer_data_1.created_at,
        rcv_transfer_data_1.updated_at
    );
    assert_eq!(
        rcv_transfer_data_2.created_at,
        rcv_transfer_data_2.updated_at
    );
    // transfer is incoming for receiver and outgoing for sender
    assert_eq!(rcv_transfer_data_1.kind, TransferKind::ReceiveBlind);
    assert_eq!(rcv_transfer_data_2.kind, TransferKind::ReceiveBlind);
    assert_eq!(transfer_data_1.kind, TransferKind::Send);
    assert_eq!(transfer_data_2.kind, TransferKind::Send);
    // transfers start in WaitingCounterparty status
    assert_eq!(
        rcv_transfer_data_1.status,
        TransferStatus::WaitingCounterparty
    );
    assert_eq!(
        rcv_transfer_data_2.status,
        TransferStatus::WaitingCounterparty
    );
    assert_eq!(transfer_data_1.status, TransferStatus::WaitingCounterparty);
    assert_eq!(transfer_data_2.status, TransferStatus::WaitingCounterparty);
    // txid is set only for the sender
    assert_eq!(rcv_transfer_data_1.txid, None);
    assert_eq!(rcv_transfer_data_2.txid, None);
    assert_eq!(transfer_data_1.txid, Some(txid.clone()));
    assert_eq!(transfer_data_2.txid, Some(txid.clone()));
    // received UTXO is set only for the receiver
    assert!(rcv_transfer_data_1.receive_utxo.is_some());
    assert!(rcv_transfer_data_2.receive_utxo.is_some());
    assert!(transfer_data_1.receive_utxo.is_none());
    assert!(transfer_data_2.receive_utxo.is_none());

    // asset id is set only for the sender
    assert!(rcv_asset_transfer_1.asset_id.is_none());
    assert!(rcv_asset_transfer_1.asset_id.is_none());
    assert!(rcv_asset_transfer_2.asset_id.is_none());
    assert!(rcv_asset_transfer_2.asset_id.is_none());
    assert_eq!(asset_transfer.asset_id, Some(asset.asset_id.clone()));
    // transfers are user-driven on both sides
    assert!(rcv_asset_transfer_1.user_driven);
    assert!(rcv_asset_transfer_2.user_driven);
    assert!(asset_transfer.user_driven);

    // transfers progress to status WaitingConfirmations after a refresh
    std::thread::sleep(Duration::from_millis(1000)); // make sure updated_at will be at least +1s
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));

    let rcv_transfer_1 = rcv_party.get_test_transfer_recipient(&receive_data_1.recipient_id);
    let rcv_transfer_2 = rcv_party.get_test_transfer_recipient(&receive_data_2.recipient_id);
    let (rcv_transfer_data_1, rcv_asset_transfer_1) =
        rcv_party.get_test_transfer_data(&rcv_transfer_1);
    let (rcv_transfer_data_2, rcv_asset_transfer_2) =
        rcv_party.get_test_transfer_data(&rcv_transfer_2);
    let (transfers, _, _) = party.get_test_transfers_sender(&txid);
    assert_eq!(transfers.len(), 1);
    let transfers_for_asset = transfers.get(&asset.asset_id).unwrap();
    assert_eq!(transfers_for_asset.len(), 2);
    let transfer_1 = transfers_for_asset
        .iter()
        .find(|t| t.recipient_id == Some(receive_data_1.recipient_id.clone()))
        .unwrap();
    let transfer_2 = transfers_for_asset
        .iter()
        .find(|t| t.recipient_id == Some(receive_data_2.recipient_id.clone()))
        .unwrap();
    let (transfer_data_1, _) = party.get_test_transfer_data(transfer_1);
    let (transfer_data_2, _) = party.get_test_transfer_data(transfer_2);

    assert_eq!(
        rcv_transfer_data_1.status,
        TransferStatus::WaitingConfirmations
    );
    assert_eq!(
        rcv_transfer_data_2.status,
        TransferStatus::WaitingConfirmations
    );
    assert_eq!(transfer_data_1.status, TransferStatus::WaitingConfirmations);
    assert_eq!(transfer_data_2.status, TransferStatus::WaitingConfirmations);
    // ack is now true on the sender side
    assert_eq!(transfer_1.ack, Some(true));
    assert_eq!(transfer_2.ack, Some(true));
    // amount is now set on the receiver side
    assert_eq!(
        rcv_transfer_data_1.assignments,
        vec![Assignment::Fungible(amount_1)]
    );
    assert_eq!(
        rcv_transfer_data_2.assignments,
        vec![Assignment::Fungible(amount_2)]
    );
    // asset id is now set on the receiver side
    assert_eq!(rcv_asset_transfer_1.asset_id, Some(asset.asset_id.clone()));
    assert_eq!(rcv_asset_transfer_2.asset_id, Some(asset.asset_id.clone()));
    // update timestamp has been updated
    let rcv_updated_at_1 = rcv_transfer_data_1.updated_at;
    let rcv_updated_at_2 = rcv_transfer_data_2.updated_at;
    let updated_at_1 = transfer_data_1.updated_at;
    let updated_at_2 = transfer_data_2.updated_at;
    assert!(rcv_updated_at_1 > rcv_transfer_data_1.created_at);
    assert!(rcv_updated_at_2 > rcv_transfer_data_2.created_at);
    assert!(updated_at_1 > transfer_data_1.created_at);
    assert!(updated_at_2 > transfer_data_2.created_at);

    // transfers progress to status Settled after tx mining + refresh
    drop(guard);
    mine(false);
    std::thread::sleep(Duration::from_millis(1000)); // make sure updated_at will be at least +1s
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));

    let rcv_transfer_1 = rcv_party.get_test_transfer_recipient(&receive_data_1.recipient_id);
    let rcv_transfer_2 = rcv_party.get_test_transfer_recipient(&receive_data_2.recipient_id);
    let (rcv_transfer_data_1, _) = rcv_party.get_test_transfer_data(&rcv_transfer_1);
    let (rcv_transfer_data_2, _) = rcv_party.get_test_transfer_data(&rcv_transfer_2);
    let (transfers, _, _) = party.get_test_transfers_sender(&txid);
    assert_eq!(transfers.len(), 1);
    let transfers_for_asset = transfers.get(&asset.asset_id).unwrap();
    assert_eq!(transfers_for_asset.len(), 2);
    let transfer_1 = transfers_for_asset
        .iter()
        .find(|t| t.recipient_id == Some(receive_data_1.recipient_id.clone()))
        .unwrap();
    let transfer_2 = transfers_for_asset
        .iter()
        .find(|t| t.recipient_id == Some(receive_data_2.recipient_id.clone()))
        .unwrap();
    let (transfer_data_1, _) = party.get_test_transfer_data(transfer_1);
    let (transfer_data_2, _) = party.get_test_transfer_data(transfer_2);

    assert_eq!(rcv_transfer_data_1.status, TransferStatus::Settled);
    assert_eq!(rcv_transfer_data_2.status, TransferStatus::Settled);
    assert_eq!(transfer_data_1.status, TransferStatus::Settled);
    assert_eq!(transfer_data_2.status, TransferStatus::Settled);
    // update timestamp has been updated
    assert!(rcv_transfer_data_1.updated_at > rcv_updated_at_1);
    assert!(rcv_transfer_data_2.updated_at > rcv_updated_at_2);
    assert!(transfer_data_1.updated_at > updated_at_1);
    assert!(transfer_data_2.updated_at > updated_at_1);

    // change is unspent once transfer is Settled
    let unspents = party.list_unspents(true);
    let change_unspent = unspents
        .into_iter()
        .find(|u| transfer_data_1.change_utxos.contains(&u.utxo.outpoint));
    assert!(change_unspent.is_some());
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn receive_multiple_different_assets_success() {
    initialize();

    let amount_1: u64 = 66;
    let amount_2: u64 = 33;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // issue
    let asset_1 = party.issue_asset_nia(None);
    let asset_2 = party
        .wallet
        .issue_asset_cfa(
            s!("NAME2"),
            Some(DETAILS.to_string()),
            PRECISION,
            vec![AMOUNT * 2],
            None,
        )
        .unwrap();

    // send
    let receive_data_1 = rcv_party.blind_receive();
    let receive_data_2 = rcv_party.blind_receive();
    let recipient_map = HashMap::from([
        (
            asset_1.asset_id.clone(),
            vec![Recipient {
                assignment: Assignment::Fungible(amount_1),
                recipient_id: receive_data_1.recipient_id.clone(),
                public_key: Some(receive_data_1.public_key.clone()),
                expiration_timestamp: Some(receive_data_1.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            }],
        ),
        (
            asset_2.asset_id.clone(),
            vec![Recipient {
                assignment: Assignment::Fungible(amount_2),
                recipient_id: receive_data_2.recipient_id.clone(),
                public_key: Some(receive_data_2.public_key.clone()),
                expiration_timestamp: Some(receive_data_2.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            }],
        ),
    ]);
    // no blocks until the transfers have been checked in status WaitingConfirmations
    let guard = stop_mining();
    let txid = party.send_retry(&recipient_map);
    assert!(!txid.is_empty());

    let rcv_transfer_1 = rcv_party.get_test_transfer_recipient(&receive_data_1.recipient_id);
    let rcv_transfer_2 = rcv_party.get_test_transfer_recipient(&receive_data_2.recipient_id);
    let (rcv_transfer_data_1, rcv_asset_transfer_1) =
        rcv_party.get_test_transfer_data(&rcv_transfer_1);
    let (rcv_transfer_data_2, rcv_asset_transfer_2) =
        rcv_party.get_test_transfer_data(&rcv_transfer_2);
    let (transfers, asset_transfers, _) = party.get_test_transfers_sender(&txid);
    assert_eq!(asset_transfers.len(), 2);
    assert_eq!(transfers.len(), 2);
    let asset_transfer_1 = asset_transfers
        .iter()
        .find(|a| a.asset_id == Some(asset_1.asset_id.clone()))
        .unwrap();
    let asset_transfer_2 = asset_transfers
        .iter()
        .find(|a| a.asset_id == Some(asset_2.asset_id.clone()))
        .unwrap();
    let transfers_for_asset_1 = transfers.get(&asset_1.asset_id).unwrap();
    let transfers_for_asset_2 = transfers.get(&asset_2.asset_id).unwrap();
    assert_eq!(transfers_for_asset_1.len(), 1);
    assert_eq!(transfers_for_asset_2.len(), 1);
    let transfer_1 = transfers_for_asset_1.first().unwrap();
    let transfer_2 = transfers_for_asset_2.first().unwrap();
    let (transfer_data_1, _) = party.get_test_transfer_data(transfer_1);
    let (transfer_data_2, _) = party.get_test_transfer_data(transfer_2);

    // ack is None
    assert_eq!(rcv_transfer_1.ack, None);
    assert_eq!(rcv_transfer_2.ack, None);
    assert_eq!(transfer_1.ack, None);
    assert_eq!(transfer_2.ack, None);
    // amount is set only for the sender
    assert_eq!(rcv_transfer_1.requested_assignment, Some(Assignment::Any));
    assert_eq!(rcv_transfer_2.requested_assignment, Some(Assignment::Any));
    assert_eq!(
        transfer_1.requested_assignment,
        Some(Assignment::Fungible(amount_1))
    );
    assert_eq!(
        transfer_2.requested_assignment,
        Some(Assignment::Fungible(amount_2))
    );
    // recipient_id is set
    assert_eq!(
        rcv_transfer_1.recipient_id,
        Some(receive_data_1.recipient_id.clone())
    );
    assert_eq!(
        rcv_transfer_2.recipient_id,
        Some(receive_data_2.recipient_id.clone())
    );
    assert_eq!(
        transfer_1.recipient_id,
        Some(receive_data_1.recipient_id.clone())
    );
    assert_eq!(
        transfer_2.recipient_id,
        Some(receive_data_2.recipient_id.clone())
    );

    // only the sender has change UTXOs, the same for all transfers
    assert!(rcv_transfer_data_1.change_utxos.is_empty());
    assert!(rcv_transfer_data_2.change_utxos.is_empty());
    assert!(!transfer_data_1.change_utxos.is_empty());
    assert!(!transfer_data_2.change_utxos.is_empty());
    assert_eq!(transfer_data_1.change_utxos, transfer_data_2.change_utxos);
    // create and update timestamps are the same
    assert_eq!(
        rcv_transfer_data_1.created_at,
        rcv_transfer_data_1.updated_at
    );
    assert_eq!(
        rcv_transfer_data_2.created_at,
        rcv_transfer_data_2.updated_at
    );
    // transfers are incoming for receiver and outgoing for sender
    assert_eq!(rcv_transfer_data_1.kind, TransferKind::ReceiveBlind);
    assert_eq!(rcv_transfer_data_2.kind, TransferKind::ReceiveBlind);
    assert_eq!(transfer_data_1.kind, TransferKind::Send);
    assert_eq!(transfer_data_2.kind, TransferKind::Send);
    // transfers start in WaitingCounterparty status
    assert_eq!(
        rcv_transfer_data_1.status,
        TransferStatus::WaitingCounterparty
    );
    assert_eq!(
        rcv_transfer_data_2.status,
        TransferStatus::WaitingCounterparty
    );
    assert_eq!(transfer_data_1.status, TransferStatus::WaitingCounterparty);
    assert_eq!(transfer_data_2.status, TransferStatus::WaitingCounterparty);
    // txid is set only for the sender
    assert_eq!(rcv_transfer_data_1.txid, None);
    assert_eq!(rcv_transfer_data_2.txid, None);
    assert_eq!(transfer_data_1.txid, Some(txid.clone()));
    assert_eq!(transfer_data_2.txid, Some(txid.clone()));
    // received UTXO is set only for the receiver
    assert!(rcv_transfer_data_1.receive_utxo.is_some());
    assert!(rcv_transfer_data_2.receive_utxo.is_some());
    assert!(transfer_data_1.receive_utxo.is_none());
    assert!(transfer_data_2.receive_utxo.is_none());

    // asset id is set only for the sender
    assert!(rcv_asset_transfer_1.asset_id.is_none());
    assert!(rcv_asset_transfer_1.asset_id.is_none());
    assert!(rcv_asset_transfer_2.asset_id.is_none());
    assert!(rcv_asset_transfer_2.asset_id.is_none());
    assert_eq!(asset_transfer_1.asset_id, Some(asset_1.asset_id.clone()));
    assert_eq!(asset_transfer_2.asset_id, Some(asset_2.asset_id.clone()));
    // transfers are user-driven on both sides
    assert!(rcv_asset_transfer_1.user_driven);
    assert!(rcv_asset_transfer_2.user_driven);
    assert!(asset_transfer_1.user_driven);
    assert!(asset_transfer_2.user_driven);

    // transfers progress to status WaitingConfirmations after a refresh
    std::thread::sleep(Duration::from_millis(1000)); // make sure updated_at will be at least +1s
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset_1.asset_id));

    let rcv_transfer_1 = rcv_party.get_test_transfer_recipient(&receive_data_1.recipient_id);
    let rcv_transfer_2 = rcv_party.get_test_transfer_recipient(&receive_data_2.recipient_id);
    let (rcv_transfer_data_1, rcv_asset_transfer_1) =
        rcv_party.get_test_transfer_data(&rcv_transfer_1);
    let (rcv_transfer_data_2, rcv_asset_transfer_2) =
        rcv_party.get_test_transfer_data(&rcv_transfer_2);
    let (transfers, _, _) = party.get_test_transfers_sender(&txid);
    assert_eq!(transfers.len(), 2);
    let transfers_for_asset_1 = transfers.get(&asset_1.asset_id).unwrap();
    let transfers_for_asset_2 = transfers.get(&asset_2.asset_id).unwrap();
    assert_eq!(transfers_for_asset_1.len(), 1);
    assert_eq!(transfers_for_asset_2.len(), 1);
    let transfer_1 = transfers_for_asset_1.first().unwrap();
    let transfer_2 = transfers_for_asset_2.first().unwrap();
    let (transfer_data_1, _) = party.get_test_transfer_data(transfer_1);
    let (transfer_data_2, _) = party.get_test_transfer_data(transfer_2);

    assert_eq!(
        rcv_transfer_data_1.status,
        TransferStatus::WaitingConfirmations
    );
    assert_eq!(
        rcv_transfer_data_2.status,
        TransferStatus::WaitingConfirmations
    );
    assert_eq!(transfer_data_1.status, TransferStatus::WaitingConfirmations);
    assert_eq!(transfer_data_2.status, TransferStatus::WaitingConfirmations);
    // ack is now true on the sender side
    assert_eq!(transfer_1.ack, Some(true));
    assert_eq!(transfer_2.ack, Some(true));
    // amount is now set on the receiver side
    assert_eq!(
        rcv_transfer_data_1.assignments,
        vec![Assignment::Fungible(amount_1)]
    );
    assert_eq!(
        rcv_transfer_data_2.assignments,
        vec![Assignment::Fungible(amount_2)]
    );
    // asset id is now set on the receiver side
    assert_eq!(
        rcv_asset_transfer_1.asset_id,
        Some(asset_1.asset_id.clone())
    );
    assert_eq!(
        rcv_asset_transfer_2.asset_id,
        Some(asset_2.asset_id.clone())
    );
    // update timestamp has been updated
    let rcv_updated_at_1 = rcv_transfer_data_1.updated_at;
    let rcv_updated_at_2 = rcv_transfer_data_2.updated_at;
    let updated_at_1 = transfer_data_1.updated_at;
    let updated_at_2 = transfer_data_2.updated_at;
    assert!(rcv_updated_at_1 > rcv_transfer_data_1.created_at);
    assert!(rcv_updated_at_2 > rcv_transfer_data_2.created_at);
    assert!(updated_at_1 > transfer_data_1.created_at);
    assert!(updated_at_2 > transfer_data_2.created_at);

    // assets have been received correctly
    let rcv_assets = rcv_party.list_assets(&[]);
    let nia_assets = rcv_assets.nia.unwrap();
    let cfa_assets = rcv_assets.cfa.unwrap();
    assert_eq!(nia_assets.len(), 1);
    assert_eq!(cfa_assets.len(), 1);
    let rcv_asset_nia = nia_assets.last().unwrap();
    assert_eq!(rcv_asset_nia.asset_id, asset_1.asset_id);
    assert_eq!(rcv_asset_nia.ticker, TICKER);
    assert_eq!(rcv_asset_nia.name, NAME);
    assert_eq!(rcv_asset_nia.precision, PRECISION);
    assert_eq!(
        rcv_asset_nia.balance,
        Balance {
            settled: 0,
            future: amount_1,
            spendable: 0,
        }
    );
    let rcv_asset_cfa = cfa_assets.last().unwrap();
    assert_eq!(rcv_asset_cfa.asset_id, asset_2.asset_id);
    assert_eq!(rcv_asset_cfa.name, s!("NAME2"));
    assert_eq!(rcv_asset_cfa.details, Some(DETAILS.to_string()));
    assert_eq!(rcv_asset_cfa.precision, PRECISION);
    assert_eq!(
        rcv_asset_cfa.balance,
        Balance {
            settled: 0,
            future: amount_2,
            spendable: 0,
        }
    );
    assert_eq!(rcv_asset_cfa.media, None);

    // transfers progress to status Settled after tx mining + refresh
    std::thread::sleep(Duration::from_millis(1000)); // make sure updated_at will be at least +1s
    drop(guard);
    mine(false);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset_1.asset_id));

    let rcv_transfer_1 = rcv_party.get_test_transfer_recipient(&receive_data_1.recipient_id);
    let rcv_transfer_2 = rcv_party.get_test_transfer_recipient(&receive_data_2.recipient_id);
    let (rcv_transfer_data_1, _) = rcv_party.get_test_transfer_data(&rcv_transfer_1);
    let (rcv_transfer_data_2, _) = rcv_party.get_test_transfer_data(&rcv_transfer_2);
    let (transfers, _, _) = party.get_test_transfers_sender(&txid);
    assert_eq!(transfers.len(), 2);
    let transfers_for_asset_1 = transfers.get(&asset_1.asset_id).unwrap();
    let transfers_for_asset_2 = transfers.get(&asset_2.asset_id).unwrap();
    assert_eq!(transfers_for_asset_1.len(), 1);
    assert_eq!(transfers_for_asset_2.len(), 1);
    let transfer_1 = transfers_for_asset_1.first().unwrap();
    let transfer_2 = transfers_for_asset_2.first().unwrap();
    let (transfer_data_1, _) = party.get_test_transfer_data(transfer_1);
    let (transfer_data_2, _) = party.get_test_transfer_data(transfer_2);

    assert_eq!(rcv_transfer_data_1.status, TransferStatus::Settled);
    assert_eq!(rcv_transfer_data_2.status, TransferStatus::Settled);
    assert_eq!(transfer_data_1.status, TransferStatus::Settled);
    assert_eq!(transfer_data_2.status, TransferStatus::Settled);
    // update timestamp has been updated
    assert!(rcv_transfer_data_1.updated_at > rcv_updated_at_1);
    assert!(rcv_transfer_data_2.updated_at > rcv_updated_at_2);
    assert!(transfer_data_1.updated_at > updated_at_1);
    assert!(transfer_data_2.updated_at > updated_at_1);

    // change is unspent once transfer is Settled
    let unspents = party.list_unspents(true);
    let change_unspent = unspents
        .into_iter()
        .find(|u| transfer_data_1.change_utxos.contains(&u.utxo.outpoint));
    assert!(change_unspent.is_some());
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn batch_donation_success() {
    initialize();

    let amount_a1 = 11;
    let amount_a2 = 12;
    let amount_b1 = 25;
    let amount_b2 = 22;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party_1 = get_funded_party!();
    let mut rcv_party_2 = get_funded_party!();

    // issue
    let asset_a = party.issue_asset_nia(None);
    let asset_b = party.issue_asset_nia(None);
    let _asset_c = party.issue_asset_nia(None);

    party.show_unspent_colorings("after issuances");

    // check each assets is allocated to a different UTXO
    let unspents = party.list_unspents(true);
    let unspents_with_rgb_allocations = unspents
        .into_iter()
        .filter(|u| !u.rgb_allocations.is_empty());
    assert_eq!(unspents_with_rgb_allocations.count(), 3);

    // blind
    let receive_data_a1 = rcv_party_1.blind_receive();
    let receive_data_a2 = rcv_party_2.blind_receive();
    let receive_data_b1 = rcv_party_1.blind_receive();
    let receive_data_b2 = rcv_party_2.blind_receive();

    // send multiple assets to multiple recipients
    let recipient_map = HashMap::from([
        (
            asset_a.asset_id.clone(),
            vec![
                Recipient {
                    assignment: Assignment::Fungible(amount_a1),
                    recipient_id: receive_data_a1.recipient_id.clone(),
                    public_key: Some(receive_data_a1.public_key.clone()),
                    expiration_timestamp: Some(receive_data_a1.expiration_timestamp),
                    encryption: Encryption::Optional,
                    witness_data: None,
                    transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
                },
                Recipient {
                    assignment: Assignment::Fungible(amount_a2),
                    recipient_id: receive_data_a2.recipient_id.clone(),
                    public_key: Some(receive_data_a2.public_key.clone()),
                    expiration_timestamp: Some(receive_data_a2.expiration_timestamp),
                    encryption: Encryption::Optional,
                    witness_data: None,
                    transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
                },
            ],
        ),
        (
            asset_b.asset_id.clone(),
            vec![
                Recipient {
                    assignment: Assignment::Fungible(amount_b1),
                    recipient_id: receive_data_b1.recipient_id.clone(),
                    public_key: Some(receive_data_b1.public_key.clone()),
                    expiration_timestamp: Some(receive_data_b1.expiration_timestamp),
                    encryption: Encryption::Optional,
                    witness_data: None,
                    transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
                },
                Recipient {
                    assignment: Assignment::Fungible(amount_b2),
                    recipient_id: receive_data_b2.recipient_id.clone(),
                    public_key: Some(receive_data_b2.public_key.clone()),
                    expiration_timestamp: Some(receive_data_b2.expiration_timestamp),
                    encryption: Encryption::Optional,
                    witness_data: None,
                    transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
                },
            ],
        ),
    ]);
    let txid = party
        .wallet
        .send(
            party.online,
            recipient_map,
            true,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            Some(PROXY_ENDPOINT.clone()),
        )
        .unwrap()
        .txid;
    assert!(!txid.is_empty());

    party.show_unspent_colorings("after send");

    // check change UTXO has all the expected allocations
    let transfers_a = party.list_transfers(Some(&asset_a.asset_id));
    let transfer_a = transfers_a.last().unwrap();
    let [change_utxo]: [Outpoint; 1] = transfer_a.change_utxos.clone().try_into().unwrap();
    let unspents = party.list_unspents(false);
    let change_unspent = unspents
        .into_iter()
        .find(|u| u.utxo.outpoint == change_utxo)
        .unwrap();
    let change_allocations = change_unspent.rgb_allocations;
    assert_eq!(change_allocations.len(), 2);
    let allocation_a = change_allocations
        .iter()
        .find(|a| a.asset_id == Some(asset_a.asset_id.clone()));
    let allocation_b = change_allocations
        .iter()
        .find(|a| a.asset_id == Some(asset_b.asset_id.clone()));
    assert_eq!(
        allocation_a.unwrap().assignment,
        Assignment::Fungible(AMOUNT - amount_a1 - amount_a2)
    );
    assert_eq!(
        allocation_b.unwrap().assignment,
        Assignment::Fungible(AMOUNT - amount_b1 - amount_b2)
    );

    // receivers start in WaitingCounterparty; sender already broadcast (donation)
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::WaitingConfirmations));
    assert!(rcv_party_1.check_test_transfer_status_recipient(
        &receive_data_a1.recipient_id,
        TransferStatus::WaitingCounterparty
    ));
    assert!(rcv_party_1.check_test_transfer_status_recipient(
        &receive_data_b1.recipient_id,
        TransferStatus::WaitingCounterparty
    ));
    assert!(rcv_party_2.check_test_transfer_status_recipient(
        &receive_data_a2.recipient_id,
        TransferStatus::WaitingCounterparty
    ));
    assert!(rcv_party_2.check_test_transfer_status_recipient(
        &receive_data_b2.recipient_id,
        TransferStatus::WaitingCounterparty
    ));

    // donation: receivers skip WaitingBroadcast and go directly to WaitingConfirmations
    rcv_party_1.wait_for_refresh(None);
    rcv_party_2.wait_for_refresh(None);
    assert!(rcv_party_1.check_test_transfer_status_recipient(
        &receive_data_a1.recipient_id,
        TransferStatus::WaitingConfirmations
    ));
    assert!(rcv_party_1.check_test_transfer_status_recipient(
        &receive_data_b1.recipient_id,
        TransferStatus::WaitingConfirmations
    ));
    assert!(rcv_party_2.check_test_transfer_status_recipient(
        &receive_data_a2.recipient_id,
        TransferStatus::WaitingConfirmations
    ));
    assert!(rcv_party_2.check_test_transfer_status_recipient(
        &receive_data_b2.recipient_id,
        TransferStatus::WaitingConfirmations
    ));
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::WaitingConfirmations));

    mine(false);
    rcv_party_1.wait_for_transfer_status_recipient(
        None,
        &receive_data_a1.recipient_id,
        TransferStatus::Settled,
    );
    rcv_party_2.wait_for_refresh(None);
    party.wait_for_refresh(None);
    assert!(rcv_party_1.check_test_transfer_status_recipient(
        &receive_data_b1.recipient_id,
        TransferStatus::Settled
    ));
    assert!(rcv_party_2.check_test_transfer_status_recipient(
        &receive_data_a2.recipient_id,
        TransferStatus::Settled
    ));
    assert!(rcv_party_2.check_test_transfer_status_recipient(
        &receive_data_b2.recipient_id,
        TransferStatus::Settled
    ));
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::Settled));

    party.show_unspent_colorings("after send, settled");
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn reuse_failed_blinded_success() {
    initialize();

    let amount: u64 = 66;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // issue asset
    let asset = party.issue_asset_nia(None);

    // 1st transfer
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
    let send_result = party.send_result(&recipient_map).unwrap();
    assert!(!send_result.txid.is_empty());

    // try to send again and check the asset is not spendable
    let result = party.send_result(&recipient_map);
    assert_matches!(result, Err(Error::InsufficientAssignments { asset_id: t, available: a }) if t == asset.asset_id && a == AssignmentsCollection::default());

    // fail transfer so asset allocation can be spent again
    party.fail_transfers_single(send_result.batch_transfer_idx);

    // 2nd transfer to the same (single-use) invoice
    let result = party.send_result(&recipient_map);
    assert!(matches!(result, Err(Error::InvoiceQuotaExceeded)));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn ack() {
    initialize();

    let amount: u64 = 66;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party_1 = get_funded_party!();
    let mut rcv_party_2 = get_funded_party!();

    // issue
    let asset = party.issue_asset_nia(None);

    // send with donation set to false
    let receive_data_1 = rcv_party_1.blind_receive();
    let receive_data_2 = rcv_party_2.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![
            Recipient {
                assignment: Assignment::Fungible(amount),
                recipient_id: receive_data_1.recipient_id.clone(),
                public_key: Some(receive_data_1.public_key.clone()),
                expiration_timestamp: Some(receive_data_1.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            },
            Recipient {
                assignment: Assignment::Fungible(amount),
                recipient_id: receive_data_2.recipient_id.clone(),
                public_key: Some(receive_data_2.public_key.clone()),
                expiration_timestamp: Some(receive_data_2.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            },
        ],
    )]);
    // no blocks until the transfers have been checked in their intermediate statuses
    let _guard = stop_mining();
    let txid = party.send_retry(&recipient_map);
    assert!(!txid.is_empty());

    // all transfers are in WaitingCounterparty status
    assert!(rcv_party_1.check_test_transfer_status_recipient(
        &receive_data_1.recipient_id,
        TransferStatus::WaitingCounterparty
    ));
    assert!(rcv_party_2.check_test_transfer_status_recipient(
        &receive_data_2.recipient_id,
        TransferStatus::WaitingCounterparty
    ));
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::WaitingCounterparty));

    // ack from recipient 1 > its transfer status changes to WaitingBroadcast
    rcv_party_1.wait_for_refresh(None);
    assert!(rcv_party_1.check_test_transfer_status_recipient(
        &receive_data_1.recipient_id,
        TransferStatus::WaitingBroadcast
    ));
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::WaitingCounterparty));

    // ack from recipient 2 (last) > the TX is released and recipient 2 broadcasts it
    rcv_party_2.wait_for_refresh(None);
    assert!(rcv_party_2.check_test_transfer_status_recipient(
        &receive_data_2.recipient_id,
        TransferStatus::WaitingConfirmations
    ));

    // recipient 1 refreshes again to retrieve the released TX and broadcast
    rcv_party_1.wait_for_refresh(None);
    assert!(rcv_party_1.check_test_transfer_status_recipient(
        &receive_data_1.recipient_id,
        TransferStatus::WaitingConfirmations
    ));

    // now sender can broadcast and move on to WaitingConfirmations
    party.wait_for_refresh(Some(&asset.asset_id));
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::WaitingConfirmations));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn nack() {
    initialize();

    let amount: u64 = 66;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // issue
    let asset = party.issue_asset_nia(None);

    // send with donation set to false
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

    // transfers are in WaitingCounterparty status
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data.recipient_id,
        TransferStatus::WaitingCounterparty
    ));
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::WaitingCounterparty));

    // manually NACK the transfer (consignment is valid so refreshing receiver would yield an ACK)
    let consignment_hash = party.consignment_hash_sender(&txid);
    let transfer_id = party.transfer_id_sender(&txid);
    let nack_sig = rcv_party.sign_proxy_ack(
        &receive_data.recipient_id,
        &transfer_id,
        false,
        &consignment_hash,
    );
    let proxy_client = get_proxy_client(None);
    proxy_client
        .post_ack(&transfer_id, false, &nack_sig)
        .unwrap();

    // refreshing sender transfer now has it fail
    party.wait_for_transfer_status_sender(Some(&asset.asset_id), &txid, TransferStatus::Failed);
}

/// a NACK already recorded on the sender proxy for this recipient (only the recipient itself can
/// post one, as ACKs are signed) makes the ACK fail with "cannot change": the sender will fail the
/// operation, so the receive must be failed too instead of being left waiting
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn nack_pre_existing_receiver_fails() {
    initialize();

    let amount: u64 = 66;

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let asset = party.issue_asset_nia(None);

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
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data.recipient_id,
        TransferStatus::WaitingCounterparty
    ));

    // a NACK signed by the recipient is recorded on the proxy before the consignment is processed
    let consignment_hash = party.consignment_hash_sender(&txid);
    let transfer_id = party.transfer_id_sender(&txid);
    let nack_sig = rcv_party.sign_proxy_ack(
        &receive_data.recipient_id,
        &transfer_id,
        false,
        &consignment_hash,
    );
    get_proxy_client(None)
        .post_ack(&transfer_id, false, &nack_sig)
        .unwrap();

    // the receiver validates the consignment but its ACK is refused by the proxy: the sender will
    // never see an ACK, so the receive must be failed rather than left waiting
    rcv_party.wait_for_transfer_status_recipient(
        None,
        &receive_data.recipient_id,
        TransferStatus::Failed,
    );

    // the sender fails as usual
    party.wait_for_transfer_status_sender(Some(&asset.asset_id), &txid, TransferStatus::Failed);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn forged_ack_signature_rejected() {
    initialize();

    let amount: u64 = 66;

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let asset = party.issue_asset_nia(None);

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

    // a forged ACK signature (valid length, wrong bytes) is rejected by the proxy, which verifies it
    // against the recipient pubkey registered at ack.prepare: a third party cannot forge an ACK
    let forged_sig = "00".repeat(64);
    let resp = get_proxy_client(None)
        .post_ack(&party.transfer_id_sender(&txid), true, &forged_sig)
        .unwrap();
    let err = map_proxy_error(resp.error.expect("proxy must reject a forged signature"));
    assert!(matches!(err, Error::InvalidContentSignature));

    // the forged ACK was not stored, so the sender is not tricked into broadcasting
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::WaitingCounterparty));
}

/// The sender proxy serves an ACK whose signature doesn't verify against the recipient pubkey
/// (simulated by corrupting the pubkey the sender stored for the recipient): the sender trusts
/// neither the ACK nor the proxy and, since the TX may have been released, cannot fail the
/// transfer until its broadcast deadline (expiration plus the sender proxy retention grace) has
/// passed on the proxy's clock too (`v1.0-changes-spec.md` 6.3).
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn invalid_ack_signature_fails_once_expired() {
    initialize();

    let amount: u64 = 66;
    let skew_margin: u32 = 5;
    let retention_grace: u32 = 10;
    MOCK_CLOCK_SKEW_MARGIN.replace(Some(skew_margin));
    MOCK_RETENTION_GRACE.replace(Some(retention_grace));
    MOCK_MIN_RETENTION_GRACE.replace(Some(0));

    let mut party = get_funded_party!();
    let mut rcv_party_1 = get_funded_party!();
    let mut rcv_party_2 = get_funded_party!();

    let asset = party.issue_asset_nia(None);

    // batch send (2 recipients) with a short operation expiration: recipient 1 ACKs, recipient 2
    // never responds, so the TX is never released nor broadcast
    let receive_data_1 = rcv_party_1.blind_receive();
    let receive_data_2 = rcv_party_2.blind_receive();
    let expiration = now().unix_timestamp() + 20;
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![
            Recipient {
                assignment: Assignment::Fungible(amount),
                recipient_id: receive_data_1.recipient_id.clone(),
                public_key: Some(receive_data_1.public_key.clone()),
                expiration_timestamp: Some(receive_data_1.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            },
            Recipient {
                assignment: Assignment::Fungible(amount),
                recipient_id: receive_data_2.recipient_id.clone(),
                public_key: Some(receive_data_2.public_key.clone()),
                expiration_timestamp: Some(receive_data_2.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            },
        ],
    )]);
    let send_result = party.send(recipient_map, FEE_RATE, Some(expiration as u64));
    let txid = send_result.txid;
    let batch_transfer_idx = send_result.batch_transfer_idx;
    assert!(!txid.is_empty());

    // corrupt the pubkey the sender stored for recipient 1, so its (genuine) ACK signature no
    // longer verifies: from the sender's point of view the proxy serves a forged ACK
    let txn = party.wallet.database().begin_transaction().unwrap();
    let transfer_1 = txn
        .iter_transfers()
        .unwrap()
        .into_iter()
        .find(|t| t.recipient_id.as_deref() == Some(receive_data_1.recipient_id.as_str()))
        .unwrap();
    let mut updated_transfer: DbTransferActMod = transfer_1.into();
    updated_transfer.recipient_pubkey =
        ActiveValue::Set(Some(hex::decode(&receive_data_2.public_key).unwrap()));
    txn.update_transfer(&mut updated_transfer).unwrap();
    txn.commit().unwrap();

    // recipient 1 ACKs; the TX is not released as recipient 2 never responds
    rcv_party_1.wait_for_refresh(None);
    assert!(rcv_party_1.check_test_transfer_status_recipient(
        &receive_data_1.recipient_id,
        TransferStatus::WaitingBroadcast
    ));

    // before the expiration the sender reports the invalid signature and the transfer stays
    // pending: it cannot be failed, as the proxy may have released the TX
    let refresh_res = party.refresh_result(None, &[]).unwrap();
    assert!(matches!(
        refresh_res[&batch_transfer_idx].failure,
        Some(Error::InvalidContentSignature)
    ));
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::WaitingCounterparty));
    let assert_cannot_fail_yet = |party: &mut SinglesigParty| {
        let res = party.fail_transfers(Some(batch_transfer_idx), false, false);
        assert!(
            matches!(res, Err(Error::CannotFailBatchTransfer)),
            "expected CannotFailBatchTransfer, got: {res:?}"
        );
        assert!(!party.fail_transfers_all());
        assert!(
            party.check_test_transfer_status_sender(&txid, TransferStatus::WaitingCounterparty)
        );
    };
    assert_cannot_fail_yet(&mut party);
    let sleep_until = |timestamp: i64| {
        let sleep_secs = std::cmp::max(timestamp - now().unix_timestamp(), 0) as u64;
        std::thread::sleep(Duration::from_secs(sleep_secs));
    };

    // past the expiration, on the proxy's clock too, it still cannot be failed, as the proxy may
    // hand out a released TX until the end of its retention grace
    sleep_until(expiration + i64::from(skew_margin) + 2);
    let refresh_res = party.refresh_result(None, &[]).unwrap();
    assert!(matches!(
        refresh_res[&batch_transfer_idx].failure,
        Some(Error::InvalidContentSignature)
    ));
    assert_cannot_fail_yet(&mut party);

    // once the broadcast deadline has passed on the proxy's clock too, the TX (not on-chain) can no
    // longer be handed out and the transfer is failed
    sleep_until(expiration + i64::from(retention_grace) + i64::from(skew_margin) + 2);
    let refresh_res = party.refresh_result(None, &[]).unwrap();
    assert!(refresh_res[&batch_transfer_idx].failure.is_none());
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::Failed));

    // recipient 1 polls again: the proxy reports the operation expired and its transfer fails too
    rcv_party_1.wait_for_transfer_status_recipient(
        None,
        &receive_data_1.recipient_id,
        TransferStatus::Failed,
    );
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn malformed_ack_signature_fails_once_expired() {
    bad_ack_signature(|tid| serde_json::json!({ (tid): "not hex" }), false);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn odd_length_ack_signature_completes_if_broadcast() {
    bad_ack_signature(|tid| serde_json::json!({ (tid): "0" }), true);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn missing_ack_signature_completes_if_broadcast() {
    bad_ack_signature(|_| serde_json::json!({}), true);
}

// `signatures` builds, from the transfer ID, the `signatures` map of the ack.get response
#[cfg(feature = "electrum")]
fn bad_ack_signature(signatures: impl FnOnce(&str) -> Value, broadcast: bool) {
    initialize();

    let skew_margin: u32 = 5;
    let retention_grace: u32 = 10;
    MOCK_CLOCK_SKEW_MARGIN.replace(Some(skew_margin));
    MOCK_RETENTION_GRACE.replace(Some(retention_grace));
    MOCK_MIN_RETENTION_GRACE.replace(Some(0));

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();
    let asset = party.issue_asset_nia(None);
    let receive_data = rcv_party.blind_receive();
    let recipient_map =
        blind_recipient_map(&asset.asset_id, &receive_data, Assignment::Fungible(66));
    let (mut server, _forward_mock, sender_endpoint) = proxy_failing("ack.get", false, -32000);
    // a short expiration is only needed to wait it out
    let expiration = if broadcast {
        default_send_expiration() as i64
    } else {
        now().unix_timestamp() + 20
    };
    let send_result = party
        .wallet
        .send(
            party.online,
            recipient_map,
            false,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            expiration as u64,
            Some(sender_endpoint),
        )
        .unwrap();
    let txid = send_result.txid;
    let batch_transfer_idx = send_result.batch_transfer_idx;
    let transfer_id = party.transfer_id_sender(&txid);
    // override ack.get with an ACK whose signature is missing or cannot be decoded, while
    // forwarding the remaining calls so the recipient can still obtain and broadcast the signed TX
    let signatures = signatures(&transfer_id);
    let ack_mock = server
        .mock("POST", "/json-rpc")
        .match_body(mockito::Matcher::PartialJson(serde_json::json!({
            "method": "ack.get"
        })))
        .with_body(
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": null,
                "result": {
                    "acks": { (transfer_id): true },
                    "signatures": signatures
                }
            })
            .to_string(),
        )
        .expect_at_least(1)
        .create();

    let assert_waiting = |party: &mut SinglesigParty| {
        let refreshed = party.refresh_result(None, &[]).unwrap();
        assert!(matches!(
            refreshed[&batch_transfer_idx].failure,
            Some(Error::InvalidContentSignature)
        ));
        let result = party.fail_transfers(Some(batch_transfer_idx), false, false);
        assert!(matches!(result, Err(Error::CannotFailBatchTransfer)));
        assert!(!party.fail_transfers_all());
        assert!(
            party.check_test_transfer_status_sender(&txid, TransferStatus::WaitingCounterparty)
        );
    };
    assert_waiting(&mut party);
    if broadcast {
        rcv_party.wait_for_refresh(None);
        assert!(rcv_party.check_test_transfer_status_recipient(
            &receive_data.recipient_id,
            TransferStatus::WaitingConfirmations
        ));
        let refreshed = party.refresh_result(None, &[]).unwrap();
        assert!(refreshed[&batch_transfer_idx].failure.is_none());
        assert_eq!(
            refreshed[&batch_transfer_idx].updated_status,
            Some(TransferStatus::WaitingConfirmations)
        );
    } else {
        let sleep_until = |timestamp: i64| {
            let sleep_secs = std::cmp::max(timestamp - now().unix_timestamp(), 0) as u64;
            std::thread::sleep(Duration::from_secs(sleep_secs));
        };
        // expiration alone is insufficient: wait through the proxy retention grace and skew
        sleep_until(expiration + i64::from(skew_margin) + 2);
        assert_waiting(&mut party);
        sleep_until(expiration + i64::from(retention_grace) + i64::from(skew_margin) + 2);
        assert!(party.fail_transfers_single(batch_transfer_idx));
        assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::Failed));
    }
    ack_mock.assert();
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn recipient_refuses_tampered_consignment() {
    initialize();

    let mut rcv_party = get_funded_party!();

    // the recipient advertises cleartext, so we can post arbitrary plaintext bytes whose SHA256 does
    // not match the declared consignment_hash (the proxy stores the hash opaquely: it only ever sees
    // ciphertext, so it cannot detect the mismatch - the recipient must)
    let receive_data = rcv_party
        .wallet
        .blind_receive(
            Some(rcv_party.online),
            None,
            Assignment::Any,
            ReceiveAmountPolicy::Whatever,
            default_rcv_expiration(),
            TRANSPORT_ENDPOINTS.clone(),
            MIN_CONFIRMATIONS,
            Some(Encryption::Unsupported),
            None,
        )
        .unwrap();

    let consignment_path = std::env::temp_dir().join("rgb_lib_tampered_consignment");
    std::fs::write(&consignment_path, b"tampered consignment bytes").unwrap();
    let bogus_hash = "00".repeat(32); // != SHA256(the bytes above)
    // the sender proxy for the NACK has no operation for it, which is tolerated
    post_test_consignment(
        &get_proxy_client(None),
        &receive_data.recipient_id,
        &receive_data.public_key,
        &consignment_path,
        &bogus_hash,
    );

    // on refresh the recipient downloads it, the plaintext-hash check fails, and it refuses -> Failed
    rcv_party.wait_for_transfer_status_recipient(
        None,
        &receive_data.recipient_id,
        TransferStatus::Failed,
    );
}

/// A consignment paying someone else, posted to the invoice of the recipient (which anyone can do,
/// the invoice being public), pays the recipient nothing, so it's refused.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn recipient_refuses_consignment_not_paying_it() {
    initialize();

    let amount: u64 = 66;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party_1 = get_funded_party!();
    let mut rcv_party_2 = get_funded_party!();

    // issue
    let asset = party.issue_asset_nia(None);

    // send to rcv_party_1 and settle
    let receive_data_1 = rcv_party_1.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![blind_recipient(
            &receive_data_1,
            Assignment::Fungible(amount),
        )],
    )]);
    let txid = party.send_retry(&recipient_map);
    assert!(!txid.is_empty());
    rcv_party_1.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    mine(false);
    rcv_party_1.wait_for_refresh(Some(&asset.asset_id));
    party.wait_for_transfer_status_sender(Some(&asset.asset_id), &txid, TransferStatus::Settled);

    // post the same consignment to the invoice of rcv_party_2 (which advertises cleartext, so the
    // consignment can be posted as is)
    let receive_data_2 = rcv_party_2
        .wallet
        .blind_receive(
            Some(rcv_party_2.online),
            None,
            Assignment::Any,
            ReceiveAmountPolicy::Whatever,
            default_rcv_expiration(),
            TRANSPORT_ENDPOINTS.clone(),
            MIN_CONFIRMATIONS,
            Some(Encryption::Unsupported),
            None,
        )
        .unwrap();
    let consignment_path = party
        .wallet
        .get_send_consignment_path(&asset.asset_id, &txid);
    let (_, transfer_id) = post_test_consignment(
        &get_proxy_client(None),
        &receive_data_2.recipient_id,
        &receive_data_2.public_key,
        &consignment_path,
        &hash_bytes_hex(&std::fs::read(&consignment_path).unwrap()),
    );

    // rcv_party_2 downloads the consignment and refuses it, receiving nothing: the consignment is
    // genuine, carries the hash it's posted with, comes from a valid sender key and is of a schema
    // the any-asset invoice accepts, so the only check left to refuse it is the one looking for a
    // terminal paying the recipient (the refusal reason isn't observable otherwise, as the NACK
    // finds no operation on the sender proxy)
    rcv_party_2.wait_for_refresh(None);
    let transfer = rcv_party_2.get_test_transfer_recipient(&receive_data_2.recipient_id);
    assert_eq!(transfer.proxy_transfer_id, Some(transfer_id));
    assert!(rcv_party_2.check_test_transfer_status_recipient(
        &receive_data_2.recipient_id,
        TransferStatus::Failed
    ));
    assert!(rcv_party_2.list_unspents(false).iter().all(|u| {
        u.rgb_allocations
            .iter()
            .all(|a| a.asset_id.as_ref() != Some(&asset.asset_id))
    }));
}

/// A link right can be assigned to any UTXO by the genesis of an asset, which needs no witness: it
/// ends up on a UTXO of a wallet which doesn't initially track it as it doesn't know the asset and,
/// once known, moves it along when spending the UTXO, tracking it from then on. If the UTXO is
/// spent before the wallet knows the asset, the link right is lost.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn link_right_on_wallet_utxo() {
    initialize();

    let amount: u64 = 66;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // issue an asset whose genesis assigns a link right to a UTXO of the recipient (an issuer can
    // target any UTXO it knows of, e.g. one it created with an earlier witness transfer): here it's
    // the same UTXO of a blind receive, read from the recipient's DB, so that the recipient gets
    // the asset on it and then spends it when sending the asset back
    let receive_data = rcv_party.blind_receive();
    let transfer = rcv_party.get_test_transfer_recipient(&receive_data.recipient_id);
    let Some(RecipientTypeFull::Blind { unblinded_utxo }) = transfer.recipient_type else {
        panic!("blind receive expected");
    };
    let receive_outpoint = OutPoint::from(unblinded_utxo);
    MOCK_IFA_LINK_RIGHT.replace(Some(party.wallet.get_builder_seal(receive_outpoint)));
    let asset = party.issue_asset_ifa(None, None, None);

    // send to the blind receive and settle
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
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    mine(false);
    rcv_party.wait_for_refresh(Some(&asset.asset_id));
    party.wait_for_transfer_status_sender(Some(&asset.asset_id), &txid, TransferStatus::Settled);

    // the link right is on the UTXO of the blind receive
    assert_eq!(
        link_right_outpoints(&rcv_party.wallet, &asset.asset_id),
        vec![receive_outpoint]
    );

    // spending the UTXO moves the link right along, to another UTXO
    let receive_data_back = party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount),
            recipient_id: receive_data_back.recipient_id.clone(),
            public_key: Some(receive_data_back.public_key.clone()),
            expiration_timestamp: Some(receive_data_back.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid = rcv_party.send_retry(&recipient_map);
    assert!(!txid.is_empty());
    party.wait_for_refresh(None);
    rcv_party.wait_for_refresh(Some(&asset.asset_id));
    mine(false);
    party.wait_for_refresh(Some(&asset.asset_id));
    rcv_party.wait_for_transfer_status_sender(
        Some(&asset.asset_id),
        &txid,
        TransferStatus::Settled,
    );
    let link_right_outpoints = link_right_outpoints(&rcv_party.wallet, &asset.asset_id);
    assert_eq!(link_right_outpoints.len(), 1);
    assert_ne!(link_right_outpoints[0], receive_outpoint);
    let link_right_unspent = rcv_party
        .list_unspents(false)
        .into_iter()
        .find(|u| OutPoint::from(u.utxo.outpoint.clone()) == link_right_outpoints[0])
        .unwrap();
    assert!(
        link_right_unspent
            .rgb_allocations
            .iter()
            .any(|a| a.asset_id.as_ref() == Some(&asset.asset_id)
                && a.assignment == Assignment::LinkRight)
    );
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn recipient_operation_expired() {
    initialize();

    let amount: u64 = 66;

    let mut party = get_funded_party!();
    let mut rcv_party_1 = get_funded_party!();
    let mut rcv_party_2 = get_funded_party!();

    let asset = party.issue_asset_nia(None);

    let receive_data_1 = rcv_party_1.blind_receive();
    let receive_data_2 = rcv_party_2.blind_receive();
    // batch send (2 recipients) with a short operation expiration
    // allow operations expiring within seconds
    MOCK_CLOCK_SKEW_MARGIN.replace(Some(1));
    let expiration = (now().unix_timestamp() + 20) as u64;
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![
            Recipient {
                assignment: Assignment::Fungible(amount),
                recipient_id: receive_data_1.recipient_id.clone(),
                public_key: Some(receive_data_1.public_key.clone()),
                expiration_timestamp: Some(receive_data_1.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            },
            Recipient {
                assignment: Assignment::Fungible(amount),
                recipient_id: receive_data_2.recipient_id.clone(),
                public_key: Some(receive_data_2.public_key.clone()),
                expiration_timestamp: Some(receive_data_2.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            },
        ],
    )]);
    let txid = party.send(recipient_map, FEE_RATE, Some(expiration)).txid;
    assert!(!txid.is_empty());

    // recipient 1 ACKs but recipient 2 does not, so the TX is not released: recipient 1 sits in
    // WaitingBroadcast
    rcv_party_1.wait_for_refresh(None);
    assert!(rcv_party_1.check_test_transfer_status_recipient(
        &receive_data_1.recipient_id,
        TransferStatus::WaitingBroadcast
    ));

    // wait for the operation to expire on the proxy
    let sleep_secs = std::cmp::max(expiration as i64 - now().unix_timestamp() + 2, 0) as u64;
    std::thread::sleep(Duration::from_secs(sleep_secs));

    // recipient 1 polls again: the proxy reports the operation expired (-105) and the transfer fails
    rcv_party_1.wait_for_transfer_status_recipient(
        None,
        &receive_data_1.recipient_id,
        TransferStatus::Failed,
    );
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn sender_expired_after_recipient_ack() {
    initialize();

    let amount: u64 = 66;
    let skew_margin: u32 = 5;
    MOCK_CLOCK_SKEW_MARGIN.replace(Some(skew_margin));

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let asset = party.issue_asset_nia(None);

    let receive_data = rcv_party.blind_receive();
    let expiration = (now().unix_timestamp() + 20) as u64;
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
    let txid = party.send(recipient_map, FEE_RATE, Some(expiration)).txid;
    assert!(!txid.is_empty());

    // the recipient ACKs before the expiration: the proxy releases the TX, which gets broadcast
    rcv_party.wait_for_refresh(None);
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data.recipient_id,
        TransferStatus::WaitingConfirmations
    ));

    // the sender only learns about the ACK after the expiration (passed on the proxy's clock too)
    let sleep_secs = std::cmp::max(
        expiration as i64 + i64::from(skew_margin) - now().unix_timestamp() + 2,
        0,
    ) as u64;
    std::thread::sleep(Duration::from_secs(sleep_secs));

    // the TX has been released, so the expired transfer must not be failed: it progresses instead
    party.fail_transfers_all();
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::WaitingConfirmations));

    // the transfer settles on both sides
    mine(false);
    rcv_party.wait_for_transfer_status_recipient(
        None,
        &receive_data.recipient_id,
        TransferStatus::Settled,
    );
    party.wait_for_transfer_status_sender(None, &txid, TransferStatus::Settled);
}

/// The sender proxy drops its data (e.g. a reset) while outgoing operations are pending: ack.get
/// reports them as unknown, which the sender tolerates by resolving each one via the chain. An
/// operation whose TX is not on-chain can only be failed once its broadcast deadline (expiration
/// plus the sender proxy retention grace) has passed on the proxy's clock too
/// (`v1.0-changes-spec.md` 6.2).
#[cfg(feature = "electrum")]
#[test]
#[serial]
fn sender_proxy_lost_operation() {
    initialize();

    let amount: u64 = 66;
    let skew_margin: u32 = 15;
    let retention_grace: u32 = 10;
    MOCK_CLOCK_SKEW_MARGIN.replace(Some(skew_margin));
    MOCK_RETENTION_GRACE.replace(Some(retention_grace));
    MOCK_MIN_RETENTION_GRACE.replace(Some(0));
    let sleep_until = |timestamp: i64| {
        let sleep_secs = std::cmp::max(timestamp - now().unix_timestamp(), 0) as u64;
        std::thread::sleep(Duration::from_secs(sleep_secs));
    };

    let mut party = get_funded_party!();
    let mut rcv_party_1 = get_funded_party!();
    let mut rcv_party_2 = get_funded_party!();
    let mut rcv_party_3 = get_funded_party!();

    // one asset per transfer, as the change of a pending transfer is not spendable yet
    let asset_1 = party.issue_asset_nia(None);
    let asset_2 = party.issue_asset_nia(None);
    let asset_3 = party.issue_asset_nia(None);

    // transfer 1: the recipient ACKs, obtains the TX and broadcasts it, before the sender
    // retrieves the ACK
    let receive_data_1 = rcv_party_1.blind_receive();
    let recipient_map = HashMap::from([(
        asset_1.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount),
            recipient_id: receive_data_1.recipient_id.clone(),
            public_key: Some(receive_data_1.public_key.clone()),
            expiration_timestamp: Some(receive_data_1.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid_1 = party.send_retry(&recipient_map);
    assert!(!txid_1.is_empty());
    rcv_party_1.wait_for_refresh(None);
    assert!(rcv_party_1.check_test_transfer_status_recipient(
        &receive_data_1.recipient_id,
        TransferStatus::WaitingConfirmations
    ));

    // transfers 2 and 3: the recipients never respond, so their TXs are never released nor
    // broadcast; both have a short operation expiration
    let expiration = now().unix_timestamp() + 30;
    let mut send_unanswered = |asset_id: &str, rcv_party: &mut SinglesigParty| {
        let receive_data = rcv_party.blind_receive();
        let recipient_map = HashMap::from([(
            asset_id.to_string(),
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
        let txid = party
            .send(recipient_map, FEE_RATE, Some(expiration as u64))
            .txid;
        assert!(!txid.is_empty());
        txid
    };
    let txid_2 = send_unanswered(&asset_2.asset_id, &mut rcv_party_2);
    let txid_3 = send_unanswered(&asset_3.asset_id, &mut rcv_party_3);

    // the sender proxy loses all operations
    reset_proxy();

    // transfer 1 (TX on-chain): failing it is denied, as its TX is found on-chain and the
    // transfer progresses instead
    let (_, _, batch_transfer_1) = party.get_test_transfer_sender(&txid_1);
    let res = party.fail_transfers(Some(batch_transfer_1.idx), false, false);
    assert!(
        matches!(res, Err(Error::CannotFailBatchTransfer)),
        "expected CannotFailBatchTransfer, got: {res:?}"
    );
    assert!(party.check_test_transfer_status_sender(&txid_1, TransferStatus::WaitingConfirmations));

    // transfers 2 and 3 (TX not on-chain): the refresh reports the unknown operation and leaves
    // them pending
    let (_, _, batch_transfer_2) = party.get_test_transfer_sender(&txid_2);
    let (_, _, batch_transfer_3) = party.get_test_transfer_sender(&txid_3);
    let refresh_res = party.refresh_result(None, &[]).unwrap();
    assert_matches!(
        refresh_res[&batch_transfer_2.idx].failure,
        Some(Error::OperationNotFound)
    );
    assert_matches!(
        refresh_res[&batch_transfer_3.idx].failure,
        Some(Error::OperationNotFound)
    );
    assert!(party.check_test_transfer_status_sender(&txid_2, TransferStatus::WaitingCounterparty));
    assert!(party.check_test_transfer_status_sender(&txid_3, TransferStatus::WaitingCounterparty));
    let assert_cannot_fail_yet = |party: &mut SinglesigParty| {
        let res = party.fail_transfers(Some(batch_transfer_2.idx), false, false);
        assert!(
            matches!(res, Err(Error::CannotFailBatchTransfer)),
            "expected CannotFailBatchTransfer, got: {res:?}"
        );
        assert!(!party.fail_transfers_all());
        assert!(
            party.check_test_transfer_status_sender(&txid_2, TransferStatus::WaitingCounterparty)
        );
        assert!(
            party.check_test_transfer_status_sender(&txid_3, TransferStatus::WaitingCounterparty)
        );
    };

    // before the expiration they cannot be failed: the proxy might recover the operations and
    // release the TXs until then
    assert!(
        now().unix_timestamp() < expiration,
        "the operations expired before the check: the test setup took longer than the expiration \
        margin, use a later expiration"
    );
    assert_cannot_fail_yet(&mut party);

    // past the expiration, on the proxy's clock too, they still cannot be failed: the proxy might
    // recover the operations and hand out the released TXs until the end of its retention grace
    sleep_until(expiration + i64::from(skew_margin) + 2);
    assert_cannot_fail_yet(&mut party);

    // once the broadcast deadline has passed on the proxy's clock too, nothing is left to wait for
    // and they can be failed, both deliberately and as expired
    sleep_until(expiration + i64::from(retention_grace) + i64::from(skew_margin) + 2);
    assert!(party.fail_transfers_single(batch_transfer_2.idx));
    assert!(party.check_test_transfer_status_sender(&txid_2, TransferStatus::Failed));
    assert!(party.fail_transfers_all());
    assert!(party.check_test_transfer_status_sender(&txid_3, TransferStatus::Failed));

    // transfer 1 settles on both sides
    mine(false);
    rcv_party_1.wait_for_transfer_status_recipient(
        None,
        &receive_data_1.recipient_id,
        TransferStatus::Settled,
    );
    party.wait_for_transfer_status_sender(None, &txid_1, TransferStatus::Settled);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn fail_before_ack_revokes_operation() {
    initialize();

    let amount: u64 = 66;
    // allow the short operation expiration below
    MOCK_CLOCK_SKEW_MARGIN.replace(Some(5));

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let asset = party.issue_asset_nia(None);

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
    let expiration = now().unix_timestamp() + 20;
    let txid = party
        .send(recipient_map, FEE_RATE, Some(expiration as u64))
        .txid;
    assert!(!txid.is_empty());

    // the recipient has not ACKed yet, so the sender can still fail the transfer: ack.clean succeeds
    // and revokes the released-TX copy on the proxy
    let (_, _, batch_transfer) = party.get_test_transfer_sender(&txid);
    assert!(party.fail_transfers_single(batch_transfer.idx));
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::Failed));

    // the recipient can no longer obtain the TX: it ACKs, gets no TX back and, as for a
    // non-compliant proxy, waits for the broadcast, posting the ACK again (v1.0-changes-spec.md 6.4)
    rcv_party.wait_for_refresh(None);
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data.recipient_id,
        TransferStatus::WaitingBroadcast
    ));

    // once the operation has expired the proxy reports it, as the TX never will be released, and
    // the recipient fails the transfer
    let sleep_secs = std::cmp::max(expiration + 2 - now().unix_timestamp(), 0) as u64;
    std::thread::sleep(Duration::from_secs(sleep_secs));
    rcv_party.wait_for_transfer_status_recipient(
        None,
        &receive_data.recipient_id,
        TransferStatus::Failed,
    );
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn fail_after_recipient_ack_refused() {
    initialize();

    let amount: u64 = 66;

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let asset = party.issue_asset_nia(None);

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

    // the recipient ACKs: a single-recipient operation releases the TX on the one ACK and the
    // recipient broadcasts it
    rcv_party.wait_for_refresh(None);
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data.recipient_id,
        TransferStatus::WaitingConfirmations
    ));

    // the sender can no longer fail the transfer once the recipient has accepted it: the fail's
    // internal refresh sees the ACK and progresses the transfer (and, in the not-yet-broadcast case,
    // the sender-proxy ack.clean would itself be denied because the TX was already released, mapped
    // internally to ProxyTxAlreadyReleased). Either way the user-facing outcome is the same:
    let (_, _, batch_transfer) = party.get_test_transfer_sender(&txid);
    let res = party.fail_transfers(Some(batch_transfer.idx), false, false);
    assert!(
        matches!(res, Err(Error::CannotFailBatchTransfer)),
        "expected CannotFailBatchTransfer, got: {res:?}"
    );
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn no_change_on_pending_send() {
    initialize();

    let amount_1: u64 = 66;
    let amount_2: u64 = 32;

    // wallets
    let mut party = get_funded_noutxo_party!();
    let mut rcv_party = get_funded_party!();
    party.create_utxos(true, Some(3), None, FEE_RATE, None);

    // issue 1 + get its UTXO
    let asset_1 = party.issue_asset_nia(None);
    let unspents = party.list_unspents(false);
    let unspent_1 = unspents
        .iter()
        .find(|u| {
            u.rgb_allocations
                .iter()
                .any(|a| a.asset_id == Some(asset_1.asset_id.clone()))
        })
        .unwrap();
    // issue 2
    let asset_2 = party.issue_asset_nia(Some(&[AMOUNT * 2]));

    party.show_unspent_colorings("before 1st send");
    // send asset_1
    let receive_data = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset_1.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount_1),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid_1 = party.send_retry(&recipient_map);
    assert!(!txid_1.is_empty());

    // send asset_2 (send_1 in WaitingCounterparty)
    party.show_unspent_colorings("before 2nd send");
    let receive_data = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset_2.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount_2),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let send_result = party.send_result(&recipient_map).unwrap();
    let txid_2 = send_result.txid;
    assert!(!txid_2.is_empty());
    // check change was not allocated on issue 1 UTXO (pending Input coloring)
    assert!(!unspent_1.rgb_allocations.iter().any(|a| !a.settled));
    // fail send asset_2
    party.fail_transfers_single(send_result.batch_transfer_idx);

    // progress send_1 to WaitingConfirmations
    party.show_unspent_colorings("before refresh");
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset_1.asset_id));

    // send asset_2 (send_1 in WaitingConfirmations)
    party.show_unspent_colorings("before 3rd send");
    let receive_data = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset_2.asset_id,
        vec![Recipient {
            assignment: Assignment::Fungible(amount_2),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid_3 = party.send_retry(&recipient_map);
    assert!(!txid_3.is_empty());
    party.show_unspent_colorings("after 3rd send");
    // check change was not allocated on issue 1 UTXO (pending Input coloring)
    assert!(!unspent_1.rgb_allocations.iter().any(|a| !a.settled));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn schema_assignment_combinations() {
    initialize();

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();
    // more UTXOs to have free allocation slots
    party.create_utxos_default();

    let receive_data = rcv_party.blind_receive();
    // all the assignment kinds, with a zero amount where they have one (the iterator's default),
    // so that a supported assignment is rejected right after passing the assignment check, before
    // sending anything
    let assignments: Vec<Assignment> = Assignment::iter().collect();
    for schema in AssetSchema::iter() {
        let asset_id = party.issue_asset_of_schema(schema);
        for assignment in &assignments {
            let recipient_map = HashMap::from([(
                asset_id.clone(),
                vec![blind_recipient(&receive_data, assignment.clone())],
            )]);
            let supported = schema_supports_assignment(schema, assignment);
            let has_amount = matches!(
                assignment,
                Assignment::Fungible(_) | Assignment::InflationRight(_)
            );
            if supported && !has_amount {
                // there's no way to fail right after the assignment check, a successful send is
                // covered by the other tests
                continue;
            }
            let result = party.send_begin_result(&recipient_map);
            let context = format!("schema {schema:?}, assignment {assignment:?}");
            if supported {
                assert!(
                    matches!(result, Err(Error::InvalidAmountZero)),
                    "{context}: {result:?}"
                );
            } else {
                assert!(
                    matches!(result, Err(Error::InvalidAssignment)),
                    "{context}: {result:?}"
                );
            }
        }
    }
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
    let result = offline_party.wallet.send(
        Online { id: 0 },
        HashMap::new(),
        false,
        FEE_RATE,
        MIN_CONFIRMATIONS,
        default_send_expiration(),
        Some(PROXY_ENDPOINT.clone()),
    );
    assert_matches!(result, Err(Error::Offline));
    let result = offline_party.wallet.send_begin(
        Online { id: 0 },
        HashMap::new(),
        false,
        FEE_RATE,
        MIN_CONFIRMATIONS,
        default_send_expiration(),
        Some(PROXY_ENDPOINT.clone()),
        false,
    );
    assert_matches!(result, Err(Error::Offline));
    let result = offline_party.wallet.send_end(Online { id: 0 }, s!(""));
    assert_matches!(result, Err(Error::Offline));

    // === online tests

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // issue asset
    let asset = party.issue_asset_nia(None);
    // blind
    let receive_data = rcv_party.blind_receive();

    // invalid recipient map: empty
    let recipient_map = HashMap::new();
    let result = party.send_begin_result(&recipient_map).unwrap_err();
    assert!(matches!(result, Error::InvalidRecipientMap));

    // invalid recipient map: no recipients
    let recipient_map = HashMap::from([(asset.asset_id.clone(), vec![])]);
    let result = party.send_begin_result(&recipient_map).unwrap_err();
    assert!(matches!(result, Error::InvalidRecipientMap));

    // invalid input (asset id)
    let recipient_map = HashMap::from([(
        s!("rgb1inexistent"),
        vec![Recipient {
            assignment: Assignment::Fungible(AMOUNT / 2),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let result = party.send_begin_result(&recipient_map);
    assert!(matches!(result, Err(Error::AssetNotFound { asset_id: _ })));

    // insufficient assets (amount too big)
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(AMOUNT + 1),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let result = party.send_begin_result(&recipient_map);
    let collection = AssignmentsCollection {
        fungible: AMOUNT,
        ..Default::default()
    };
    assert_matches!(result, Err(Error::InsufficientAssignments { asset_id: t, available: a }) if t == asset.asset_id && a == collection);

    // transport endpoints: empty strings are invalid
    let transport_endpoints = vec![s!("")];
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(AMOUNT / 2),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints,
        }],
    )]);
    let result = party.send_begin_result(&recipient_map);
    let msg = s!("transport endpoints cannot be empty strings");
    assert!(matches!(
        result,
        Err(Error::InvalidTransportEndpoints { details: m }) if m == msg
    ));

    // public key: required for a proxy recipient
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(AMOUNT / 2),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: None,
            expiration_timestamp: None,
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let result = party.send_begin_result(&recipient_map);
    let msg = s!("missing recipient public key");
    assert!(matches!(
        result,
        Err(Error::InvalidPubkey { details: m }) if m == msg
    ));

    // public key: not hex
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(AMOUNT / 2),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(s!("not hex")),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let result = party.send_begin_result(&recipient_map);
    let msg = s!("recipient public key is not valid hex");
    assert!(matches!(
        result,
        Err(Error::InvalidPubkey { details: m }) if m == msg
    ));

    // public key: not an Ed25519 key
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(AMOUNT / 2),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(s!("0011")),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let result = party.send_begin_result(&recipient_map);
    assert!(matches!(result, Err(Error::InvalidPubkey { details: _ })));

    // invoice expiration: required for a proxy recipient, must not have passed and must leave
    // enough time after the operation expiration
    let recipient_map_with_expiration = |expiration_timestamp: Option<u64>| {
        HashMap::from([(
            asset.asset_id.clone(),
            vec![Recipient {
                assignment: Assignment::Fungible(AMOUNT / 2),
                recipient_id: receive_data.recipient_id.clone(),
                public_key: Some(receive_data.public_key.clone()),
                expiration_timestamp,
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            }],
        )])
    };
    let result = party.send_begin_result(&recipient_map_with_expiration(None));
    let msg = s!("missing invoice expiration");
    assert!(matches!(
        result,
        Err(Error::InvalidRecipientData { details: m }) if m == msg
    ));
    let now_ts = now().unix_timestamp() as u64;
    let result = party.send_begin_result(&recipient_map_with_expiration(Some(now_ts - 1)));
    assert_matches!(result, Err(Error::InvoiceExpired));
    let invoice_expiration = default_send_expiration() + INVOICE_EXPIRATION_MARGIN_SECS as u64 - 60;
    let result = party.send_begin_result(&recipient_map_with_expiration(Some(invoice_expiration)));
    assert_matches!(result, Err(Error::InvalidExpiration));
    // an invoice expiration too far in the future is refused as well, as it bounds the broadcast
    // deadline derived from the expiration the sender proxy returns. The timestamp is derived from
    // a fresh clock reading at each use, with a margin over the limit, so the time spent in the
    // other calls cannot bring it back inside the allowed range
    let far_expiration = || now().unix_timestamp() as u64 + u64::from(MAX_EXPIRATION_SECS) + 60;
    let result = party.send_begin_result(&recipient_map_with_expiration(Some(far_expiration())));
    assert_matches!(result, Err(Error::InvalidExpiration));

    // operation expiration too far in the future
    let result = party.wallet.send_begin(
        party.online,
        recipient_map_with_expiration(Some(default_rcv_expiration())),
        false,
        FEE_RATE,
        MIN_CONFIRMATIONS,
        far_expiration(),
        Some(PROXY_ENDPOINT.clone()),
        false,
    );
    assert_matches!(result, Err(Error::InvalidExpiration));

    // operation expiration: must leave at least the clock skew margin
    let result = party.wallet.send_begin(
        party.online,
        recipient_map_with_expiration(Some(receive_data.expiration_timestamp)),
        false,
        FEE_RATE,
        MIN_CONFIRMATIONS,
        now().unix_timestamp() as u64 + PROXY_CLOCK_SKEW_MARGIN_SECS as u64 - 60,
        Some(PROXY_ENDPOINT.clone()),
        false,
    );
    assert_matches!(result, Err(Error::InvalidExpiration));

    // witness blinding: derived for a proxy recipient, so it cannot be provided
    let witness_receive_data = rcv_party.witness_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(AMOUNT / 2),
            recipient_id: witness_receive_data.recipient_id.clone(),
            public_key: Some(witness_receive_data.public_key.clone()),
            expiration_timestamp: Some(witness_receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: Some(WitnessData {
                amount_sat: 1000,
                blinding: Some(7777),
            }),
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let result = party.send_begin_result(&recipient_map);
    let msg = s!("cannot provide a blinding for a witness recipient with transport endpoints");
    assert!(matches!(
        result,
        Err(Error::InvalidRecipientData { details: m }) if m == msg
    ));

    // sender transport endpoint: required for a proxy recipient
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(AMOUNT / 2),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let result = party.wallet.send_begin(
        party.online,
        recipient_map,
        false,
        FEE_RATE,
        MIN_CONFIRMATIONS,
        default_send_expiration(),
        None,
        false,
    );
    let msg = s!("missing sender transport endpoint");
    assert!(matches!(
        result,
        Err(Error::InvalidTransportEndpoint { details: m }) if m == msg
    ));

    // sender transport endpoint: validated even when unused (out-of-band recipient)
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(AMOUNT / 2),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: None,
            expiration_timestamp: None,
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: vec![],
        }],
    )]);
    let result = party.wallet.send_begin(
        party.online,
        recipient_map,
        false,
        FEE_RATE,
        MIN_CONFIRMATIONS,
        default_send_expiration(),
        Some(s!("not a transport endpoint")),
        false,
    );
    assert!(matches!(
        result,
        Err(Error::InvalidTransportEndpoint { details: _ })
    ));

    // transport endpoints: malformed
    let transport_endpoints = vec![s!("malformed")];
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(AMOUNT / 2),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints,
        }],
    )]);
    let result = party.send_begin_result(&recipient_map);
    assert!(matches!(
        result,
        Err(Error::InvalidTransportEndpoint { details: _ })
    ));

    // transport endpoints: unknown transport type
    let transport_endpoints = vec![format!("unknown:{PROXY_HOST}")];
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(AMOUNT / 2),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints,
        }],
    )]);
    let result = party.send_begin_result(&recipient_map);
    assert!(matches!(
        result,
        Err(Error::InvalidTransportEndpoint { details: _ })
    ));

    // transport endpoints: more than 1
    let transport_endpoints = vec![
        format!("rpc://{PROXY_HOST}"),
        format!("rpc://{PROXY_HOST_AUTH}"),
    ];
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(AMOUNT / 2),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints,
        }],
    )]);
    let result = party.send_begin_result(&recipient_map);
    let msg = s!("library supports at max 1 transport endpoints");
    assert!(matches!(
        result,
        Err(Error::InvalidTransportEndpoints { details: m }) if m == msg
    ));

    // more transport endpoints than allowed, to check the limit and the endpoints validation
    MOCK_MAX_TRANSPORT_ENDPOINTS.replace(Some(3));

    // transport endpoints: no valid endpoints (down, modified)
    let transport_endpoints = vec![
        "rpc://127.6.6.6:7777/json-rpc".to_string(),
        format!("rpc://{PROXY_HOST_MOD_PROTO}"),
    ];
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(AMOUNT / 2),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints,
        }],
    )]);
    let result = party.send_begin_result(&recipient_map);
    let msg = s!("no valid transport endpoints");
    assert!(matches!(
        result,
        Err(Error::InvalidTransportEndpoints { details: m }) if m == msg
    ));

    // transport endpoints: too many endpoints
    let transport_endpoints = vec![
        "rgbhttpjsonrpc:127.0.0.1:3000/json-rpc".to_string(),
        "rgbhttpjsonrpc:127.0.0.1:3001/json-rpc".to_string(),
        "rgbhttpjsonrpc:127.0.0.1:3002/json-rpc".to_string(),
        "rgbhttpjsonrpc:127.0.0.1:3003/json-rpc".to_string(),
    ];
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(AMOUNT / 2),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints,
        }],
    )]);
    let result = party.send_begin_result(&recipient_map);
    let msg = s!("library supports at max 3 transport endpoints");
    assert!(matches!(
        result,
        Err(Error::InvalidTransportEndpoints { details: m }) if m == msg
    ));
    MOCK_MAX_TRANSPORT_ENDPOINTS.replace(None);

    // fee min
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(AMOUNT / 2),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let result = party.wallet.send_begin(
        party.online,
        recipient_map.clone(),
        false,
        0,
        MIN_CONFIRMATIONS,
        default_send_expiration(),
        Some(PROXY_ENDPOINT.clone()),
        false,
    );
    assert!(matches!(result, Err(Error::InvalidFeeRate { details: m }) if m == FEE_MSG_LOW));

    // fee overflow
    let result = party.wallet.send_begin(
        party.online,
        recipient_map.clone(),
        false,
        u64::MAX,
        MIN_CONFIRMATIONS,
        default_send_expiration(),
        Some(PROXY_ENDPOINT.clone()),
        false,
    );
    assert!(matches!(result, Err(Error::InvalidFeeRate { details: m }) if m == FEE_MSG_OVER));

    // duplicated recipient ID
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![
            Recipient {
                assignment: Assignment::Fungible(AMOUNT / 2),
                recipient_id: receive_data.recipient_id.clone(),
                public_key: Some(receive_data.public_key.clone()),
                expiration_timestamp: Some(receive_data.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            },
            Recipient {
                assignment: Assignment::Fungible(AMOUNT / 3),
                recipient_id: receive_data.recipient_id.clone(),
                public_key: Some(receive_data.public_key.clone()),
                expiration_timestamp: Some(receive_data.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            },
        ],
    )]);
    let result = party.send_begin_result(&recipient_map);
    assert!(matches!(result, Err(Error::RecipientIDDuplicated)));

    // amount 0
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(0),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let result = party.send_begin_result(&recipient_map);
    assert!(matches!(result, Err(Error::InvalidAmountZero)));

    // blinded with witness data
    let receive_data_blinded = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(1),
            recipient_id: receive_data_blinded.recipient_id.clone(),
            public_key: Some(receive_data_blinded.public_key.clone()),
            expiration_timestamp: Some(receive_data_blinded.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: Some(WitnessData {
                amount_sat: 1000,
                blinding: None,
            }),
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let result = party.send_begin_result(&recipient_map);
    let details = "cannot provide witness data for a blinded recipient";
    assert!(matches!(result, Err(Error::InvalidRecipientData { details: m }) if m == details));

    // witness with no witness data
    let receive_data_witness = rcv_party.witness_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(1),
            recipient_id: receive_data_witness.recipient_id.clone(),
            public_key: Some(receive_data_witness.public_key.clone()),
            expiration_timestamp: Some(receive_data_witness.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let result = party.send_begin_result(&recipient_map);
    let details = "missing witness data for a witness recipient";
    assert!(matches!(result, Err(Error::InvalidRecipientData { details: m }) if m == details));

    // output below dust limit
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(AMOUNT / 2),
            recipient_id: receive_data_witness.recipient_id.clone(),
            public_key: Some(receive_data_witness.public_key.clone()),
            expiration_timestamp: Some(receive_data_witness.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: Some(WitnessData {
                amount_sat: 0,
                blinding: None,
            }),
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let result = party.send_begin_result(&recipient_map);
    assert!(matches!(result, Err(Error::OutputBelowDustLimit)));

    // unsupported layer 1
    println!("setting MOCK_CHAIN_NET");
    MOCK_CHAIN_NET.replace(Some(ChainNet::LiquidTestnet));
    let receive_data_liquid = rcv_party.witness_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(1),
            recipient_id: receive_data_liquid.recipient_id,
            public_key: Some(receive_data_liquid.public_key.clone()),
            expiration_timestamp: Some(receive_data_liquid.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: Some(WitnessData {
                amount_sat: 1000,
                blinding: None,
            }),
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let result = party.send_begin_result(&recipient_map);
    assert!(matches!(result, Err(Error::InvalidRecipientNetwork)));

    // transport endpoints: no valid endpoints. In v1.0 the recipient reserves its ID on a proxy at
    // receive time, so a receive whose only endpoint is a proxy with an unsupported protocol
    // version fails immediately
    let transport_endpoints = vec![format!("rpc://{PROXY_HOST_MOD_PROTO}")];
    let result = rcv_party.wallet.blind_receive(
        Some(rcv_party.online),
        None,
        Assignment::Any,
        ReceiveAmountPolicy::Whatever,
        default_rcv_expiration(),
        transport_endpoints,
        MIN_CONFIRMATIONS,
        None,
        None,
    );
    assert!(matches!(result, Err(Error::NoValidTransportEndpoint)));

    // send_end with the PSBT of another operation
    let asset_ifa = party.issue_asset_ifa(None, None, None);
    let unsigned_psbt = party.burn_begin(&asset_ifa.asset_id, 1, None);
    let signed_psbt = party.wallet.sign_psbt(unsigned_psbt, None).unwrap();
    let txid = Psbt::from_str(&signed_psbt)
        .unwrap()
        .unsigned_tx
        .compute_txid()
        .to_string();
    let result = party.wallet.send_end(party.online, signed_psbt);
    assert_matches!(result, Err(Error::WrongOperation { txid: t }) if t == txid);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn pending_incoming_transfer_fail() {
    initialize();

    let amount_1: u64 = 66;
    let amount_2: u64 = 33;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_noutxo_party!();
    rcv_party.create_utxos(false, Some(1), None, FEE_RATE, None);

    // issue
    let asset = party.issue_asset_nia(None);

    //
    // 1st transfer
    //

    // send
    let receive_data_1 = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount_1),
            recipient_id: receive_data_1.recipient_id.clone(),
            public_key: Some(receive_data_1.public_key.clone()),
            expiration_timestamp: Some(receive_data_1.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid_1 = party.send_retry(&recipient_map);
    assert!(!txid_1.is_empty());

    // take transfers from WaitingCounterparty to Settled
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    mine(false);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));

    party.show_unspent_colorings("sender after 1st send, settled");
    rcv_party.show_unspent_colorings("receiver after 1st send, settled");

    //
    // 2nd transfer
    //

    // add a blind to the same UTXO
    let _receive_data_2 = rcv_party.blind_receive();
    rcv_party.show_unspent_colorings("receiver after 2nd blind");

    // send from receiving wallet, 1st receive Settled, 2nd one still pending
    let receive_data = party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount_2),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    // check input allocation is blocked by pending receive
    party.show_unspent_colorings("sender after 2nd send, WaitingCounterparty");
    rcv_party.show_unspent_colorings("receiver after 2nd send, WaitingCounterparty");
    let result = rcv_party.send_result(&recipient_map);
    assert_matches!(result, Err(Error::InsufficientAssignments { asset_id: t, available: a }) if t == asset.asset_id && a == AssignmentsCollection::default());

    // refresh on both wallets (no transfer status changes)
    // check input allocation is still blocked by pending receive
    assert!(!rcv_party.refresh_all());
    assert!(!party.refresh_asset(&asset.asset_id));
    let result = rcv_party.send_result(&recipient_map);
    assert_matches!(result, Err(Error::InsufficientAssignments { asset_id: t, available: a }) if t == asset.asset_id && a == AssignmentsCollection::default());
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn pending_outgoing_transfer_fail() {
    initialize();

    let amount: u64 = 66;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_empty_party!();

    // issue asset
    let asset = party.issue_asset_nia(None);

    // 1st send
    let receive_data = rcv_party.witness_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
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
    let txid = party.send_retry(&recipient_map);
    assert!(!txid.is_empty());

    party.show_unspent_colorings("sender after 1st send");

    // check change UTXO has exists = false and unspents list it
    let (transfer, _, _) = party.get_test_transfer_sender(&txid);
    let (transfer_data, _) = party.get_test_transfer_data(&transfer);
    let unspents = party.list_unspents_with_sync(false);
    let change_unspent = unspents
        .iter()
        .find(|u| transfer_data.change_utxos.contains(&u.utxo.outpoint))
        .unwrap();
    assert!(!change_unspent.utxo.exists);
    assert_eq!(unspents.len(), UTXO_NUM as usize + 2);
    assert_eq!(
        unspents
            .iter()
            .filter(|u| u.utxo.colorable && u.utxo.exists)
            .count(),
        UTXO_NUM as usize
    );
    assert_eq!(
        unspents
            .iter()
            .filter(|u| u.utxo.colorable && !u.utxo.exists)
            .count(),
        1
    );
    assert_eq!(unspents.iter().filter(|u| !u.utxo.colorable).count(), 1);

    // 2nd send (1st still pending)
    let receive_data = rcv_party.witness_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount / 2),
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
    // check input allocation is blocked by pending send
    let result = party.send_result(&recipient_map);
    assert_matches!(result, Err(Error::InsufficientAssignments { asset_id: t, available: a }) if t == asset.asset_id && a == AssignmentsCollection::default());

    // take transfer from WaitingCounterparty to WaitingConfirmations
    // check input allocation is still blocked by pending send
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    let result = party.send_result(&recipient_map);
    assert_matches!(result, Err(Error::InsufficientAssignments { asset_id: t, available: a }) if t == asset.asset_id && a == AssignmentsCollection::default());
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn pending_transfer_input_fail() {
    initialize();

    let amount: u64 = 66;

    // wallets
    let mut party = get_funded_noutxo_party!();
    let mut rcv_party = get_funded_party!();
    party.create_utxos(false, Some(1), None, FEE_RATE, None);

    // issue
    let asset = party.issue_asset_nia(None);

    // blind with sender wallet to create a pending transfer
    let _receive_data = party.blind_receive();
    party.show_unspent_colorings("sender after blind");

    // send and check it fails as the issuance UTXO is "blocked" by the pending receive operation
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
    let result = party.send_result(&recipient_map);
    assert_matches!(result, Err(Error::InsufficientAssignments { asset_id: t, available: a }) if t == asset.asset_id && a == AssignmentsCollection::default());
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn already_used_fail() {
    initialize();

    let amount: u64 = 66;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // issue asset to 3 UTXOs
    let asset = party.issue_asset_nia(Some(&[AMOUNT, AMOUNT * 2, AMOUNT * 3]));

    // 1st transfer
    let receive_data = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id,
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

    // 2nd transfer to the same (single-use) invoice
    let result = party.send_result(&recipient_map);
    assert!(matches!(result, Err(Error::InvoiceQuotaExceeded)));
}

/// A send to an invoice that no proxy knows is refused before anything is posted.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn invoice_not_reserved_fail() {
    initialize();

    let amount: u64 = 66;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let asset = party.issue_asset_nia(None);

    // the recipient ID of a receive with the pubkey of another one derive an unreserved invoice
    let receive_data_1 = rcv_party.blind_receive();
    let receive_data_2 = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id,
        vec![Recipient {
            assignment: Assignment::Fungible(amount),
            recipient_id: receive_data_1.recipient_id.clone(),
            public_key: Some(receive_data_2.public_key.clone()),
            expiration_timestamp: Some(receive_data_1.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let result = party.send_begin_result(&recipient_map);
    assert!(matches!(result, Err(Error::InvoiceNotReserved)));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn cfa_extra_success() {
    initialize();

    // wallets
    let mut party = get_funded_noutxo_party!();
    let mut rcv_party = get_funded_party!();

    // create a single UTXO to issue assets on the same UTXO
    party.create_utxos(true, Some(1), None, FEE_RATE, None);

    // issue NIA
    let asset_nia = party.issue_asset_nia(None);

    // issue CFA
    let amount = 42;
    let _asset_cfa = party.issue_asset_cfa(Some(&[amount]), None);

    let receive_data = rcv_party.blind_receive();

    // send NIA
    let recipient_map = HashMap::from([(
        asset_nia.asset_id,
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

    let (transfers, asset_transfers, _) = party.get_test_transfers_sender(&txid);
    assert_eq!(asset_transfers.len(), 2);
    assert_eq!(transfers.len(), 2);
    let asset_transfer_1 = &asset_transfers[0];
    assert!(asset_transfer_1.user_driven);
    let asset_transfer_2 = &asset_transfers[1];
    assert!(!asset_transfer_2.user_driven);
    let extra_colorings = party.db_colorings_filtered(asset_transfer_2.idx);
    let extra_coloring_input = &extra_colorings[0];
    let extra_coloring_change = &extra_colorings[1];
    assert_eq!(extra_coloring_input.r#type, ColoringType::Input);
    assert_eq!(
        extra_coloring_input.assignment,
        Assignment::Fungible(amount)
    );
    assert_eq!(extra_coloring_change.r#type, ColoringType::Change);
    assert_eq!(
        extra_coloring_change.assignment,
        Assignment::Fungible(amount)
    );
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn uda_extra_success() {
    initialize();

    // wallets
    let mut party = get_funded_noutxo_party!();
    let mut rcv_party = get_funded_party!();

    // create a single UTXO to issue assets on the same UTXO
    party.create_utxos(true, Some(1), None, FEE_RATE, None);

    // issue NIA
    let asset_nia = party.issue_asset_nia(None);

    // issue UDA
    let _asset_uda = party.issue_asset_uda(None, None, vec![]);

    let receive_data = rcv_party.blind_receive();

    // send NIA
    let recipient_map = HashMap::from([(
        asset_nia.asset_id,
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

    let (transfers, asset_transfers, _) = party.get_test_transfers_sender(&txid);
    assert_eq!(asset_transfers.len(), 2);
    assert_eq!(transfers.len(), 2);
    let asset_transfer_1 = &asset_transfers[0];
    assert!(asset_transfer_1.user_driven);
    let asset_transfer_2 = &asset_transfers[1];
    assert!(!asset_transfer_2.user_driven);
    let extra_colorings = party.db_colorings_filtered(asset_transfer_2.idx);
    let extra_coloring_input = &extra_colorings[0];
    let extra_coloring_change = &extra_colorings[1];
    assert_eq!(extra_coloring_input.r#type, ColoringType::Input);
    assert_eq!(extra_coloring_input.assignment, Assignment::NonFungible);
    assert_eq!(extra_coloring_change.r#type, ColoringType::Change);
    assert_eq!(extra_coloring_change.assignment, Assignment::NonFungible);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn psbt_rgb_consumer_success() {
    initialize();

    // create wallet with funds and no UTXOs
    let mut party = get_funded_noutxo_party!();
    let mut rcv_party = get_funded_party!();

    // create 1 UTXO
    println!("utxo 1");
    party.create_utxos(true, Some(1), None, FEE_RATE, None);
    party.show_unspent_colorings("after create utxos 1");

    // issue a NIA asset
    println!("issue 1");
    let asset_nia_a = party.issue_asset_nia(None);
    party.show_unspent_colorings("after issue 1");

    // issue a 2nd NIA asset on the same UTXO
    println!("issue 2");
    let asset_nia_b = party.issue_asset_nia(None);
    party.show_unspent_colorings("after issue 2");

    // create 1 more UTXO for change, up_to false or AllocationsAlreadyAvailable is returned
    println!("utxo 2");
    party.create_utxos(false, Some(1), None, FEE_RATE, None);

    // try to send the 1st asset
    println!("send_begin 1");
    let receive_data_1 = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset_nia_a.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(1),
            recipient_id: receive_data_1.recipient_id.clone(),
            public_key: Some(receive_data_1.public_key.clone()),
            expiration_timestamp: Some(receive_data_1.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let result = party.send_begin_result(&recipient_map).unwrap();
    assert!(!result.psbt.is_empty());
    party.show_unspent_colorings("after send 1");
    party.fail_transfers_single(result.batch_transfer_idx.unwrap());

    // try to send the 2nd asset
    println!("send_begin 2");
    let receive_data_2 = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset_nia_b.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(1),
            recipient_id: receive_data_2.recipient_id.clone(),
            public_key: Some(receive_data_2.public_key.clone()),
            expiration_timestamp: Some(receive_data_2.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let result = party.send_begin_result(&recipient_map).unwrap();
    assert!(!result.psbt.is_empty());
    party.show_unspent_colorings("after send 2");
    party.fail_transfers_single(result.batch_transfer_idx.unwrap());

    // try to send the 1st asset to a recipient and the 2nd to different one
    println!("send_begin 3");
    let receive_data_3a = rcv_party.blind_receive();
    let receive_data_3b = rcv_party.blind_receive();
    let recipient_map = HashMap::from([
        (
            asset_nia_a.asset_id,
            vec![Recipient {
                assignment: Assignment::Fungible(1),
                recipient_id: receive_data_3a.recipient_id.clone(),
                public_key: Some(receive_data_3a.public_key.clone()),
                expiration_timestamp: Some(receive_data_3a.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            }],
        ),
        (
            asset_nia_b.asset_id,
            vec![Recipient {
                assignment: Assignment::Fungible(1),
                recipient_id: receive_data_3b.recipient_id.clone(),
                public_key: Some(receive_data_3b.public_key.clone()),
                expiration_timestamp: Some(receive_data_3b.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            }],
        ),
    ]);
    let result = party.send_begin_result(&recipient_map).unwrap();
    assert!(!result.psbt.is_empty());
    party.show_unspent_colorings("after send 3");
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn insufficient_bitcoins() {
    initialize();

    // wallets
    let mut party = get_funded_noutxo_party!();
    let mut rcv_party = get_funded_party!();

    // create 1 UTXO with not enough bitcoins for a send and send the rest
    party.create_utxos(false, Some(1), Some(TINY_BTC_AMOUNT), FEE_RATE, None);
    party.send_btc(&rcv_party.get_address(), 99_999_000);

    // issue an NIA asset
    let asset_nia_a = party.issue_asset_nia(None);

    // send with no colorable UTXOs available as additional bitcoin inputs and no other funds
    let unspents = party.list_unspents(false);
    assert_eq!(unspents.len(), 1);
    let receive_data_1 = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset_nia_a.asset_id,
        vec![Recipient {
            assignment: Assignment::Fungible(1),
            recipient_id: receive_data_1.recipient_id.clone(),
            public_key: Some(receive_data_1.public_key.clone()),
            expiration_timestamp: Some(receive_data_1.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let result = party.send_begin_result(&recipient_map);
    assert!(matches!(result, Err(Error::InsufficientAllocationSlots)));

    // create 1 UTXO for change (add funds, create UTXO, send the rest)
    fund_wallet(party.get_address());
    party.create_utxos(false, Some(1), Some(TINY_BTC_AMOUNT), FEE_RATE, None);
    party.send_btc(&rcv_party.get_address(), 99_999_000);

    // send works with no colorable UTXOs available as additional bitcoin inputs
    party.wait_for_unspents(false, 2);
    let txid = party.send_retry(&recipient_map);
    assert!(!txid.is_empty());
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn pending_sends_no_shared_inputs() {
    initialize();

    // wallets
    let mut party = get_funded_noutxo_party!();
    let mut rcv_party = get_funded_party!();

    // issue 2 NIA assets, each on a UTXO with not enough bitcoins for a send
    party.create_utxos(false, Some(2), Some(TINY_BTC_AMOUNT), FEE_RATE, None);
    let asset_1 = party.issue_asset_nia(None);
    let asset_2 = party.issue_asset_nia(None);
    let unspents = party.list_unspents(false);
    let asset_outpoints: HashSet<Outpoint> = unspents
        .iter()
        .filter(|u| !u.rgb_allocations.is_empty())
        .map(|u| u.utxo.outpoint.clone())
        .collect();
    assert_eq!(asset_outpoints.len(), 2);

    // create 2 UTXOs with no allocations, to be used as additional bitcoin inputs
    party.create_utxos(false, Some(2), Some(5000), FEE_RATE, None);

    // begin a witness send for each asset, without ending them
    let mut sends = vec![];
    for asset in [&asset_1, &asset_2] {
        let receive_data = rcv_party.witness_receive();
        let recipient_map = HashMap::from([(
            asset.asset_id.clone(),
            vec![Recipient {
                assignment: Assignment::Fungible(1),
                recipient_id: receive_data.recipient_id,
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
        let send_result = party.send_begin_result(&recipient_map).unwrap();
        let psbt = Psbt::from_str(&send_result.psbt).unwrap();
        let inputs: HashSet<Outpoint> = psbt
            .unsigned_tx
            .input
            .iter()
            .map(|i| Outpoint::from(i.previous_output))
            .collect();
        // each send needs an additional bitcoin input
        assert!(inputs.iter().any(|o| !asset_outpoints.contains(o)));
        sends.push((send_result, inputs));
    }
    let (send_1, inputs_1) = &sends[0];
    let (send_2, inputs_2) = &sends[1];
    let batch_transfer_idx_1 = send_1.batch_transfer_idx.unwrap();
    let batch_transfer_idx_2 = send_2.batch_transfer_idx.unwrap();

    // the 2 pending sends must not spend the same UTXO
    assert!(inputs_1.is_disjoint(inputs_2));

    // all inputs of the pending sends are reserved for their batch transfer
    let reserved_for = |party: &SinglesigParty, batch_transfer_idx: i32| -> HashSet<Outpoint> {
        party
            .db_reserved_txos()
            .into_iter()
            .filter(|r| r.reserved_for_colored == Some(batch_transfer_idx))
            .map(Outpoint::from)
            .collect()
    };
    assert_eq!(&reserved_for(&party, batch_transfer_idx_1), inputs_1);
    assert_eq!(&reserved_for(&party, batch_transfer_idx_2), inputs_2);

    // reserved UTXOs can't be used to receive
    let result = party.blind_receive_result();
    assert!(matches!(result, Err(Error::InsufficientAllocationSlots)));

    // failing a pending send releases its reservations
    assert!(party.fail_transfers_single(batch_transfer_idx_1));
    assert!(reserved_for(&party, batch_transfer_idx_1).is_empty());
    assert_eq!(&reserved_for(&party, batch_transfer_idx_2), inputs_2);

    // broadcasting a pending send releases its reservations
    let signed_psbt = party.wallet.sign_psbt(send_2.psbt.clone(), None).unwrap();
    let txid_2 = party
        .wallet
        .send_end(party.online, signed_psbt)
        .unwrap()
        .txid;
    assert_eq!(&reserved_for(&party, batch_transfer_idx_2), inputs_2);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset_2.asset_id));
    assert!(party.check_test_transfer_status_sender(&txid_2, TransferStatus::WaitingConfirmations));
    assert!(party.db_reserved_txos().is_empty());
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn insufficient_allocations_fail() {
    initialize();

    // wallets
    let mut party = get_funded_noutxo_party!();
    let mut rcv_party = get_funded_party!();

    // create 1 UTXO with not enough bitcoins for a send
    party.create_utxos(false, Some(1), Some(TINY_BTC_AMOUNT), FEE_RATE, None);

    // issue an NIA asset
    let asset_nia_a = party.issue_asset_nia(None);

    // send with no colorable UTXOs available as change
    let unspents = party.list_unspents(false);
    assert_eq!(unspents.len(), 2);
    let receive_data_1 = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset_nia_a.asset_id,
        vec![Recipient {
            assignment: Assignment::Fungible(1),
            recipient_id: receive_data_1.recipient_id.clone(),
            public_key: Some(receive_data_1.public_key.clone()),
            expiration_timestamp: Some(receive_data_1.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let result = party.send_begin_result(&recipient_map);
    assert!(matches!(result, Err(Error::InsufficientAllocationSlots)));

    // create 1 more UTXO for change, up_to false or AllocationsAlreadyAvailable is returned
    println!("utxo 2");
    party.create_utxos(false, Some(1), None, FEE_RATE, None);

    // send works with no colorable UTXOs available as additional bitcoin inputs
    let unspents = party.list_unspents(false);
    assert_eq!(unspents.len(), 3);
    let txid = party.send_retry(&recipient_map);
    assert!(!txid.is_empty());
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn insufficient_allocations_success() {
    initialize();

    // wallets
    let mut party = get_funded_noutxo_party!();
    let mut rcv_party = get_funded_party!();

    // create 1 UTXO with not enough bitcoins for a send
    party.create_utxos(false, Some(1), Some(TINY_BTC_AMOUNT), FEE_RATE, None);

    // issue an NIA asset on the unspendable UTXO
    let asset_nia_a = party.issue_asset_nia(None);

    // create 2 more UTXOs, 1 for change + 1 as additional bitcoin input
    party.create_utxos(false, Some(2), None, FEE_RATE, None);

    // send with 1 colorable UTXOs available as additional bitcoin input
    let receive_data_1 = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset_nia_a.asset_id,
        vec![Recipient {
            assignment: Assignment::Fungible(1),
            recipient_id: receive_data_1.recipient_id.clone(),
            public_key: Some(receive_data_1.public_key.clone()),
            expiration_timestamp: Some(receive_data_1.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let result = party.send_begin_result(&recipient_map).unwrap();
    assert!(!result.psbt.is_empty());
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn send_to_oneself() {
    initialize();

    let amount_1: u64 = 66;
    let amount_2: u64 = 33;

    // wallets
    let mut party = get_funded_party!();

    // issue
    let asset = party.issue_asset_nia(None);

    // send
    let receive_data_1 = party.blind_receive();
    let receive_data_2 = party.witness_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id,
        vec![
            Recipient {
                assignment: Assignment::Fungible(amount_1),
                recipient_id: receive_data_1.recipient_id.clone(),
                public_key: Some(receive_data_1.public_key.clone()),
                expiration_timestamp: Some(receive_data_1.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            },
            Recipient {
                assignment: Assignment::Fungible(amount_2),
                recipient_id: receive_data_2.recipient_id.clone(),
                public_key: Some(receive_data_2.public_key.clone()),
                expiration_timestamp: Some(receive_data_2.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: Some(WitnessData {
                    amount_sat: 1000,
                    blinding: None,
                }),
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            },
        ],
    )]);
    let txid = party.send_retry(&recipient_map);
    assert!(!txid.is_empty());

    // transfers progress to status Settled after refreshes
    party.wait_for_refresh_raw(None, Some(&[2, 3]));
    mine(false);
    party.wait_for_refresh(None);

    let batch_transfers = party.db_batch_transfers_filtered(&txid);
    assert_eq!(batch_transfers.len(), 3);
    assert!(
        batch_transfers
            .iter()
            .all(|t| t.status == TransferStatus::Settled)
    );

    // check balance is unchanged
    let nia_assets = party.list_assets(&[AssetSchema::Nia]).nia.unwrap();
    let asset = nia_assets.first().unwrap();
    assert_eq!(
        asset.balance,
        Balance {
            settled: AMOUNT,
            future: AMOUNT,
            spendable: AMOUNT,
        }
    );

    let transfers = party.list_transfers(Some(&asset.asset_id));
    assert_eq!(transfers.len(), 5);
    assert_eq!(
        transfers
            .iter()
            .filter(|t| t.kind == TransferKind::Issuance)
            .count(),
        1
    );
    assert_eq!(
        transfers
            .iter()
            .filter(|t| t.kind == TransferKind::Send)
            .count(),
        2
    );
    assert_eq!(
        transfers
            .iter()
            .filter(|t| t.kind == TransferKind::ReceiveBlind)
            .count(),
        1
    );
    assert_eq!(
        transfers
            .iter()
            .filter(|t| t.kind == TransferKind::ReceiveWitness)
            .count(),
        1
    );
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn send_to_oneself_crash() {
    initialize();

    let amount_1: u64 = 66;
    let amount_2: u64 = 33;

    // wallet
    let mut party = get_funded_party!();

    // issue
    let asset = party.issue_asset_nia(None);

    // self-send recipients
    let receive_data_1 = party.blind_receive();
    let receive_data_2 = party.witness_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![
            Recipient {
                assignment: Assignment::Fungible(amount_1),
                recipient_id: receive_data_1.recipient_id.clone(),
                witness_data: None,
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
                public_key: Some(receive_data_1.public_key.clone()),
                expiration_timestamp: Some(receive_data_1.expiration_timestamp),
                encryption: Encryption::Optional,
            },
            Recipient {
                assignment: Assignment::Fungible(amount_2),
                recipient_id: receive_data_2.recipient_id.clone(),
                witness_data: Some(WitnessData {
                    amount_sat: 1000,
                    blinding: None,
                }),
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
                public_key: Some(receive_data_2.public_key.clone()),
                expiration_timestamp: Some(receive_data_2.expiration_timestamp),
                encryption: Encryption::Optional,
            },
        ],
    )]);

    // send_begin persists the send transfer with status Initiated
    let begin = party
        .wallet
        .send_begin(
            party.online,
            recipient_map.clone(),
            false,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            Some(PROXY_ENDPOINT.clone()),
            false,
        )
        .unwrap();
    let signed_psbt = party.wallet.sign_psbt(begin.psbt, None).unwrap();

    // the send batch transfer exists and already carries the txid
    let initiated: Vec<_> = party
        .db_batch_transfers()
        .into_iter()
        .filter(|t| t.status == TransferStatus::Initiated)
        .collect();
    assert_eq!(initiated.len(), 1);
    let txid = initiated[0].txid.clone().unwrap();
    let initiated_idx = initiated[0].idx;

    // first send_end "crashes" after posting the consignment
    println!("setting MOCK_SEND_END_CRASH");
    MOCK_SEND_END_CRASH.replace(Some(()));
    let crashed = party.wallet.send_end(party.online, signed_psbt.clone());
    assert_matches!(crashed, Err(Error::Internal { .. }));

    // refreshing the incoming transfers accepts the (already posted) consignment and stamps
    // the send txid onto them, so now 3 batch transfers share the same txid
    party.wait_for_refresh_raw(None, Some(&[2, 3]));
    assert_eq!(party.db_batch_transfers_filtered(&txid).len(), 3);

    // completing the send must update the existing send batch transfer, not create a new one
    let res = party.wallet.send_end(party.online, signed_psbt).unwrap();
    assert_eq!(res.txid, txid);
    assert_eq!(res.batch_transfer_idx, initiated_idx);

    let batch_transfers = party.db_batch_transfers_filtered(&txid);
    assert_eq!(batch_transfers.len(), 3);
    assert!(
        batch_transfers
            .iter()
            .all(|t| t.status != TransferStatus::Initiated)
    );

    let transfers = party.list_transfers(Some(&asset.asset_id));
    assert_eq!(transfers.len(), 5);
    for (kind, count) in [
        (TransferKind::Issuance, 1),
        (TransferKind::Send, 2),
        (TransferKind::ReceiveBlind, 1),
        (TransferKind::ReceiveWitness, 1),
    ] {
        assert_eq!(transfers.iter().filter(|t| t.kind == kind).count(), count);
    }
}

/// A send ended again (e.g. retried after a crash) is completed only while it's still initiated:
/// one that has been ended (waiting for the counterparty or already progressed) or has failed
/// (which revoked its signed TX on the sender proxy) must not be ended again nor have its status
/// changed.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn send_end_after_fail_or_end() {
    initialize();

    let amount: u64 = 66;

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let asset = party.issue_asset_nia(None);

    // begin a send and sign its PSBT
    let begin = |party: &mut SinglesigParty, rcv_party: &mut SinglesigParty, donation: bool| {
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
        let res = party
            .wallet
            .send_begin(
                party.online,
                recipient_map,
                donation,
                FEE_RATE,
                MIN_CONFIRMATIONS,
                default_send_expiration(),
                Some(PROXY_ENDPOINT.clone()),
                false,
            )
            .unwrap();
        party.wallet.sign_psbt(res.psbt, None).unwrap()
    };

    // an ended send (waiting for the counterparty) is not ended again
    let signed_psbt = begin(&mut party, &mut rcv_party, false);
    let res = party
        .wallet
        .send_end(party.online, signed_psbt.clone())
        .unwrap();
    assert!(
        party.check_test_transfer_status_sender(&res.txid, TransferStatus::WaitingCounterparty)
    );
    let result = party.wallet.send_end(party.online, signed_psbt.clone());
    assert_matches!(result, Err(Error::CannotEndTransfer { txid }) if txid == res.txid);
    assert!(
        party.check_test_transfer_status_sender(&res.txid, TransferStatus::WaitingCounterparty)
    );

    // a failed send, whose signed TX has been revoked on the sender proxy, is not ended again
    assert!(party.fail_transfers_single(res.batch_transfer_idx));
    assert!(party.check_test_transfer_status_sender(&res.txid, TransferStatus::Failed));
    let result = party.wallet.send_end(party.online, signed_psbt);
    assert_matches!(result, Err(Error::CannotEndTransfer { txid }) if txid == res.txid);
    assert!(party.check_test_transfer_status_sender(&res.txid, TransferStatus::Failed));

    // an ended donation (which has progressed to waiting for confirmations) is not ended again
    let signed_psbt = begin(&mut party, &mut rcv_party, true);
    let res = party
        .wallet
        .send_end(party.online, signed_psbt.clone())
        .unwrap();
    assert!(
        party.check_test_transfer_status_sender(&res.txid, TransferStatus::WaitingConfirmations)
    );
    let result = party.wallet.send_end(party.online, signed_psbt);
    assert_matches!(result, Err(Error::CannotEndTransfer { txid }) if txid == res.txid);
    assert!(
        party.check_test_transfer_status_sender(&res.txid, TransferStatus::WaitingConfirmations)
    );
}

/// A send ended again after its operation has expired (e.g. retried after a crash, or completed
/// by another multisig cosigner) is completed if the sender proxy knows the operation, without
/// posting anything, and is then failed as an expired operation whose TX was never released.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn send_end_after_expiration() {
    initialize();

    let amount: u64 = 66;
    let skew_margin: u32 = 2;
    MOCK_CLOCK_SKEW_MARGIN.replace(Some(skew_margin));

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let asset = party.issue_asset_nia(None);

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
    let expiration = now().unix_timestamp() + 10;
    let begin = party
        .wallet
        .send_begin(
            party.online,
            recipient_map,
            false,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            expiration as u64,
            Some(PROXY_ENDPOINT.clone()),
            false,
        )
        .unwrap();
    let signed_psbt = party.wallet.sign_psbt(begin.psbt, None).unwrap();

    // the first send_end registers the operation and posts the consignment, then "crashes"
    println!("setting MOCK_SEND_END_CRASH");
    MOCK_SEND_END_CRASH.replace(Some(()));
    let crashed = party.wallet.send_end(party.online, signed_psbt.clone());
    assert_matches!(crashed, Err(Error::Internal { .. }));

    // once the operation has expired the send is still completed
    let wait_secs = (expiration - now().unix_timestamp()).clamp(0, i64::MAX) as u64 + 1;
    std::thread::sleep(Duration::from_secs(wait_secs));
    let res = party.wallet.send_end(party.online, signed_psbt).unwrap();
    assert!(
        party.check_test_transfer_status_sender(&res.txid, TransferStatus::WaitingCounterparty)
    );

    // the TX was never released, so the expired send is failed
    let wait_secs = (expiration + i64::from(skew_margin) - now().unix_timestamp())
        .clamp(0, i64::MAX) as u64
        + 1;
    std::thread::sleep(Duration::from_secs(wait_secs));
    assert!(party.fail_transfers_all());
    assert!(party.check_test_transfer_status_sender(&res.txid, TransferStatus::Failed));
}

/// Regression test for `send_end` panicking with "exists at this point" when a non-dry-run
/// `send_begin` produced `extra_allocations`.
///
/// A single colorable UTXO holds allocations of two assets; only one of them is sent, so the other
/// one is moved to change as an extra allocation. With `dry_run = false` the batch is persisted as
/// Initiated together with a non-user-driven asset transfer for the extra asset, which has no
/// counterpart in the transfer data `transfers` map. `send_end` must complete anyway.
#[cfg(feature = "electrum")]
fn send_extra_allocations_no_dry_run_impl(donation: bool) {
    let amount: u64 = 66;
    let supply_cfa = AMOUNT * 2;

    // wallets
    let mut party = get_funded_noutxo_party!();
    let mut rcv_party = get_funded_party!();
    party.create_utxos(false, Some(1), None, FEE_RATE, None);

    // issue two assets, both allocated to the same (only) colorable UTXO
    let asset = party.issue_asset_nia(None);
    let asset_extra = party.issue_asset_cfa(Some(&[supply_cfa]), None);
    let unspents = party.list_unspents(true);
    let unspents_with_rgb_allocations: Vec<Unspent> = unspents
        .into_iter()
        .filter(|u| !u.rgb_allocations.is_empty())
        .collect();
    assert_eq!(unspents_with_rgb_allocations.len(), 1);
    let allocation_asset_ids: Vec<String> = unspents_with_rgb_allocations
        .first()
        .unwrap()
        .rgb_allocations
        .clone()
        .into_iter()
        .map(|a| a.asset_id.unwrap_or_else(|| s!("")))
        .collect();
    assert!(allocation_asset_ids.contains(&asset.asset_id));
    assert!(allocation_asset_ids.contains(&asset_extra.asset_id));

    // one more UTXO to receive the change
    party.create_utxos(false, Some(1), None, FEE_RATE, None);

    // send only the first asset, with dry_run=false so the batch is persisted as Initiated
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
    let begin = party
        .wallet
        .send_begin(
            party.online,
            recipient_map,
            donation,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            Some(PROXY_ENDPOINT.clone()),
            false,
        )
        .unwrap();
    let batch_transfer_idx = begin.batch_transfer_idx.unwrap();

    // the Initiated batch holds a user-driven asset transfer for the sent asset and a
    // non-user-driven one (with no transfers) for the extra asset moved to change
    let batch_transfers: Vec<_> = party
        .db_batch_transfers()
        .into_iter()
        .filter(|b| b.idx == batch_transfer_idx)
        .collect();
    assert_eq!(batch_transfers.len(), 1);
    let batch_transfer = batch_transfers.first().unwrap();
    assert_eq!(batch_transfer.status, TransferStatus::Initiated);
    let txid = batch_transfer.txid.clone().unwrap();
    let asset_transfers = party.db_asset_transfers_filtered(batch_transfer_idx);
    assert_eq!(asset_transfers.len(), 2);
    let asset_transfer = asset_transfers
        .iter()
        .find(|a| a.asset_id == Some(asset.asset_id.clone()))
        .unwrap();
    let asset_extra_asset_transfer = asset_transfers
        .iter()
        .find(|a| a.asset_id == Some(asset_extra.asset_id.clone()))
        .unwrap();
    assert!(asset_transfer.user_driven);
    assert_eq!(party.db_transfers_filtered(asset_transfer.idx).len(), 1);
    assert!(!asset_extra_asset_transfer.user_driven);
    assert!(
        party
            .db_transfers_filtered(asset_extra_asset_transfer.idx)
            .is_empty()
    );

    // sign and complete the send: this used to panic with "exists at this point"
    let signed_psbt = party.wallet.sign_psbt(begin.psbt, None).unwrap();
    let res = party.wallet.send_end(party.online, signed_psbt).unwrap();
    assert_eq!(res.txid, txid);
    assert_eq!(res.batch_transfer_idx, batch_transfer_idx);

    // the existing batch has been updated (not duplicated) and the transport endpoint of the
    // send transfer has been marked as used
    let expected_status = if donation {
        TransferStatus::WaitingConfirmations
    } else {
        TransferStatus::WaitingCounterparty
    };
    assert!(party.check_test_transfer_status_sender(&txid, expected_status));
    let (transfers, asset_transfers, _) = party.get_test_transfers_sender(&txid);
    assert_eq!(asset_transfers.len(), 2);
    let transfer = transfers.get(&asset.asset_id).unwrap().first().unwrap();
    let tte_data = party.db_transfer_transport_endpoints_data(transfer.idx);
    assert_eq!(tte_data.len(), 1);
    assert!(tte_data.first().unwrap().0.used);

    // settle the transfer
    rcv_party.wait_for_refresh(None);
    if !donation {
        // the sender waits for the recipient ACK before broadcasting, a donation has already
        // been broadcast by send_end
        party.wait_for_refresh(Some(&asset.asset_id));
    }
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::WaitingConfirmations));
    mine(false);
    rcv_party.wait_for_transfer_status_recipient(
        None,
        &receive_data.recipient_id,
        TransferStatus::Settled,
    );
    party.wait_for_transfer_status_sender(Some(&asset.asset_id), &txid, TransferStatus::Settled);

    // the sent asset moved, the extra asset stayed with the sender
    assert_eq!(
        party.get_asset_balance(&asset.asset_id).settled,
        AMOUNT - amount
    );
    assert_eq!(rcv_party.get_asset_balance(&asset.asset_id).settled, amount);
    assert_eq!(
        party.get_asset_balance(&asset_extra.asset_id).settled,
        supply_cfa
    );
    let unspents = party.list_unspents(true);
    assert!(unspents.iter().any(|u| {
        u.rgb_allocations
            .iter()
            .any(|a| a.asset_id == Some(asset_extra.asset_id.clone()) && a.settled)
    }));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn send_extra_allocations_no_dry_run() {
    initialize();

    send_extra_allocations_no_dry_run_impl(false);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn send_extra_allocations_no_dry_run_donation() {
    initialize();

    send_extra_allocations_no_dry_run_impl(true);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn send_received_back_success() {
    initialize();

    let amount_1: u64 = 66;
    let amount_2: u64 = 33;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // issue
    let asset = party.issue_asset_nia(None);

    //
    // 1st transfer: from issuer to recipient
    //

    // send
    let receive_data_1 = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount_1),
            recipient_id: receive_data_1.recipient_id.clone(),
            public_key: Some(receive_data_1.public_key.clone()),
            expiration_timestamp: Some(receive_data_1.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid_1 = party.send_retry(&recipient_map);
    assert!(!txid_1.is_empty());

    // take transfers from WaitingCounterparty to Settled
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    mine(false);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));

    // transfer 1 checks
    let rcv_transfer = rcv_party.get_test_transfer_recipient(&receive_data_1.recipient_id);
    let (rcv_transfer_data, _) = rcv_party.get_test_transfer_data(&rcv_transfer);
    let (transfer, _, _) = party.get_test_transfer_sender(&txid_1);
    let (transfer_data, _) = party.get_test_transfer_data(&transfer);
    assert_eq!(rcv_transfer_data.status, TransferStatus::Settled);
    assert_eq!(transfer_data.status, TransferStatus::Settled);
    assert_eq!(
        rcv_transfer_data.assignments,
        vec![Assignment::Fungible(amount_1)]
    );
    assert_eq!(
        transfer_data.assignments,
        vec![Assignment::Fungible(AMOUNT - amount_1)]
    );

    let unspents = party.list_unspents(true);
    let change_unspent = unspents
        .into_iter()
        .find(|u| transfer_data.change_utxos.contains(&u.utxo.outpoint))
        .unwrap();
    let change_allocations = change_unspent.rgb_allocations;
    assert_eq!(change_allocations.len(), 1);
    assert_eq!(
        change_allocations.first().unwrap().assignment,
        Assignment::Fungible(AMOUNT - amount_1)
    );

    //
    // 2nd transfer: from recipient back to issuer
    //

    // send
    let receive_data_2 = party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount_2),
            recipient_id: receive_data_2.recipient_id.clone(),
            public_key: Some(receive_data_2.public_key.clone()),
            expiration_timestamp: Some(receive_data_2.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid_2 = rcv_party.send_retry(&recipient_map);
    assert!(!txid_2.is_empty());

    // take transfers from WaitingCounterparty to Settled
    party.wait_for_refresh(None);
    rcv_party.wait_for_refresh(Some(&asset.asset_id));
    mine(false);
    party.wait_for_refresh(None);
    rcv_party.wait_for_refresh(Some(&asset.asset_id));

    // transfer 2 checks
    let rcv_transfer = party.get_test_transfer_recipient(&receive_data_2.recipient_id);
    let (rcv_transfer_data, _) = party.get_test_transfer_data(&rcv_transfer);
    let (transfer, _, _) = rcv_party.get_test_transfer_sender(&txid_2);
    let (transfer_data, _) = rcv_party.get_test_transfer_data(&transfer);
    assert_eq!(rcv_transfer_data.status, TransferStatus::Settled);
    assert_eq!(transfer_data.status, TransferStatus::Settled);
    assert_eq!(
        rcv_transfer_data.assignments,
        vec![Assignment::Fungible(amount_1 - amount_2)]
    );
    assert_eq!(
        transfer_data.assignments,
        vec![Assignment::Fungible(amount_2)]
    );

    let unspents = rcv_party.list_unspents(true);
    let change_unspent = unspents
        .into_iter()
        .find(|u| transfer_data.change_utxos.contains(&u.utxo.outpoint))
        .unwrap();
    let change_allocations = change_unspent.rgb_allocations;
    assert_eq!(change_allocations.len(), 1);
    assert_eq!(
        change_allocations.first().unwrap().assignment,
        Assignment::Fungible(amount_1 - amount_2)
    );

    //
    // 3rd transfer: from issuer to recipient once again (spend what was received back)
    //

    // send
    party.show_unspent_colorings("wallet before 3rd transfer");
    rcv_party.show_unspent_colorings("rcv_wallet before 3rd transfer");
    let receive_data_3 = rcv_party.blind_receive();
    let change_3 = 5;
    let amount_3 = party.get_asset_balance(&asset.asset_id).spendable - change_3;
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount_3),
            recipient_id: receive_data_3.recipient_id.clone(),
            public_key: Some(receive_data_3.public_key.clone()),
            expiration_timestamp: Some(receive_data_3.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid_3 = party.send_retry(&recipient_map);
    assert!(!txid_3.is_empty());
    party.show_unspent_colorings("wallet after 3rd transfer");
    rcv_party.show_unspent_colorings("rcv_wallet after 3rd transfer");

    // take transfers from WaitingCounterparty to Settled
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    mine(false);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));

    // transfer 3 checks
    let rcv_transfer = rcv_party.get_test_transfer_recipient(&receive_data_3.recipient_id);
    let (rcv_transfer_data, _) = rcv_party.get_test_transfer_data(&rcv_transfer);
    let (transfer, _, _) = party.get_test_transfer_sender(&txid_3);
    let (transfer_data, _) = party.get_test_transfer_data(&transfer);
    assert_eq!(rcv_transfer_data.status, TransferStatus::Settled);
    assert_eq!(transfer_data.status, TransferStatus::Settled);
    assert_eq!(
        rcv_transfer_data.assignments,
        vec![Assignment::Fungible(amount_3)]
    );
    assert_eq!(
        transfer_data.assignments,
        vec![Assignment::Fungible(change_3)]
    );

    let unspents = party.list_unspents(true);
    let change_unspent = unspents
        .into_iter()
        .find(|u| transfer_data.change_utxos.contains(&u.utxo.outpoint))
        .unwrap();
    let change_allocations = change_unspent.rgb_allocations;
    assert_eq!(change_allocations.len(), 1);
    assert_eq!(
        change_allocations.first().unwrap().assignment,
        Assignment::Fungible(change_3)
    );
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn witness_success() {
    initialize();

    let amount: u64 = 66;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // issue
    let asset = party.issue_asset_nia(None);

    // send
    let receive_data = rcv_party.witness_receive();
    let receive_data_2 = rcv_party.witness_receive();
    let receive_data_3 = rcv_party.witness_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![
            Recipient {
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
            },
            Recipient {
                assignment: Assignment::Fungible(amount * 2),
                recipient_id: receive_data_2.recipient_id,
                public_key: Some(receive_data_2.public_key.clone()),
                expiration_timestamp: Some(receive_data_2.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: Some(WitnessData {
                    amount_sat: 1200,
                    blinding: None,
                }),
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            },
            Recipient {
                assignment: Assignment::Fungible(amount * 3),
                recipient_id: receive_data_3.recipient_id,
                public_key: Some(receive_data_3.public_key.clone()),
                expiration_timestamp: Some(receive_data_3.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: Some(WitnessData {
                    amount_sat: 1400,
                    blinding: None,
                }),
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            },
        ],
    )]);
    party.create_utxos(false, None, None, FEE_RATE, None);
    // no blocks until the transfers have been checked in status WaitingConfirmations
    let guard = stop_mining();
    let txid = party.send_retry(&recipient_map);
    assert!(!txid.is_empty());

    // transfers progress to status WaitingConfirmations after a refresh
    rcv_party.wait_for_refresh(None);
    let rcv_transfer = rcv_party.get_test_transfer_recipient(&receive_data.recipient_id);
    let (rcv_transfer_data, rcv_asset_transfer) = rcv_party.get_test_transfer_data(&rcv_transfer);
    party.wait_for_refresh(Some(&asset.asset_id));
    let batch_transfers = party.db_batch_transfers_filtered(&txid);
    let batch_transfer = batch_transfers.first().unwrap();
    let asset_transfer = party.get_test_asset_transfer(batch_transfer.idx);
    let transfers = party.db_transfers_filtered(asset_transfer.idx);
    for transfer in transfers {
        let (transfer_data, _) = party.get_test_transfer_data(&transfer);
        assert_eq!(transfer_data.status, TransferStatus::WaitingConfirmations);
        // ack is now true on the sender side
        assert_eq!(transfer.ack, Some(true));
    }

    assert_eq!(rcv_transfer_data.kind, TransferKind::ReceiveWitness);
    assert_eq!(
        rcv_transfer_data.status,
        TransferStatus::WaitingConfirmations
    );
    assert_eq!(
        rcv_transfer_data.assignments,
        vec![Assignment::Fungible(amount)]
    );
    // asset id is now set on the receiver side
    assert_eq!(rcv_asset_transfer.asset_id, Some(asset.asset_id.clone()));

    // asset has been received correctly
    let rcv_assets = rcv_party.list_assets(&[]);
    let nia_assets = rcv_assets.nia.unwrap();
    let cfa_assets = rcv_assets.cfa.unwrap();
    assert_eq!(nia_assets.len(), 1);
    assert_eq!(cfa_assets.len(), 0);
    let rcv_asset = nia_assets.last().unwrap();
    assert_eq!(rcv_asset.asset_id, asset.asset_id);
    assert_eq!(rcv_asset.ticker, TICKER);
    assert_eq!(rcv_asset.name, NAME);
    assert_eq!(rcv_asset.precision, PRECISION);
    assert_eq!(
        rcv_asset.balance,
        Balance {
            settled: 0,
            future: amount * 6,
            spendable: 0,
        }
    );

    // transfers progress to status Settled after tx mining + refresh
    drop(guard);
    mine(false);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));

    let rcv_transfer = rcv_party.get_test_transfer_recipient(&receive_data.recipient_id);
    let (rcv_transfer_data, _) = rcv_party.get_test_transfer_data(&rcv_transfer);
    let batch_transfers = party.db_batch_transfers_filtered(&txid);
    let batch_transfer = batch_transfers.first().unwrap();
    let asset_transfer = party.get_test_asset_transfer(batch_transfer.idx);
    let transfers: Vec<DbTransfer> = party.db_transfers_filtered(asset_transfer.idx);
    for transfer in transfers {
        let (transfer_data, _) = party.get_test_transfer_data(&transfer);
        assert_eq!(transfer_data.status, TransferStatus::Settled);
        // change is unspent once transfer is Settled
        let unspents = party.list_unspents(true);
        let change_unspent = unspents
            .into_iter()
            .find(|u| transfer_data.change_utxos.contains(&u.utxo.outpoint));
        assert!(change_unspent.is_some());
    }
    assert_eq!(rcv_transfer_data.status, TransferStatus::Settled);

    let balances = rcv_party.get_btc_balance_with_sync();
    assert!(matches!(
        balances.colored,
        Balance {
            settled: 8600,
            future: 8600,
            spendable: 8600,
        }
    ));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn witness_multiple_assets_success() {
    initialize();

    let amount: u64 = 66;
    let btc_amount_1a = 1600;
    let btc_amount_1b = 1200;
    let btc_amount_2a = 1000;
    let btc_amount_2b = 1400;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // issue
    let asset_1 = party.issue_asset_nia(None);
    let asset_2 = party.issue_asset_nia(None);

    // send 1: check a transfer of multiple assets with multiple recepients works as expected
    println!("\nsend 1");
    let receive_data_1a = rcv_party.witness_receive();
    let receive_data_1b = rcv_party.witness_receive();
    let receive_data_2a = rcv_party.witness_receive();
    let receive_data_2b = rcv_party.witness_receive();
    let recipient_map = HashMap::from([
        (
            asset_1.asset_id.clone(),
            vec![
                Recipient {
                    assignment: Assignment::Fungible(amount),
                    recipient_id: receive_data_1a.recipient_id.clone(),
                    public_key: Some(receive_data_1a.public_key.clone()),
                    expiration_timestamp: Some(receive_data_1a.expiration_timestamp),
                    encryption: Encryption::Optional,
                    witness_data: Some(WitnessData {
                        amount_sat: btc_amount_1a,
                        blinding: None,
                    }),
                    transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
                },
                Recipient {
                    assignment: Assignment::Fungible(amount * 2),
                    recipient_id: receive_data_1b.recipient_id.clone(),
                    public_key: Some(receive_data_1b.public_key.clone()),
                    expiration_timestamp: Some(receive_data_1b.expiration_timestamp),
                    encryption: Encryption::Optional,
                    witness_data: Some(WitnessData {
                        amount_sat: btc_amount_1b,
                        blinding: None,
                    }),
                    transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
                },
            ],
        ),
        (
            asset_2.asset_id.clone(),
            vec![
                Recipient {
                    assignment: Assignment::Fungible(amount * 3),
                    recipient_id: receive_data_2a.recipient_id.clone(),
                    public_key: Some(receive_data_2a.public_key.clone()),
                    expiration_timestamp: Some(receive_data_2a.expiration_timestamp),
                    encryption: Encryption::Optional,
                    witness_data: Some(WitnessData {
                        amount_sat: btc_amount_2a,
                        blinding: None,
                    }),
                    transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
                },
                Recipient {
                    assignment: Assignment::Fungible(amount * 4),
                    recipient_id: receive_data_2b.recipient_id.clone(),
                    public_key: Some(receive_data_2b.public_key.clone()),
                    expiration_timestamp: Some(receive_data_2b.expiration_timestamp),
                    encryption: Encryption::Optional,
                    witness_data: Some(WitnessData {
                        amount_sat: btc_amount_2b,
                        blinding: None,
                    }),
                    transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
                },
            ],
        ),
    ]);
    party.create_utxos(false, None, None, FEE_RATE, None);
    // no blocks until the transfers have been checked in status WaitingConfirmations
    let guard = stop_mining();
    let txid = party.send_retry(&recipient_map);
    assert!(!txid.is_empty());

    // transfers progress to status WaitingConfirmations after a refresh
    // check receiver transfers
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(None);

    let rcv_xfer_1a = rcv_party.get_test_transfer_recipient(&receive_data_1a.recipient_id);
    let rcv_xfer_1b = rcv_party.get_test_transfer_recipient(&receive_data_1b.recipient_id);
    let rcv_xfer_2a = rcv_party.get_test_transfer_recipient(&receive_data_2a.recipient_id);
    let rcv_xfer_2b = rcv_party.get_test_transfer_recipient(&receive_data_2b.recipient_id);
    let (rcv_xfer_data_1a, rcv_asset_xfer_1a) = rcv_party.get_test_transfer_data(&rcv_xfer_1a);
    let (rcv_xfer_data_1b, rcv_asset_xfer_1b) = rcv_party.get_test_transfer_data(&rcv_xfer_1b);
    let (rcv_xfer_data_2a, rcv_asset_xfer_2a) = rcv_party.get_test_transfer_data(&rcv_xfer_2a);
    let (rcv_xfer_data_2b, rcv_asset_xfer_2b) = rcv_party.get_test_transfer_data(&rcv_xfer_2b);
    assert_eq!(rcv_xfer_data_1a.kind, TransferKind::ReceiveWitness);
    assert_eq!(rcv_xfer_data_1b.kind, TransferKind::ReceiveWitness);
    assert_eq!(rcv_xfer_data_2a.kind, TransferKind::ReceiveWitness);
    assert_eq!(rcv_xfer_data_2b.kind, TransferKind::ReceiveWitness);
    assert_eq!(
        rcv_xfer_data_1a.status,
        TransferStatus::WaitingConfirmations
    );
    assert_eq!(
        rcv_xfer_data_1b.status,
        TransferStatus::WaitingConfirmations
    );
    assert_eq!(
        rcv_xfer_data_2a.status,
        TransferStatus::WaitingConfirmations
    );
    assert_eq!(
        rcv_xfer_data_2b.status,
        TransferStatus::WaitingConfirmations
    );
    assert_eq!(
        rcv_xfer_data_1a.assignments,
        vec![Assignment::Fungible(amount)]
    );
    assert_eq!(
        rcv_xfer_data_1b.assignments,
        vec![Assignment::Fungible(amount * 2)]
    );
    assert_eq!(
        rcv_xfer_data_2a.assignments,
        vec![Assignment::Fungible(amount * 3)]
    );
    assert_eq!(
        rcv_xfer_data_2b.assignments,
        vec![Assignment::Fungible(amount * 4)]
    );
    assert_eq!(rcv_asset_xfer_1a.asset_id, Some(asset_1.asset_id.clone()));
    assert_eq!(rcv_asset_xfer_1b.asset_id, Some(asset_1.asset_id.clone()));
    assert_eq!(rcv_asset_xfer_2a.asset_id, Some(asset_2.asset_id.clone()));
    assert_eq!(rcv_asset_xfer_2b.asset_id, Some(asset_2.asset_id.clone()));
    // asset has been received correctly
    let rcv_assets = rcv_party.list_assets(&[]);
    let nia_assets = rcv_assets.nia.unwrap();
    let cfa_assets = rcv_assets.cfa.unwrap();
    assert_eq!(nia_assets.len(), 2);
    assert_eq!(cfa_assets.len(), 0);
    let rcv_asset_1 = nia_assets.first().unwrap();
    let rcv_asset_2 = nia_assets.last().unwrap();
    assert_eq!(rcv_asset_1.asset_id, asset_1.asset_id);
    assert_eq!(rcv_asset_2.asset_id, asset_2.asset_id);
    assert_eq!(
        rcv_asset_1.balance,
        Balance {
            settled: 0,
            future: amount * 3,
            spendable: 0,
        }
    );
    assert_eq!(
        rcv_asset_2.balance,
        Balance {
            settled: 0,
            future: amount * 7,
            spendable: 0,
        }
    );
    // transfer vout + BTC amount match tx outputs
    #[allow(unreachable_patterns)]
    let tx_details = match rcv_party.wallet.indexer() {
        Indexer::Electrum(client) => client
            .inner
            .raw_call(
                "blockchain.transaction.get",
                vec![Param::String(txid.clone()), Param::Bool(true)],
            )
            .unwrap(),
        _ => unreachable!("wallet using electrum"),
    };
    let tx_outputs = tx_details.get("vout").unwrap().as_array().unwrap();
    for (rcv_xfer, btc_amt) in [
        (rcv_xfer_1a, btc_amount_1a),
        (rcv_xfer_1b, btc_amount_1b),
        (rcv_xfer_2a, btc_amount_2a),
        (rcv_xfer_2b, btc_amount_2b),
    ] {
        let RecipientTypeFull::Witness { vout } = rcv_xfer.recipient_type.unwrap() else {
            panic!()
        };
        let transfer_vout = vout.unwrap() as u64;
        let tx_out = tx_outputs
            .iter()
            .find(|o| o.get("n").unwrap().as_number().unwrap().as_u64().unwrap() == transfer_vout)
            .unwrap();
        let tx_vout_amount = tx_out
            .get("value")
            .unwrap()
            .as_number()
            .unwrap()
            .as_f64()
            .unwrap()
            * 100_000_000.0;
        assert_eq!(btc_amt, tx_vout_amount as u64);
    }

    // check sender transfers
    let batch_transfers = party.db_batch_transfers_filtered(&txid);
    assert_eq!(batch_transfers.len(), 1);
    let batch_transfer = batch_transfers.first().unwrap();
    let asset_transfers = party.db_asset_transfers_filtered(batch_transfer.idx);
    assert_eq!(asset_transfers.len(), 2);
    let transfers_1 = party.db_transfers_filtered(asset_transfers.first().unwrap().idx);
    let transfers_2 = party.db_transfers_filtered(asset_transfers.last().unwrap().idx);
    transfers_1.into_iter().chain(transfers_2).for_each(|t| {
        let (transfer_data, _) = party.get_test_transfer_data(&t);
        assert_eq!(transfer_data.status, TransferStatus::WaitingConfirmations);
    });

    // transfers progress to status Settled after tx mining + refresh
    drop(guard);
    mine(false);
    // check receiver transfers
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(None);

    let rcv_xfer_1a = rcv_party.get_test_transfer_recipient(&receive_data_1a.recipient_id);
    let rcv_xfer_1b = rcv_party.get_test_transfer_recipient(&receive_data_1b.recipient_id);
    let rcv_xfer_2a = rcv_party.get_test_transfer_recipient(&receive_data_2a.recipient_id);
    let rcv_xfer_2b = rcv_party.get_test_transfer_recipient(&receive_data_2b.recipient_id);
    let (rcv_xfer_data_1a, _) = rcv_party.get_test_transfer_data(&rcv_xfer_1a);
    let (rcv_xfer_data_1b, _) = rcv_party.get_test_transfer_data(&rcv_xfer_1b);
    let (rcv_xfer_data_2a, _) = rcv_party.get_test_transfer_data(&rcv_xfer_2a);
    let (rcv_xfer_data_2b, _) = rcv_party.get_test_transfer_data(&rcv_xfer_2b);
    assert_eq!(rcv_xfer_data_1a.status, TransferStatus::Settled);
    assert_eq!(rcv_xfer_data_1b.status, TransferStatus::Settled);
    assert_eq!(rcv_xfer_data_2a.status, TransferStatus::Settled);
    assert_eq!(rcv_xfer_data_2b.status, TransferStatus::Settled);
    let rcv_balances = rcv_party.get_btc_balance_with_sync();
    assert!(matches!(
        rcv_balances.colored,
        Balance {
            settled: 10200,
            future: 10200,
            spendable: 10200,
        }
    ));

    // check sender transfers
    let batch_transfers = party.db_batch_transfers_filtered(&txid);
    assert_eq!(batch_transfers.len(), 1);
    let batch_transfer = batch_transfers.first().unwrap();
    let asset_transfers = party.db_asset_transfers_filtered(batch_transfer.idx);
    assert_eq!(asset_transfers.len(), 2);
    let transfers_1 = party.db_transfers_filtered(asset_transfers.first().unwrap().idx);
    let transfers_2 = party.db_transfers_filtered(asset_transfers.last().unwrap().idx);
    transfers_1.into_iter().chain(transfers_2).for_each(|t| {
        let (transfer_data, _) = party.get_test_transfer_data(&t);
        assert_eq!(transfer_data.status, TransferStatus::Settled);
    });
    // asset has been received correctly
    let rcv_assets = rcv_party.list_assets(&[]);
    let nia_assets = rcv_assets.nia.unwrap();
    let cfa_assets = rcv_assets.cfa.unwrap();
    assert_eq!(nia_assets.len(), 2);
    assert_eq!(cfa_assets.len(), 0);
    let rcv_asset_1 = nia_assets.first().unwrap();
    let rcv_asset_2 = nia_assets.last().unwrap();
    assert_eq!(rcv_asset_1.asset_id, asset_1.asset_id);
    assert_eq!(rcv_asset_2.asset_id, asset_2.asset_id);
    assert_eq!(
        rcv_asset_1.balance,
        Balance {
            settled: amount * 3,
            future: amount * 3,
            spendable: amount * 3,
        }
    );
    assert_eq!(
        rcv_asset_2.balance,
        Balance {
            settled: amount * 7,
            future: amount * 7,
            spendable: amount * 7,
        }
    );

    // send 2: check get_asset_balance works with a pending witness receive with no asset ID
    println!("\nsend 2");
    let receive_data = rcv_party.witness_receive();
    let recipient_map = HashMap::from([(
        asset_1.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount * 5),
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
    // no blocks until the transfer has been checked in status WaitingConfirmations
    let guard = stop_mining();
    let txid = party.send_retry(&recipient_map);
    assert!(!txid.is_empty());

    // check receiver transfer
    let rcv_xfer = rcv_party.get_test_transfer_recipient(&receive_data.recipient_id);
    let (rcv_xfer_data, rcv_asset_xfer) = rcv_party.get_test_transfer_data(&rcv_xfer);
    assert_eq!(rcv_xfer_data.status, TransferStatus::WaitingCounterparty);
    assert_eq!(rcv_xfer.requested_assignment, Some(Assignment::Any));
    assert_eq!(rcv_asset_xfer.asset_id, None);
    // check asset balance: pending witness transfer not counted (no asset ID)
    let asset_1_balance = rcv_party.get_asset_balance(&asset_1.asset_id);
    assert_eq!(
        asset_1_balance,
        Balance {
            settled: amount * 3,
            future: amount * 3,
            spendable: amount * 3,
        }
    );

    // transfers progress to status WaitingConfirmations after a refresh
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(None);

    // check receiver transfer
    let rcv_xfer = rcv_party.get_test_transfer_recipient(&receive_data.recipient_id);
    let (rcv_xfer_data, rcv_asset_xfer) = rcv_party.get_test_transfer_data(&rcv_xfer);
    assert_eq!(rcv_xfer_data.status, TransferStatus::WaitingConfirmations);
    assert_eq!(
        rcv_xfer_data.assignments,
        vec![Assignment::Fungible(amount * 5)]
    );
    assert_eq!(rcv_asset_xfer.asset_id, Some(asset_1.asset_id.clone()));
    // check asset balance: pending witness transfer counted (future)
    let asset_1_balance = rcv_party.get_asset_balance(&asset_1.asset_id);
    assert_eq!(
        asset_1_balance,
        Balance {
            settled: amount * 3,
            future: amount * 8,
            spendable: amount * 3,
        }
    );

    // transfers progress to status Settled after tx mining + refresh
    drop(guard);
    mine(false);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(None);

    // check receiver transfer
    let rcv_xfer = rcv_party.get_test_transfer_recipient(&receive_data.recipient_id);
    let (rcv_xfer_data, _) = rcv_party.get_test_transfer_data(&rcv_xfer);
    assert_eq!(rcv_xfer_data.status, TransferStatus::Settled);
    // check asset balance: pending witness transfer counted (settled + spendable as well)
    let asset_1_balance = rcv_party.get_asset_balance(&asset_1.asset_id);
    assert_eq!(
        asset_1_balance,
        Balance {
            settled: amount * 8,
            future: amount * 8,
            spendable: amount * 8,
        }
    );
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn witness_multiple_inputs_success() {
    initialize();

    let amount: u64 = 66;

    // wallets
    let mut party_1 = get_funded_party!();
    let mut party_2 = get_funded_party!();

    // issue
    let asset = party_1.issue_asset_nia(None);

    // send
    println!("send 1");
    let receive_data_1a = party_2.witness_receive();
    let receive_data_1b = party_2.witness_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![
            Recipient {
                assignment: Assignment::Fungible(amount),
                recipient_id: receive_data_1a.recipient_id.clone(),
                public_key: Some(receive_data_1a.public_key.clone()),
                expiration_timestamp: Some(receive_data_1a.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: Some(WitnessData {
                    amount_sat: 1000,
                    blinding: None,
                }),
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            },
            Recipient {
                assignment: Assignment::Fungible(amount * 2),
                recipient_id: receive_data_1b.recipient_id.clone(),
                public_key: Some(receive_data_1b.public_key.clone()),
                expiration_timestamp: Some(receive_data_1b.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: Some(WitnessData {
                    amount_sat: 1200,
                    blinding: None,
                }),
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            },
        ],
    )]);
    let txid = party_1.send_retry(&recipient_map);
    assert!(!txid.is_empty());

    // settle transfers
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(None);
    mine(false);
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(Some(&asset.asset_id));

    println!("send 2");
    let receive_data_2 = party_1.witness_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(77),
            recipient_id: receive_data_2.recipient_id.clone(),
            public_key: Some(receive_data_2.public_key.clone()),
            expiration_timestamp: Some(receive_data_2.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: Some(WitnessData {
                amount_sat: 1000,
                blinding: None,
            }),
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid = party_2.send_retry(&recipient_map);
    assert!(!txid.is_empty());

    // settle transfers
    party_1.wait_for_refresh(None);
    party_2.wait_for_refresh(None);
    mine(false);
    party_1.wait_for_refresh(None);
    party_2.wait_for_refresh(Some(&asset.asset_id));

    println!("send 3");
    let receive_data_3 = party_2.witness_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(40),
            recipient_id: receive_data_3.recipient_id.clone(),
            public_key: Some(receive_data_3.public_key.clone()),
            expiration_timestamp: Some(receive_data_3.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: Some(WitnessData {
                amount_sat: 1000,
                blinding: None,
            }),
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid = party_1.send_retry(&recipient_map);
    assert!(!txid.is_empty());

    // settle transfers
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(None);
    mine(false);
    // check transfers have settled
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(Some(&asset.asset_id));

    let rcv_transfer = party_2.get_test_transfer_recipient(&receive_data_3.recipient_id);
    let (rcv_transfer_data, _) = party_2.get_test_transfer_data(&rcv_transfer);
    let (transfer, _, _) = party_1.get_test_transfer_sender(&txid);
    let (transfer_data, _) = party_1.get_test_transfer_data(&transfer);
    assert_eq!(rcv_transfer_data.status, TransferStatus::Settled);
    assert_eq!(transfer_data.status, TransferStatus::Settled);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn receive_assignment_of_another_type() {
    initialize();

    let amount: u64 = 42;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // issue (an inflation allocation per transfer that's not refused, as the change of a pending
    // transfer isn't spendable yet)
    let asset = party.issue_asset_ifa(None, Some(&[AMOUNT_INFLATION, AMOUNT_INFLATION]), None);

    let receive = |rcv_party: &mut SinglesigParty, assignment| {
        rcv_party
            .wallet
            .blind_receive(
                Some(rcv_party.online),
                None,
                assignment,
                ReceiveAmountPolicy::Whatever,
                default_rcv_expiration(),
                TRANSPORT_ENDPOINTS.clone(),
                MIN_CONFIRMATIONS,
                None,
                None,
            )
            .unwrap()
    };

    // an inflation right paying an invoice requesting a fungible amount is refused, even if it
    // carries the requested amount
    let receive_data = receive(&mut rcv_party, Assignment::Fungible(amount));
    let recipient_map = blind_recipient_map(
        &asset.asset_id,
        &receive_data,
        Assignment::InflationRight(amount),
    );
    let txid = party.send_retry(&recipient_map);
    assert!(!txid.is_empty());

    // the transfer fails on both sides
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    assert!(
        rcv_party.check_test_transfer_status_recipient(
            &receive_data.recipient_id,
            TransferStatus::Failed
        )
    );
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::Failed));

    // the same inflation right paying an invoice requesting any assignment is accepted (no blocks
    // are mined, e.g. by other tests, until the statuses are checked)
    let _guard = stop_mining();
    let receive_data = receive(&mut rcv_party, Assignment::Any);
    let recipient_map = blind_recipient_map(
        &asset.asset_id,
        &receive_data,
        Assignment::InflationRight(amount),
    );
    let txid = party.send_retry(&recipient_map);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data.recipient_id,
        TransferStatus::WaitingConfirmations
    ));
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::WaitingConfirmations));

    // the same inflation right donated to an invoice requesting a fungible amount is accepted, as
    // refusing it wouldn't stop it
    let receive_data = receive(&mut rcv_party, Assignment::Fungible(amount));
    let recipient_map = blind_recipient_map(
        &asset.asset_id,
        &receive_data,
        Assignment::InflationRight(amount),
    );
    let txid = party
        .wallet
        .send(
            party.online,
            recipient_map,
            true,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            Some(PROXY_ENDPOINT.clone()),
        )
        .unwrap()
        .txid;
    // the sender broadcasts a donation right away, so only the recipient has to refresh
    rcv_party.wait_for_refresh(None);
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data.recipient_id,
        TransferStatus::WaitingConfirmations
    ));
    let transfer = rcv_party
        .list_transfers(Some(&asset.asset_id))
        .into_iter()
        .find(|t| t.recipient_id.as_ref() == Some(&receive_data.recipient_id))
        .unwrap();
    assert_eq!(
        transfer.requested_assignment,
        Some(Assignment::Fungible(amount))
    );
    assert_eq!(
        transfer.assignments,
        vec![Assignment::InflationRight(amount)]
    );
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::WaitingConfirmations));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn receive_amount_policy() {
    initialize();

    let amount: u64 = 66;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // issue
    let asset = party.issue_asset_nia(None);

    let receive = |party: &mut SinglesigParty, blind: bool, receive_amount_policy| {
        let online = Some(party.online);
        if blind {
            party.wallet.blind_receive(
                online,
                None,
                Assignment::Fungible(amount),
                receive_amount_policy,
                default_rcv_expiration(),
                TRANSPORT_ENDPOINTS.clone(),
                MIN_CONFIRMATIONS,
                None,
                None,
            )
        } else {
            party.wallet.witness_receive(
                online,
                None,
                Assignment::Fungible(amount),
                receive_amount_policy,
                default_rcv_expiration(),
                TRANSPORT_ENDPOINTS.clone(),
                MIN_CONFIRMATIONS,
                None,
                None,
                None,
            )
        }
        .unwrap()
    };
    // the transfer received by a receive, checking it ended with the given status
    let check_transfer = |party: &SinglesigParty, receive_data: &ReceiveData, status| {
        let transfer = party
            .list_transfers_filtered(AssetFilter::AnyOrNone, TransferScope::All)
            .into_iter()
            .find(|t| t.recipient_id.as_ref() == Some(&receive_data.recipient_id))
            .unwrap();
        assert_eq!(transfer.status, status);
        transfer
    };

    // refused: exact underpaid (blind), exact overpaid (witness), at least underpaid (witness)
    let exact_under = receive(&mut rcv_party, true, ReceiveAmountPolicy::Exact);
    let exact_over = receive(&mut rcv_party, false, ReceiveAmountPolicy::Exact);
    let at_least_under = receive(&mut rcv_party, false, ReceiveAmountPolicy::AtLeast);
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![
            blind_recipient(&exact_under, Assignment::Fungible(amount - 1)),
            witness_recipient(&exact_over, Assignment::Fungible(amount + 1), 1000),
            witness_recipient(&at_least_under, Assignment::Fungible(amount - 1), 1000),
        ],
    )]);
    let txid = party.send_retry(&recipient_map);
    assert!(!txid.is_empty());

    // transfers progress to status Failed after a refresh
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    // showing the policy they were checked against
    for (receive_data, policy) in [
        (&exact_under, ReceiveAmountPolicy::Exact),
        (&exact_over, ReceiveAmountPolicy::Exact),
        (&at_least_under, ReceiveAmountPolicy::AtLeast),
    ] {
        let transfer = check_transfer(&rcv_party, receive_data, TransferStatus::Failed);
        assert_eq!(transfer.receive_amount_policy, Some(policy));
    }
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::Failed));

    // accepted: exact (blind), at least overpaid (witness), whatever underpaid (witness)
    let exact = receive(&mut rcv_party, true, ReceiveAmountPolicy::Exact);
    let at_least_over = receive(&mut rcv_party, false, ReceiveAmountPolicy::AtLeast);
    let whatever_under = receive(&mut rcv_party, false, ReceiveAmountPolicy::Whatever);
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![
            blind_recipient(&exact, Assignment::Fungible(amount)),
            witness_recipient(&at_least_over, Assignment::Fungible(amount + 1), 1000),
            witness_recipient(&whatever_under, Assignment::Fungible(amount - 1), 1000),
        ],
    )]);
    let txid = party.send_retry(&recipient_map);
    assert!(!txid.is_empty());

    // transfers settle
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    mine(false);
    rcv_party.wait_for_refresh(Some(&asset.asset_id));
    party.wait_for_refresh(Some(&asset.asset_id));
    // each crediting the amount sent to it
    for (receive_data, sent) in [
        (&exact, amount),
        (&at_least_over, amount + 1),
        (&whatever_under, amount - 1),
    ] {
        let transfer = check_transfer(&rcv_party, receive_data, TransferStatus::Settled);
        assert_eq!(transfer.assignments, vec![Assignment::Fungible(sent)]);
    }
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::Settled));
    let balance = rcv_party.get_asset_balance(&asset.asset_id);
    assert_eq!(balance.settled, amount * 3);

    // a donation is accepted regardless of the policy, as it's already broadcast
    let donated = receive(&mut rcv_party, true, ReceiveAmountPolicy::Exact);
    let recipient_map =
        blind_recipient_map(&asset.asset_id, &donated, Assignment::Fungible(amount - 1));
    let txid = party
        .wallet
        .send(
            party.online,
            recipient_map,
            true,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            Some(PROXY_ENDPOINT.clone()),
        )
        .unwrap()
        .txid;
    rcv_party.wait_for_refresh(None);
    mine(false);
    rcv_party.wait_for_refresh(Some(&asset.asset_id));
    party.wait_for_refresh(Some(&asset.asset_id));
    let transfer = check_transfer(&rcv_party, &donated, TransferStatus::Settled);
    assert_eq!(transfer.assignments, vec![Assignment::Fungible(amount - 1)]);
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::Settled));
    let balance = rcv_party.get_asset_balance(&asset.asset_id);
    assert_eq!(balance.settled, amount * 4 - 1);
}

#[cfg(feature = "_online")]
fn min_confirmations_common(
    party: &mut SinglesigParty,
    rcv_party: &mut SinglesigParty,
    esplora: bool,
) {
    let amount: u64 = 66;

    // 2 minimum confirmations
    println!("2 confirmations");
    let min_confirmations = 2;

    // issue
    let asset = party.issue_asset_nia(None);

    // avoid bitcoind sync issues
    let _guard = stop_mining_when_alone();
    force_mine_no_resume_when_alone(esplora);

    // send
    let receive_data = rcv_party
        .wallet
        .blind_receive(
            Some(rcv_party.online),
            None,
            Assignment::Any,
            ReceiveAmountPolicy::Whatever,
            default_rcv_expiration(),
            TRANSPORT_ENDPOINTS.clone(),
            min_confirmations,
            None,
            None,
        )
        .unwrap();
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
    let txid = party
        .wallet
        .send(
            party.online,
            recipient_map,
            false,
            FEE_RATE,
            min_confirmations,
            default_send_expiration(),
            Some(PROXY_ENDPOINT.clone()),
        )
        .unwrap()
        .txid;
    assert!(!txid.is_empty());

    let rcv_transfer = rcv_party.get_test_transfer_recipient(&receive_data.recipient_id);
    let (rcv_transfer_data, _) = rcv_party.get_test_transfer_data(&rcv_transfer);
    let (_, rcv_batch_transfer) = rcv_party.get_test_transfer_related(&rcv_transfer);
    let (transfer, _, _) = party.get_test_transfer_sender(&txid);
    let (transfer_data, _) = party.get_test_transfer_data(&transfer);
    let (_, batch_transfer) = party.get_test_transfer_related(&transfer);
    assert_eq!(rcv_batch_transfer.min_confirmations, min_confirmations);
    assert_eq!(batch_transfer.min_confirmations, min_confirmations);
    assert_eq!(
        rcv_transfer_data.status,
        TransferStatus::WaitingCounterparty
    );
    assert_eq!(transfer_data.status, TransferStatus::WaitingCounterparty);

    // transfers progress to status WaitingConfirmations after a refresh
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));

    let (rcv_transfer_data, _) = rcv_party.get_test_transfer_data(&rcv_transfer);
    let (transfer_data, _) = party.get_test_transfer_data(&transfer);
    assert_eq!(
        rcv_transfer_data.status,
        TransferStatus::WaitingConfirmations
    );
    assert_eq!(transfer_data.status, TransferStatus::WaitingConfirmations);

    // transfers remain in status WaitingConfirmations after a block is mined
    force_mine_no_resume_when_alone(esplora);
    assert!(!rcv_party.refresh_all());
    assert!(!party.refresh_asset(&asset.asset_id));

    let (rcv_transfer_data, _) = rcv_party.get_test_transfer_data(&rcv_transfer);
    let (transfer_data, _) = party.get_test_transfer_data(&transfer);
    assert_eq!(
        rcv_transfer_data.status,
        TransferStatus::WaitingConfirmations
    );
    assert_eq!(transfer_data.status, TransferStatus::WaitingConfirmations);

    // transfers progress to status Settled after a second block is mined
    force_mine_no_resume_when_alone(esplora);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));

    let (rcv_transfer_data, _) = rcv_party.get_test_transfer_data(&rcv_transfer);
    let (transfer_data, _) = party.get_test_transfer_data(&transfer);
    assert_eq!(rcv_transfer_data.status, TransferStatus::Settled);
    assert_eq!(transfer_data.status, TransferStatus::Settled);

    // 0 minimum confirmations
    println!("0 confirmations");
    let min_confirmations = 0;

    // send
    let receive_data = rcv_party
        .wallet
        .blind_receive(
            Some(rcv_party.online),
            None,
            Assignment::Any,
            ReceiveAmountPolicy::Whatever,
            default_rcv_expiration(),
            TRANSPORT_ENDPOINTS.clone(),
            min_confirmations,
            None,
            None,
        )
        .unwrap();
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
    let txid = party
        .wallet
        .send(
            party.online,
            recipient_map,
            false,
            FEE_RATE,
            min_confirmations,
            default_send_expiration(),
            Some(PROXY_ENDPOINT.clone()),
        )
        .unwrap()
        .txid;
    assert!(!txid.is_empty());

    let rcv_transfer = rcv_party.get_test_transfer_recipient(&receive_data.recipient_id);
    let (rcv_transfer_data, _) = rcv_party.get_test_transfer_data(&rcv_transfer);
    let (_, rcv_batch_transfer) = rcv_party.get_test_transfer_related(&rcv_transfer);
    let (transfer, _, _) = party.get_test_transfer_sender(&txid);
    let (transfer_data, _) = party.get_test_transfer_data(&transfer);
    let (_, batch_transfer) = party.get_test_transfer_related(&transfer);
    assert_eq!(rcv_batch_transfer.min_confirmations, min_confirmations);
    assert_eq!(batch_transfer.min_confirmations, min_confirmations);
    assert_eq!(
        rcv_transfer_data.status,
        TransferStatus::WaitingCounterparty
    );
    assert_eq!(transfer_data.status, TransferStatus::WaitingCounterparty);

    // transfers progress to status WaitingConfirmations after a refresh
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));

    let (rcv_transfer_data, _) = rcv_party.get_test_transfer_data(&rcv_transfer);
    let (transfer_data, _) = party.get_test_transfer_data(&transfer);
    assert_eq!(
        rcv_transfer_data.status,
        TransferStatus::WaitingConfirmations
    );
    assert_eq!(transfer_data.status, TransferStatus::WaitingConfirmations);

    // transfers progress to status Settled before a block is mined
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));

    let (rcv_transfer_data, _) = rcv_party.get_test_transfer_data(&rcv_transfer);
    let (transfer_data, _) = party.get_test_transfer_data(&transfer);
    assert_eq!(rcv_transfer_data.status, TransferStatus::Settled);
    assert_eq!(transfer_data.status, TransferStatus::Settled);

    // spend received allocations
    let receive_data = party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount * 2),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid = rcv_party.send_retry(&recipient_map);
    assert!(!txid.is_empty());

    force_mine_no_resume_when_alone(esplora);
    party.wait_for_refresh(None);
    rcv_party.wait_for_refresh(Some(&asset.asset_id));
    drop(_guard);
    mine(esplora);
    party.wait_for_refresh(None);
    rcv_party.wait_for_refresh(Some(&asset.asset_id));

    let rcv_transfer = party.get_test_transfer_recipient(&receive_data.recipient_id);
    let (rcv_transfer_data, _) = party.get_test_transfer_data(&rcv_transfer);
    let (transfer, _, _) = rcv_party.get_test_transfer_sender(&txid);
    let (transfer_data, _) = rcv_party.get_test_transfer_data(&transfer);
    assert_eq!(rcv_transfer_data.status, TransferStatus::Settled);
    assert_eq!(transfer_data.status, TransferStatus::Settled);
}

#[cfg(feature = "bitcoind")]
#[test]
#[parallel]
fn min_confirmations_bitcoind() {
    initialize();

    // wallets
    let mut party = get_funded_party!(BITCOIND_URL.to_string());
    let mut rcv_party = get_funded_party!(BITCOIND_URL.to_string());

    min_confirmations_common(&mut party, &mut rcv_party, false);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn min_confirmations_electrum() {
    initialize();

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    min_confirmations_common(&mut party, &mut rcv_party, false);
}

#[cfg(feature = "esplora")]
#[test]
#[parallel]
fn min_confirmations_esplora() {
    initialize();

    // wallets
    let mut party = get_funded_party!(ESPLORA_URL.to_string());
    let mut rcv_party = get_funded_party!(ESPLORA_URL.to_string());

    min_confirmations_common(&mut party, &mut rcv_party, true);
}

#[cfg(feature = "waterfalls")]
#[test]
#[parallel]
fn min_confirmations_waterfalls() {
    initialize();

    // wallets
    let mut party = get_funded_party!(WATERFALLS_URL.to_string());
    let mut rcv_party = get_funded_party!(WATERFALLS_URL.to_string());

    min_confirmations_common(&mut party, &mut rcv_party, false);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn spv_proofs() {
    initialize();

    let amount: u64 = 66;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // issue and send: the consignment carries no proof, its only witness is not mined yet
    let asset = party.issue_asset_nia(None);
    let receive_data = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount),
            recipient_id: receive_data.recipient_id.clone(),
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
        }],
    )]);
    let txid_1 = party.send(recipient_map, FEE_RATE, None).txid;
    let consignment_path = party
        .wallet
        .get_send_consignment_path(&asset.asset_id, &txid_1);
    let consignment = RgbTransfer::load_file(consignment_path).unwrap();
    assert!(
        consignment
            .bundled_witnesses()
            .all(|bw| bw.spv_proof.is_none())
    );

    // settle the transfer
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    mine(false);
    rcv_party.wait_for_transfer_status_recipient(
        None,
        &receive_data.recipient_id,
        TransferStatus::Settled,
    );
    party.wait_for_refresh(Some(&asset.asset_id));

    // spend the received allocation: the consignment now carries a proof for the mined
    // witness of the first transfer, while its own (unmined) witness has none
    let receive_data_2 = party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount / 2),
            recipient_id: receive_data_2.recipient_id.clone(),
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            public_key: Some(receive_data_2.public_key.clone()),
            expiration_timestamp: Some(receive_data_2.expiration_timestamp),
            encryption: Encryption::Optional,
        }],
    )]);
    let txid_2 = rcv_party.send(recipient_map, FEE_RATE, None).txid;
    let consignment_path = rcv_party
        .wallet
        .get_send_consignment_path(&asset.asset_id, &txid_2);
    let consignment = RgbTransfer::load_file(consignment_path).unwrap();
    let proofs: HashMap<String, bool> = consignment
        .bundled_witnesses()
        .map(|bw| (bw.witness_id().to_string(), bw.spv_proof.is_some()))
        .collect();
    assert_eq!(proofs.get(&txid_1), Some(&true));
    assert_eq!(proofs.get(&txid_2), Some(&false));

    // the retrieved proof has been stored
    let txn = rcv_party.wallet.database().begin_transaction().unwrap();
    let stock = rcv_party.wallet.rgb_stock(&txn).unwrap();
    let proof = stock
        .witness_spv_proof(RgbTxid::from_str(&txid_1).unwrap())
        .unwrap();
    assert!(proof.is_some());
    drop(txn);

    // the receiver validates the consignment via the proof alone: looking up the mined witness
    // is refused, so validation can only succeed through the proof and the block header
    MOCK_SPV_ONLY.replace(true);
    party.wait_for_refresh(None);
    MOCK_SPV_ONLY.replace(false);
    let rcv_transfer = party.get_test_transfer_recipient(&receive_data_2.recipient_id);
    let (rcv_transfer_data, _) = party.get_test_transfer_data(&rcv_transfer);
    assert_eq!(
        rcv_transfer_data.status,
        TransferStatus::WaitingConfirmations
    );

    // and the transfer settles
    rcv_party.wait_for_refresh(Some(&asset.asset_id));
    mine(false);
    party.wait_for_transfer_status_recipient(
        None,
        &receive_data_2.recipient_id,
        TransferStatus::Settled,
    );
    rcv_party.wait_for_refresh(Some(&asset.asset_id));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn spend_double_receive() {
    initialize();

    let amount_1 = 100;
    let amount_2 = 200;

    // wallets
    // create bigger UTXOs for wallet_2 so a single one can support a witness transfer
    let mut party_1 = get_funded_party!();
    let mut party_3 = get_funded_party!();
    let mut party_2 = get_funded_noutxo_party!();
    party_2.create_utxos(false, None, Some(5000), FEE_RATE, None);

    // issue
    println!("issue");
    let asset = party_1.issue_asset_nia(None);

    // send a first time 1->2 (blind)
    println!("send blind 1->2");
    let receive_data = party_2.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount_1),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid_1 = party_1
        .wallet
        .send(
            party_1.online,
            recipient_map,
            true,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            Some(PROXY_ENDPOINT.clone()),
        )
        .unwrap()
        .txid;
    assert!(!txid_1.is_empty());
    // settle transfer
    mine(false);
    // check transfer status
    party_2.wait_for_refresh(None);
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(Some(&asset.asset_id));
    let rcv_transfer = party_2.get_test_transfer_recipient(&receive_data.recipient_id);
    let (rcv_transfer_data, _) = party_2.get_test_transfer_data(&rcv_transfer);
    let (transfer, _, _) = party_1.get_test_transfer_sender(&txid_1);
    let (transfer_data, _) = party_1.get_test_transfer_data(&transfer);
    assert_eq!(rcv_transfer_data.status, TransferStatus::Settled);
    assert_eq!(transfer_data.status, TransferStatus::Settled);

    // send a second time 1->2 (witness, so the 2 allocations can't be on the same UTXO)
    println!("send witness 1->2");
    let receive_data = party_2.witness_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount_2),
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
    let txid_2 = party_1
        .wallet
        .send(
            party_1.online,
            recipient_map,
            true,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            Some(PROXY_ENDPOINT.clone()),
        )
        .unwrap()
        .txid;
    assert!(!txid_2.is_empty());
    // settle transfer
    mine(false);
    // check transfer status
    party_2.wait_for_refresh(None);
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(Some(&asset.asset_id));
    let rcv_transfer = party_2.get_test_transfer_recipient(&receive_data.recipient_id);
    let (rcv_transfer_data, _) = party_2.get_test_transfer_data(&rcv_transfer);
    let (transfer, _, _) = party_1.get_test_transfer_sender(&txid_2);
    let (transfer_data, _) = party_1.get_test_transfer_data(&transfer);
    assert_eq!(rcv_transfer_data.status, TransferStatus::Settled);
    assert_eq!(transfer_data.status, TransferStatus::Settled);

    // check wallet_2 has the 2 expected allocations
    let unspents = party_2.list_unspents(true);
    let asset_unspents: Vec<&Unspent> = unspents
        .iter()
        .filter(|u| {
            u.rgb_allocations
                .iter()
                .any(|a| a.asset_id == Some(asset.asset_id.clone()))
        })
        .collect();
    assert_eq!(asset_unspents.len(), 2);
    assert!(
        asset_unspents
            .first()
            .unwrap()
            .rgb_allocations
            .iter()
            .any(|a| if let Assignment::Fungible(amt) = a.assignment {
                amt == amount_1
            } else {
                false
            })
    );
    assert!(
        asset_unspents
            .last()
            .unwrap()
            .rgb_allocations
            .iter()
            .any(|a| if let Assignment::Fungible(amt) = a.assignment {
                amt == amount_2
            } else {
                false
            })
    );

    // send 2->3, manually selecting the 1st allocation (blind, amount_1) only
    println!("send witness 2->3");
    let receive_data = party_3.witness_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount_1),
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
    // manually set the input unspents to the UTXO of the 1st allocation
    let db_data = party_2.db_data(false);
    let utxos = party_2.db_unspent_txos(db_data.txos.clone());
    let mut input_unspents = party_2.db_rgb_allocations(
        utxos,
        Some(db_data.colorings.clone()),
        Some(db_data.batch_transfers.clone()),
        Some(db_data.asset_transfers.clone()),
        Some(db_data.transfers.clone()),
    );
    input_unspents.retain(|u| {
        !u.rgb_allocations.is_empty()
            && u.rgb_allocations.iter().all(|a| {
                if let Assignment::Fungible(amt) = a.assignment {
                    amt == amount_1
                } else {
                    false
                }
            })
    });
    assert_eq!(input_unspents.len(), 1);
    println!("setting MOCK_INPUT_UNSPENTS");
    MOCK_INPUT_UNSPENTS.with_borrow_mut(|v| v.push(input_unspents.first().unwrap().clone()));
    // send (will use the manually-selected input unspent)
    let txid_3 = party_2.send_retry(&recipient_map);
    assert!(!txid_3.is_empty());
    // settle transfer
    party_3.wait_for_refresh(None);
    party_2.wait_for_refresh(Some(&asset.asset_id));
    mine(false);
    // check transfer status
    party_3.wait_for_refresh(None);
    party_2.wait_for_refresh(Some(&asset.asset_id));
    let rcv_transfer = party_3.get_test_transfer_recipient(&receive_data.recipient_id);
    let (rcv_transfer_data, _) = party_3.get_test_transfer_data(&rcv_transfer);
    let (transfer, _, _) = party_2.get_test_transfer_sender(&txid_3);
    let (transfer_data, _) = party_2.get_test_transfer_data(&transfer);
    assert_eq!(rcv_transfer_data.status, TransferStatus::Settled);
    assert_eq!(transfer_data.status, TransferStatus::Settled);

    // check final balances
    let balance_1 = party_1.get_asset_balance(&asset.asset_id);
    let balance_2 = party_2.get_asset_balance(&asset.asset_id);
    let balance_3 = party_3.get_asset_balance(&asset.asset_id);
    assert_eq!(
        balance_1,
        Balance {
            settled: AMOUNT - amount_1 - amount_2,
            future: AMOUNT - amount_1 - amount_2,
            spendable: AMOUNT - amount_1 - amount_2,
        }
    );
    assert_eq!(
        balance_2,
        Balance {
            settled: amount_2,
            future: amount_2,
            spendable: amount_2,
        }
    );
    assert_eq!(
        balance_3,
        Balance {
            settled: amount_1,
            future: amount_1,
            spendable: amount_1,
        }
    );
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn input_sorting() {
    initialize();

    let amounts: Vec<u64> = vec![444, 222, 555, 111, 333];
    let amount: u64 = 120;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // issue (allocations not sorted)
    let asset = party.issue_asset_nia(Some(&amounts));

    // send, spending the 111 and 222 allocations
    println!("\nsend 1");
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
    // settle transfers
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    mine(false);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));

    // check the intended UTXOs have been used
    let unspents = party.list_unspents(false);
    let allocations: Vec<&RgbAllocation> =
        unspents.iter().flat_map(|e| &e.rgb_allocations).collect();
    let mut cur_amounts: Vec<u64> = allocations
        .iter()
        .map(|a| {
            if let Assignment::Fungible(amt) = a.assignment {
                amt
            } else {
                0
            }
        })
        .collect();
    cur_amounts.sort();
    let mut expected_amounts = amounts.clone();
    expected_amounts.retain(|a| *a != 111 && *a != 222);
    expected_amounts.push(111 + 222 - amount);
    expected_amounts.sort();
    assert_eq!(cur_amounts, expected_amounts);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn spend_witness_receive_utxo() {
    initialize();

    let amount: u64 = 66;

    // wallets
    let mut party_1 = get_funded_party!();
    let mut party_2 = get_funded_noutxo_party!();

    // issue
    let asset_a = party_1.issue_asset_nia(None);

    // send
    let receive_data_1 = party_2.witness_receive();
    let recipient_map_1 = HashMap::from([(
        asset_a.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount),
            recipient_id: receive_data_1.recipient_id.clone(),
            public_key: Some(receive_data_1.public_key.clone()),
            expiration_timestamp: Some(receive_data_1.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: Some(WitnessData {
                amount_sat: 1000,
                blinding: None,
            }),
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid_1 = party_1.send_retry(&recipient_map_1);
    assert!(!txid_1.is_empty());

    // transfers progress to status WaitingConfirmations after a refresh
    party_2.wait_for_refresh(None);
    let transfer_1_recv = party_2.get_test_transfer_recipient(&receive_data_1.recipient_id);
    let (transfer_1_recv_data, _) = party_2.get_test_transfer_data(&transfer_1_recv);
    party_1.wait_for_refresh(Some(&asset_a.asset_id));
    let (transfer_1_send, _, _) = party_1.get_test_transfer_sender(&txid_1);
    let (transfer_1_send_data, _) = party_1.get_test_transfer_data(&transfer_1_send);
    assert_eq!(
        transfer_1_recv_data.status,
        TransferStatus::WaitingConfirmations
    );
    assert_eq!(
        transfer_1_send_data.status,
        TransferStatus::WaitingConfirmations
    );

    // mine and refresh the sender wallet only (receiver transfer still WaitingConfirmations)
    mine(false);
    party_1.wait_for_refresh(Some(&asset_a.asset_id));

    // sync DB TXOs for the receiver wallet
    party_2
        .wallet
        .create_utxos_begin(party_2.online, false, None, None, FEE_RATE, false, true)
        .unwrap();

    // make sure the witness receive UTXO is available
    assert!(party_2.list_unspents_with_sync(false).len() > 1);

    // try to issue an asset on the pending witness receive UTXO > should fail
    let result = party_2.issue_asset_nia_result(Some(&[AMOUNT]));
    assert!(matches!(result, Err(Error::InsufficientAllocationSlots)));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn rgb_change_on_btc_change() {
    initialize();

    let amount: u64 = 66;

    // wallets
    let mut party = get_funded_noutxo_party!();
    let mut rcv_party = get_funded_party!();

    // issue
    party.create_utxos(false, Some(1), None, FEE_RATE, None);
    let asset = party.issue_asset_nia(None);

    // send with no available colorable UTXOs (need to allocate change to BTC change UTXO)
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

    // RGB change has been allocated to the same UTXO as the BTC change (exists = false)
    let (transfer, _, _) = party.get_test_transfer_sender(&txid);
    let (transfer_data, _) = party.get_test_transfer_data(&transfer);
    let unspents = party.list_unspents(false);
    assert_eq!(
        unspents
            .iter()
            .filter(|u| u.utxo.colorable)
            .collect::<Vec<&Unspent>>()
            .len(),
        2
    );
    let change_unspent = unspents
        .into_iter()
        .find(|u| transfer_data.change_utxos.contains(&u.utxo.outpoint))
        .unwrap();
    assert!(!change_unspent.utxo.exists);
    let change_rgb_allocations = change_unspent.rgb_allocations;
    assert_eq!(change_rgb_allocations.len(), 1);
    let allocation = change_rgb_allocations.first().unwrap();
    assert_eq!(allocation.asset_id, Some(asset.asset_id));
    assert_eq!(allocation.assignment, Assignment::Fungible(AMOUNT - amount));

    // transfers progress to status WaitingConfirmations after a refresh
    rcv_party.wait_for_refresh(None);
    let rcv_transfer = rcv_party.get_test_transfer_recipient(&receive_data.recipient_id);
    let (rcv_transfer_data, _) = rcv_party.get_test_transfer_data(&rcv_transfer);
    party.wait_for_refresh(None);
    let (transfer, _, _) = party.get_test_transfer_sender(&txid);
    let (transfer_data, _) = party.get_test_transfer_data(&transfer);

    assert_eq!(
        rcv_transfer_data.status,
        TransferStatus::WaitingConfirmations
    );
    assert_eq!(transfer_data.status, TransferStatus::WaitingConfirmations);

    // transfers progress to status Settled after tx mining + refresh
    mine(false);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(None);

    let rcv_transfer = rcv_party.get_test_transfer_recipient(&receive_data.recipient_id);
    let (rcv_transfer_data, _) = rcv_party.get_test_transfer_data(&rcv_transfer);
    let (transfer, _, _) = party.get_test_transfer_sender(&txid);
    let (transfer_data, _) = party.get_test_transfer_data(&transfer);
    assert_eq!(rcv_transfer_data.status, TransferStatus::Settled);
    assert_eq!(transfer_data.status, TransferStatus::Settled);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn no_inexistent_utxos() {
    initialize();

    let amount: u64 = 66;

    // wallets
    let mut party = get_funded_noutxo_party!();
    let mut rcv_party = get_empty_party!();

    // create 1 UTXO
    let size = Some(UTXO_SIZE * 2);
    party.create_utxos(true, Some(1), size, FEE_RATE, None);

    // issue
    let asset = party.issue_asset_nia(Some(&[AMOUNT]));

    // send
    let receive_data = rcv_party.witness_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount),
            recipient_id: receive_data.recipient_id,
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: Some(WitnessData {
                amount_sat: UTXO_SIZE as u64,
                blinding: None,
            }),
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid = party.send_retry(&recipient_map);
    assert!(!txid.is_empty());

    party.show_unspent_colorings("after send (WaitingCounterparty)");

    // 1 UTXO being spent, 1 UTXO with exists = false
    // trying to get an UTXO for a blind receive should fail
    let result = party.blind_receive_result();
    assert!(matches!(result, Err(Error::InsufficientAllocationSlots)));
    // trying to issue an asset should fail
    let result = party.issue_asset_nia_result(None);
    assert!(matches!(result, Err(Error::InsufficientAllocationSlots)));
    let result = party.issue_asset_cfa_result(None, None);
    assert!(matches!(result, Err(Error::InsufficientAllocationSlots)));
    let result = party.issue_asset_uda_result(None, None, vec![]);
    assert!(matches!(result, Err(Error::InsufficientAllocationSlots)));
    // trying to create 1 UTXO with up_to = true should create 1
    party.create_utxos(true, Some(1), None, FEE_RATE, None);

    // 1 UTXO being spent, 1 UTXO with exists = false, 1 new UTXO
    // issuing an asset should now succeed
    let asset_2 = party.issue_asset_nia(Some(&[AMOUNT * 2]));

    party.show_unspent_colorings("after 2nd issue");

    // 1 UTXO being spent, 1 UTXO with exists = false, 1 UTXO with an allocated asset
    // trying to send more BTC than what's available in the UTXO being spent should fail
    let receive_data = rcv_party.witness_receive();
    let recipient_map = HashMap::from([(
        asset_2.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount),
            recipient_id: receive_data.recipient_id,
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: Some(WitnessData {
                amount_sat: UTXO_SIZE as u64,
                blinding: None,
            }),
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let result = party.send_begin_result(&recipient_map);
    assert!(matches!(result, Err(Error::InsufficientAllocationSlots)));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn min_fee_rate() {
    initialize();

    let amount: u64 = 66;
    let amount_sat: u64 = 698;
    let fee_rate = 1;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_empty_party!();

    // issue
    let asset = party.issue_asset_nia(None);

    // prepare transfer data
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        (1..=5)
            .map(|_| {
                let receive_data = rcv_party.witness_receive();
                Recipient {
                    assignment: Assignment::Fungible(amount),
                    recipient_id: receive_data.recipient_id,
                    public_key: Some(receive_data.public_key.clone()),
                    expiration_timestamp: Some(receive_data.expiration_timestamp),
                    encryption: Encryption::Optional,
                    witness_data: Some(WitnessData {
                        amount_sat,
                        blinding: None,
                    }),
                    transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
                }
            })
            .collect(),
    )]);

    // check fee amount is the expected one
    let res = party
        .wallet
        .send_begin(
            party.online,
            recipient_map.clone(),
            false,
            fee_rate,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            Some(PROXY_ENDPOINT.clone()),
            false,
        )
        .unwrap();
    let psbt = Psbt::from_str(&res.psbt).unwrap();
    let fee = psbt.fee().unwrap().to_sat();
    assert_eq!(fee, 510);

    // actual send
    party.fail_transfers_single(res.batch_transfer_idx.unwrap());
    let txid = party
        .wallet
        .send(
            party.online,
            recipient_map.clone(),
            false,
            fee_rate,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            Some(PROXY_ENDPOINT.clone()),
        )
        .unwrap()
        .txid;
    assert!(!txid.is_empty());

    // ACK transfer
    // broadcast tx
    rcv_party.wait_for_refresh(None);
    assert!(party.refresh_asset(&asset.asset_id));
}

#[cfg(feature = "_online")]
fn max_fee_exceeded_common(
    asset_id: &str,
    party: &mut SinglesigParty,
    rcv_party: &mut SinglesigParty,
    transfer_idx: i32,
) {
    let fee_rate = 20000;
    let amount = AMOUNT_SMALL;
    let amount_sat: u64 = 698;

    // get a lot of funds
    (0..9).for_each(|_| fund_wallet(party.get_address()));
    party.create_utxos(false, Some(20), Some(u32::MAX / 100), FEE_RATE, None);

    // prepare transfer data
    let receive_data = rcv_party.witness_receive();
    let recipient_map = HashMap::from([(
        asset_id.to_string(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount),
            recipient_id: receive_data.recipient_id,
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: Some(WitnessData {
                amount_sat,
                blinding: None,
            }),
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);

    // send
    let send_result = party
        .wallet
        .send(
            party.online,
            recipient_map.clone(),
            false,
            fee_rate,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            Some(PROXY_ENDPOINT.clone()),
        )
        .unwrap();
    assert!(!send_result.txid.is_empty());

    // ACK transfer
    // broadcast tx
    let result = rcv_party.refresh_result(None, &[]).unwrap();
    assert_eq!(
        result,
        HashMap::from([(
            transfer_idx - 1,
            RefreshedTransfer {
                updated_status: Some(TransferStatus::WaitingConfirmations),
                failure: None,
            }
        )])
    );
    assert!(matches!(
        rcv_party.wallet.fail_transfers(
            rcv_party.online,
            Some(receive_data.batch_transfer_idx),
            false,
            false
        ),
        Err(Error::CannotFailBatchTransfer)
    ));
    let result = party.refresh_result(None, &[]).unwrap();
    assert_eq!(
        result,
        HashMap::from([(
            transfer_idx,
            RefreshedTransfer {
                updated_status: None,
                failure: Some(Error::MaxFeeExceeded {
                    txid: send_result.txid.clone()
                }),
            }
        )])
    );
    // v1.0: the signed TX was released to the recipient(s) when they ACKed, so the sender can no
    // longer revoke it (ack.clean is denied) and the transfer can no longer be failed
    assert!(matches!(
        party.wallet.fail_transfers(
            party.online,
            Some(send_result.batch_transfer_idx),
            false,
            false
        ),
        Err(Error::CannotFailBatchTransfer)
    ));
}

#[cfg(feature = "bitcoind")]
#[test]
#[serial]
fn max_fee_exceeded_bitcoind() {
    initialize();

    let mut party = get_funded_party!(BITCOIND_URL.to_string());
    let mut rcv_party = get_empty_party!(BITCOIND_URL.to_string());

    let asset = party.issue_asset_nia(None);

    max_fee_exceeded_common(&asset.asset_id, &mut party, &mut rcv_party, 2);
}

#[cfg(feature = "electrum")]
#[test]
#[serial]
fn max_fee_exceeded_electrum() {
    initialize();

    let mut party = get_funded_party!();
    let mut rcv_party = get_empty_party!();

    let asset = party.issue_asset_nia(None);

    max_fee_exceeded_common(&asset.asset_id, &mut party, &mut rcv_party, 2);
}

#[cfg(feature = "esplora")]
#[test]
#[serial]
fn max_fee_exceeded_esplora() {
    initialize();

    let mut party = get_funded_party!(ESPLORA_URL.to_string());
    let mut rcv_party = get_empty_party!(ESPLORA_URL.to_string());

    let asset = party.issue_asset_nia(None);

    max_fee_exceeded_common(&asset.asset_id, &mut party, &mut rcv_party, 2);
}

#[cfg(feature = "waterfalls")]
#[test]
#[serial]
fn max_fee_exceeded_waterfalls() {
    initialize();

    let mut party = get_funded_party!(WATERFALLS_URL.to_string());
    let mut rcv_party = get_empty_party!(WATERFALLS_URL.to_string());

    let asset = party.issue_asset_nia(None);

    max_fee_exceeded_common(&asset.asset_id, &mut party, &mut rcv_party, 2);
}

#[cfg(feature = "_online")]
fn min_relay_fee_common(
    asset_id: &str,
    party: &mut SinglesigParty,
    rcv_party: &mut SinglesigParty,
    transfer_idx: i32,
) {
    let fee_rate = 0;
    let amount = AMOUNT_SMALL;
    let amount_sat: u64 = 698;

    // prepare transfer data
    let recipient_map = HashMap::from([(
        asset_id.to_string(),
        (1..=5)
            .map(|_| {
                let receive_data = rcv_party.witness_receive();
                Recipient {
                    assignment: Assignment::Fungible(amount),
                    recipient_id: receive_data.recipient_id,
                    public_key: Some(receive_data.public_key.clone()),
                    expiration_timestamp: Some(receive_data.expiration_timestamp),
                    encryption: Encryption::Optional,
                    witness_data: Some(WitnessData {
                        amount_sat,
                        blinding: None,
                    }),
                    transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
                }
            })
            .collect(),
    )]);

    // check fee amount is the expected one
    println!("setting MOCK_CHECK_FEE_RATE");
    MOCK_CHECK_FEE_RATE.replace(vec![true, true]);
    let res = party
        .wallet
        .send_begin(
            party.online,
            recipient_map.clone(),
            false,
            fee_rate,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            Some(PROXY_ENDPOINT.clone()),
            false,
        )
        .unwrap();
    let psbt = Psbt::from_str(&res.psbt).unwrap();
    let fee = psbt.fee().unwrap().to_sat();
    assert_eq!(fee, 0);
    party.fail_transfers_single(res.batch_transfer_idx.unwrap());

    // actual send
    println!("setting MOCK_CHECK_FEE_RATE");
    MOCK_CHECK_FEE_RATE.replace(vec![true, true]);
    let send_result = party
        .wallet
        .send(
            party.online,
            recipient_map.clone(),
            false,
            fee_rate,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            Some(PROXY_ENDPOINT.clone()),
        )
        .unwrap();
    assert!(!send_result.txid.is_empty());

    // The last ACK releases the TX and its broadcast hits the fee error. Acceptance is retained;
    // the other receives fetch the released TX from WaitingBroadcast on their next refresh.
    let result = rcv_party.refresh_result(None, &[]).unwrap();
    assert!(result.transfers_changed());
    assert!(result.values().all(|r| r.failure.is_none()));
    let result = rcv_party.refresh_result(None, &[]).unwrap();
    assert!(result.values().all(|r| r.failure.is_none()));
    assert!(
        rcv_party
            .db_batch_transfers()
            .iter()
            .all(|b| b.status == TransferStatus::WaitingConfirmations)
    );
    let result = party.refresh_result(None, &[]).unwrap();
    assert_eq!(
        result,
        HashMap::from([(
            transfer_idx,
            RefreshedTransfer {
                updated_status: None,
                failure: Some(Error::MinFeeNotMet {
                    txid: send_result.txid.clone()
                }),
            }
        )])
    );
    // v1.0: the signed TX was released to the recipient(s) when they ACKed, so the sender can no
    // longer revoke it (ack.clean is denied) and the transfer can no longer be failed
    assert!(matches!(
        party.wallet.fail_transfers(
            party.online,
            Some(send_result.batch_transfer_idx),
            false,
            false
        ),
        Err(Error::CannotFailBatchTransfer)
    ));
}

#[cfg(feature = "bitcoind")]
#[test]
#[parallel]
fn min_relay_fee_bitcoind() {
    initialize();

    let mut party = get_funded_party!(BITCOIND_URL.to_string());
    let mut rcv_party = get_empty_party!(BITCOIND_URL.to_string());

    let asset = party.issue_asset_nia(None);

    min_relay_fee_common(&asset.asset_id, &mut party, &mut rcv_party, 3);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn min_relay_fee_electrum() {
    initialize();

    let mut party = get_funded_party!();
    let mut rcv_party = get_empty_party!();

    let asset = party.issue_asset_nia(None);

    min_relay_fee_common(&asset.asset_id, &mut party, &mut rcv_party, 3);
}

#[cfg(feature = "esplora")]
#[test]
#[parallel]
fn min_relay_fee_esplora() {
    initialize();

    let mut party = get_funded_party!(ESPLORA_URL.to_string());
    let mut rcv_party = get_empty_party!(ESPLORA_URL.to_string());

    let asset = party.issue_asset_nia(None);

    min_relay_fee_common(&asset.asset_id, &mut party, &mut rcv_party, 3);
}

#[cfg(feature = "waterfalls")]
#[test]
#[parallel]
fn min_relay_fee_waterfalls() {
    initialize();

    let mut party = get_funded_party!(WATERFALLS_URL.to_string());
    let mut rcv_party = get_empty_party!(WATERFALLS_URL.to_string());

    let asset = party.issue_asset_nia(None);

    min_relay_fee_common(&asset.asset_id, &mut party, &mut rcv_party, 3);
}

/// Send `AMOUNT_SMALL` of a new NIA to `receive_data`, a blind receive if `blind`, at `fee_rate`.
/// Returns the asset ID, the signed TX and the result of `send_end`.
#[cfg(feature = "electrum")]
fn send_to_receive(
    party: &mut SinglesigParty,
    receive_data: &ReceiveData,
    blind: bool,
    donation: bool,
    fee_rate: u64,
) -> (String, BdkTransaction, Result<OperationResult, Error>) {
    let asset = party.issue_asset_nia(None);
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(AMOUNT_SMALL),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: (!blind).then_some(WitnessData {
                amount_sat: 1000,
                blinding: None,
            }),
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let begin = party
        .wallet
        .send_begin(
            party.online,
            recipient_map,
            donation,
            fee_rate,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            Some(PROXY_ENDPOINT.clone()),
            false,
        )
        .unwrap();
    let signed_psbt = party.wallet.sign_psbt(begin.psbt, None).unwrap();
    let tx = Psbt::from_str(&signed_psbt)
        .unwrap()
        .extract_tx_unchecked_fee_rate();
    let res = party.wallet.send_end(party.online, signed_psbt);
    (asset.asset_id, tx, res)
}

/// [`send_to_receive`] at a fee rate above the broadcast fee cap of the nodes.
#[cfg(feature = "electrum")]
fn send_above_fee_cap(
    party: &mut SinglesigParty,
    receive_data: &ReceiveData,
    blind: bool,
    donation: bool,
) -> (String, BdkTransaction, Result<OperationResult, Error>) {
    // a send only spends colored UTXOs, so they must be able to pay the fee
    (0..9).for_each(|_| fund_wallet(party.get_address()));
    party.create_utxos(false, Some(20), Some(u32::MAX / 100), FEE_RATE, None);
    send_to_receive(party, receive_data, blind, donation, 20000)
}

#[cfg(feature = "electrum")]
#[test]
#[serial]
fn fee_error_after_ack_settles_when_broadcast_elsewhere() {
    initialize();

    for blind in [false, true] {
        let mut party = get_funded_party!();
        let mut rcv_party = get_funded_party!();
        let receive_data = if blind {
            rcv_party.blind_receive()
        } else {
            rcv_party.witness_receive()
        };
        let (asset_id, tx, res) = send_above_fee_cap(&mut party, &receive_data, blind, false);
        res.unwrap();

        // failing the receive first ACKs it, which releases the TX with a broadcast deadline: the
        // fee error of the recipient's own broadcast must not fail it, as the TX can still be
        // broadcast elsewhere
        assert!(matches!(
            rcv_party.wallet.fail_transfers(
                rcv_party.online,
                Some(receive_data.batch_transfer_idx),
                false,
                false
            ),
            Err(Error::CannotFailBatchTransfer)
        ));
        assert_eq!(
            rcv_party.transfer_status_recipient(&receive_data.recipient_id),
            TransferStatus::WaitingConfirmations
        );

        // a node without a fee cap broadcasts the TX
        let raw_tx = hex::encode(bdk_wallet::bitcoin::consensus::serialize(&tx));
        assert_eq!(
            miner_cli(&["sendrawtransaction", &raw_tx, "0"]),
            tx.compute_txid().to_string()
        );
        mine(false);
        rcv_party.wait_for_transfer_status_recipient(
            None,
            &receive_data.recipient_id,
            TransferStatus::Settled,
        );
        assert_eq!(rcv_party.get_asset_balance(&asset_id).settled, AMOUNT_SMALL);
    }
}

#[cfg(feature = "electrum")]
#[test]
#[serial]
fn broadcast_error_after_ack_with_deadline_is_retried() {
    initialize();

    let mut party = get_funded_party!();
    let mut rcv_party = get_empty_party!();
    let receive_data = rcv_party.witness_receive();
    let (asset_id, _, res) = send_to_receive(&mut party, &receive_data, false, false, FEE_RATE);
    res.unwrap();

    // the TX released by the sender proxy has a broadcast deadline, by which the receive is failed
    // if the TX doesn't confirm: until then it's kept after any broadcast error
    MOCK_BROADCAST_FAILURES.replace(1);
    let result = rcv_party.refresh_result(None, &[]).unwrap();
    assert_eq!(MOCK_BROADCAST_FAILURES.take(), 0);
    assert_eq!(
        result[&receive_data.batch_transfer_idx],
        RefreshedTransfer {
            updated_status: Some(TransferStatus::WaitingConfirmations),
            failure: None,
        }
    );
    let batch_transfer = rcv_party
        .db_batch_transfers()
        .into_iter()
        .find(|bt| bt.idx == receive_data.batch_transfer_idx)
        .unwrap();
    assert!(batch_transfer.broadcast_deadline.is_some());

    // the sender doesn't refresh, so only the recipient's next attempt can broadcast the TX
    let result = rcv_party.refresh_result(None, &[]).unwrap();
    assert_eq!(
        result[&receive_data.batch_transfer_idx],
        RefreshedTransfer {
            updated_status: None,
            failure: None,
        }
    );
    mine(false);
    rcv_party.wait_for_transfer_status_recipient(
        None,
        &receive_data.recipient_id,
        TransferStatus::Settled,
    );
    assert_eq!(rcv_party.get_asset_balance(&asset_id).settled, AMOUNT_SMALL);
}

#[cfg(feature = "electrum")]
#[test]
#[serial]
fn broadcast_error_after_ack_without_deadline_fails_refresh() {
    initialize();

    let mut party = get_funded_party!();
    let mut rcv_party = get_empty_party!();
    let receive_data = rcv_party.witness_receive();
    let (asset_id, _, res) = send_to_receive(&mut party, &receive_data, false, true, FEE_RATE);
    res.unwrap();

    // a donation has no broadcast deadline: the error fails the refresh, leaving the receive as it
    // was for the next refresh to try again
    MOCK_BROADCAST_FAILURES.replace(1);
    let result = rcv_party.refresh_result(None, &[]).unwrap();
    assert_eq!(MOCK_BROADCAST_FAILURES.take(), 0);
    let refreshed = &result[&receive_data.batch_transfer_idx];
    assert_eq!(refreshed.updated_status, None);
    assert!(matches!(
        refreshed.failure,
        Some(Error::FailedBroadcast { .. })
    ));
    assert_eq!(
        rcv_party.transfer_status_recipient(&receive_data.recipient_id),
        TransferStatus::WaitingCounterparty
    );
    assert_eq!(
        rcv_party
            .get_test_transfer_recipient(&receive_data.recipient_id)
            .ack,
        None
    );

    // the next refresh accepts the receive
    let result = rcv_party.refresh_result(None, &[]).unwrap();
    assert_eq!(
        result[&receive_data.batch_transfer_idx],
        RefreshedTransfer {
            updated_status: Some(TransferStatus::WaitingConfirmations),
            failure: None,
        }
    );
    mine(false);
    rcv_party.wait_for_transfer_status_recipient(
        None,
        &receive_data.recipient_id,
        TransferStatus::Settled,
    );
    assert_eq!(rcv_party.get_asset_balance(&asset_id).settled, AMOUNT_SMALL);
}

#[cfg(feature = "electrum")]
#[test]
#[serial]
fn fee_error_without_deadline_cannot_fail_before_expiration() {
    initialize();

    let mut party = get_funded_party!();
    let mut rcv_party = get_empty_party!();
    let receive_data = rcv_party.witness_receive();
    let (asset_id, tx, res) = send_above_fee_cap(&mut party, &receive_data, false, true);
    // the consignment, carrying the signed TX, is posted before the sender broadcasts the TX
    assert!(matches!(res, Err(Error::MaxFeeExceeded { .. })));

    // a donation has no broadcast deadline: the fee error of the recipient's broadcast fails the
    // refresh, while the TX can still be broadcast elsewhere, so the receive can't be failed until
    // it expires
    assert!(matches!(
        rcv_party.wallet.fail_transfers(
            rcv_party.online,
            Some(receive_data.batch_transfer_idx),
            false,
            false
        ),
        Err(Error::MaxFeeExceeded { .. })
    ));
    assert_eq!(
        rcv_party.transfer_status_recipient(&receive_data.recipient_id),
        TransferStatus::WaitingCounterparty
    );

    // a node without a fee cap broadcasts the TX
    let raw_tx = hex::encode(bdk_wallet::bitcoin::consensus::serialize(&tx));
    assert_eq!(
        miner_cli(&["sendrawtransaction", &raw_tx, "0"]),
        tx.compute_txid().to_string()
    );
    mine(false);
    rcv_party.wait_for_transfer_status_recipient(
        None,
        &receive_data.recipient_id,
        TransferStatus::Settled,
    );
    assert_eq!(rcv_party.get_asset_balance(&asset_id).settled, AMOUNT_SMALL);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn script_buf_to_from_recipient_id() {
    initialize();

    // wallets
    let mut party = get_funded_party!();

    // get a script bug from an address (witness receive)
    let address_str = party.get_address();
    let script_buf = party.wallet.get_script_pubkey(&address_str).unwrap();

    // recipient ID from script buf
    let recipient_id = recipient_id_from_script_buf(script_buf.clone(), BitcoinNetwork::Regtest);

    // script buf from recipient ID Some
    let script_from_recipient = script_buf_from_recipient_id(recipient_id).unwrap();

    // checks
    assert!(script_from_recipient.is_some());
    assert_eq!(script_from_recipient.unwrap(), script_buf);

    // script buf from recipient ID None (blinded)
    let receive_data = party.blind_receive();
    let script_from_recipient = script_buf_from_recipient_id(receive_data.recipient_id).unwrap();
    assert!(script_from_recipient.is_none());

    // script buf from recipient ID None (bad recipient ID)
    let result = script_buf_from_recipient_id(s!(""));
    assert!(matches!(result, Err(Error::InvalidRecipientID)));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn skip_sync() {
    initialize();

    let amount: u64 = 66;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // issue (2 allocations, 1 per send)
    let issue_amounts = [100, 200];
    let asset = party.issue_asset_nia(Some(&issue_amounts));
    let transfers = party.list_transfers(Some(&asset.asset_id));
    assert_eq!(transfers.len(), 1);
    assert_eq!(transfers.first().unwrap().kind, TransferKind::Issuance);

    // send (blinded) skipping sync
    let receive_data_1 = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount),
            recipient_id: receive_data_1.recipient_id.clone(),
            public_key: Some(receive_data_1.public_key.clone()),
            expiration_timestamp: Some(receive_data_1.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid_1 = party
        .wallet
        .send(
            party.online,
            recipient_map.clone(),
            false,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            Some(PROXY_ENDPOINT.clone()),
        )
        .unwrap()
        .txid;
    assert!(!txid_1.is_empty());

    let rcv_transfer = rcv_party.get_test_transfer_recipient(&receive_data_1.recipient_id);
    let (rcv_transfer_data, _) = rcv_party.get_test_transfer_data(&rcv_transfer);
    let (transfer, _, _) = party.get_test_transfer_sender(&txid_1);
    let (transfer_data, _) = party.get_test_transfer_data(&transfer);

    // amount
    let change = issue_amounts[0] - amount;
    assert_eq!(
        transfer_data.assignments,
        vec![Assignment::Fungible(change)]
    );
    assert_eq!(rcv_transfer.requested_assignment, Some(Assignment::Any));
    assert_eq!(
        transfer.requested_assignment,
        Some(Assignment::Fungible(amount))
    );
    // status
    assert_eq!(
        rcv_transfer_data.status,
        TransferStatus::WaitingCounterparty
    );
    assert_eq!(transfer_data.status, TransferStatus::WaitingCounterparty);

    // send (witness) skipping sync
    let receive_data_2 = rcv_party.witness_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount),
            recipient_id: receive_data_2.recipient_id.clone(),
            public_key: Some(receive_data_2.public_key.clone()),
            expiration_timestamp: Some(receive_data_2.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: Some(WitnessData {
                amount_sat: 1000,
                blinding: None,
            }),
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid_2 = party
        .wallet
        .send(
            party.online,
            recipient_map.clone(),
            false,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            Some(PROXY_ENDPOINT.clone()),
        )
        .unwrap()
        .txid;
    assert!(!txid_2.is_empty());

    let rcv_transfer = rcv_party.get_test_transfer_recipient(&receive_data_2.recipient_id);
    let (rcv_transfer_data, _) = rcv_party.get_test_transfer_data(&rcv_transfer);
    let (transfer, _, _) = party.get_test_transfer_sender(&txid_2);
    let (transfer_data, _) = party.get_test_transfer_data(&transfer);

    // amount
    assert_eq!(
        transfer_data.assignments,
        vec![Assignment::Fungible(issue_amounts[1] - amount)]
    );
    assert_eq!(rcv_transfer.requested_assignment, Some(Assignment::Any));
    assert_eq!(
        transfer.requested_assignment,
        Some(Assignment::Fungible(amount))
    );
    // status
    assert_eq!(
        rcv_transfer_data.status,
        TransferStatus::WaitingCounterparty
    );
    assert_eq!(transfer_data.status, TransferStatus::WaitingCounterparty);

    // settle transfers
    rcv_party.wait_for_refresh_raw(None, Some(&[1, 2]));
    party.wait_for_refresh_raw(None, Some(&[2, 3]));
    mine(false);
    rcv_party.wait_for_refresh_raw(None, Some(&[1, 2]));
    party.wait_for_refresh_raw(None, Some(&[2, 3]));
    assert!(party.check_test_transfer_status_sender(&txid_1, TransferStatus::Settled));
    assert!(party.check_test_transfer_status_sender(&txid_2, TransferStatus::Settled));

    // send to oneself (witness) skipping sync
    let receive_data_3 = party.witness_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount),
            recipient_id: receive_data_3.recipient_id.clone(),
            public_key: Some(receive_data_3.public_key.clone()),
            expiration_timestamp: Some(receive_data_3.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: Some(WitnessData {
                amount_sat: 1000,
                blinding: None,
            }),
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid_3 = party
        .wallet
        .send(
            party.online,
            recipient_map.clone(),
            false,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            Some(PROXY_ENDPOINT.clone()),
        )
        .unwrap()
        .txid;
    assert!(!txid_3.is_empty());

    // transfers are in WaitingCounterparty
    let rcv_transfer = party.get_test_transfer_recipient(&receive_data_3.recipient_id);
    let (rcv_transfer_data, _) = party.get_test_transfer_data(&rcv_transfer);
    let (transfer, _, _) = party.get_test_transfer_sender(&txid_3);
    let (transfer_data, _) = party.get_test_transfer_data(&transfer);
    assert_eq!(rcv_transfer.requested_assignment, Some(Assignment::Any));
    assert_eq!(
        transfer.requested_assignment,
        Some(Assignment::Fungible(amount))
    );
    assert_eq!(
        rcv_transfer_data.status,
        TransferStatus::WaitingCounterparty
    );
    assert_eq!(transfer_data.status, TransferStatus::WaitingCounterparty);

    // refresh skipping sync
    party
        .wallet
        .refresh(party.online, None, vec![], true)
        .unwrap();

    // transfers are now in WaitingConfirmations
    let rcv_transfer = party.get_test_transfer_recipient(&receive_data_3.recipient_id);
    let (rcv_transfer_data, _) = party.get_test_transfer_data(&rcv_transfer);
    let batch_transfers = party.db_batch_transfers_filtered(&txid_3);
    let batch_transfer = batch_transfers.iter().find(|t| t.idx == 5).unwrap();
    let asset_transfer = party.get_test_asset_transfer(batch_transfer.idx);
    let transfers: Vec<DbTransfer> = party.db_transfers_filtered(asset_transfer.idx);
    assert_eq!(transfers.len(), 1);
    let transfer = transfers.first().unwrap();
    let (transfer_data, _) = party.get_test_transfer_data(transfer);
    assert_eq!(
        rcv_transfer_data.assignments,
        vec![Assignment::Fungible(amount)]
    );
    assert_eq!(
        transfer_data.assignments,
        vec![Assignment::Fungible(asset.issued_supply - amount * 3)]
    );
    assert_eq!(
        rcv_transfer_data.status,
        TransferStatus::WaitingConfirmations
    );
    assert_eq!(transfer_data.status, TransferStatus::WaitingConfirmations);

    // mine and refresh skipping sync > cannot refresh ReceiveWitness transfer as a sync is needed
    mine(false);
    party
        .wallet
        .refresh(party.online, None, vec![], true)
        .unwrap();
    party.show_unspent_colorings("after refresh 2");

    // Send transfer is now settled
    let batch_transfers = party.db_batch_transfers_filtered(&txid_3);
    let batch_transfer = batch_transfers.iter().find(|t| t.idx == 5).unwrap();
    let asset_transfer = party.get_test_asset_transfer(batch_transfer.idx);
    let transfers: Vec<DbTransfer> = party.db_transfers_filtered(asset_transfer.idx);
    let transfer = transfers.first().unwrap();
    let (transfer_data, _) = party.get_test_transfer_data(transfer);
    assert_eq!(transfer_data.status, TransferStatus::Settled);

    // sync and refresh again (still skipping sync) > ReceiveWitness transfer now refreshes + new UTXO appears
    party
        .wallet
        .sync(
            party.online,
            SyncOptions {
                keychain: SyncKeychain::Colored,
                strategy: SyncStrategy::FastSync,
            },
        )
        .unwrap();
    party
        .wallet
        .refresh(party.online, None, vec![], true)
        .unwrap();
    party.show_unspent_colorings("after refresh 3");

    // ReceiveWitness transfer is now settled as well
    let rcv_transfer = party.get_test_transfer_recipient(&receive_data_3.recipient_id);
    let (rcv_transfer_data, _) = party.get_test_transfer_data(&rcv_transfer);
    assert_eq!(rcv_transfer_data.status, TransferStatus::Settled);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn ifa_success() {
    initialize();

    let amount_fungible: u64 = 66;
    let amount_inflation: u64 = 42;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // issue
    let asset = party.issue_asset_ifa(None, None, None);
    party.show_unspent_colorings("after issuance");
    let transfers = party.list_transfers(Some(&asset.asset_id));
    assert_eq!(transfers.len(), 1);
    assert!(transfers.iter().any(|t| t.kind == TransferKind::Issuance));

    // issuance checks
    let unspents = party.list_unspents(false);
    let mut allocations = unspents.iter().flat_map(|u| &u.rgb_allocations);
    assert!(allocations.any(|a| a.assignment == Assignment::Fungible(AMOUNT)));
    assert!(allocations.any(|a| a.assignment == Assignment::InflationRight(AMOUNT_INFLATION)));

    // send
    let receive_data_fungible = rcv_party.blind_receive();
    let receive_data_inflation = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![
            Recipient {
                assignment: Assignment::Fungible(amount_fungible),
                recipient_id: receive_data_fungible.recipient_id.clone(),
                public_key: Some(receive_data_fungible.public_key.clone()),
                expiration_timestamp: Some(receive_data_fungible.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            },
            Recipient {
                assignment: Assignment::InflationRight(amount_inflation),
                recipient_id: receive_data_inflation.recipient_id.clone(),
                public_key: Some(receive_data_inflation.public_key.clone()),
                expiration_timestamp: Some(receive_data_inflation.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            },
        ],
    )]);
    let txid = party.send_retry(&recipient_map);
    assert!(!txid.is_empty());
    party.show_unspent_colorings("after send");

    // transfers progress to status Settled after refreshing
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(None);
    mine(false);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(None);

    // transfer checks
    let recv_fungible = rcv_party.get_test_transfer_recipient(&receive_data_fungible.recipient_id);
    let (recv_fungible_data, _) = rcv_party.get_test_transfer_data(&recv_fungible);
    assert_eq!(recv_fungible_data.status, TransferStatus::Settled);
    let recv_inflation =
        rcv_party.get_test_transfer_recipient(&receive_data_inflation.recipient_id);
    let (recv_inflation_data, _) = rcv_party.get_test_transfer_data(&recv_inflation);
    assert_eq!(recv_inflation_data.status, TransferStatus::Settled);

    let transfers = party.list_transfers(Some(&asset.asset_id));
    assert_eq!(transfers.len(), 3);
    let mut sends = transfers.iter().filter(|t| t.kind == TransferKind::Send);
    assert_eq!(sends.clone().count(), 2);
    let send_fungible = sends
        .find(|t| t.requested_assignment == Some(Assignment::Fungible(amount_fungible)))
        .unwrap();
    let send_inflation = sends
        .find(|t| t.requested_assignment == Some(Assignment::InflationRight(amount_inflation)))
        .unwrap();
    assert_eq!(send_fungible.status, TransferStatus::Settled);
    assert_eq!(send_inflation.status, TransferStatus::Settled);

    // change checks
    assert!(!send_fungible.change_utxos.is_empty());
    assert!(!send_inflation.change_utxos.is_empty());

    // send all assets to another UTXO
    party.show_unspent_colorings("before asset move");
    let Balance {
        settled: _,
        future: _,
        spendable: asset_total,
    } = party.get_asset_balance(&asset.asset_id);
    let receive_data = party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(asset_total),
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
    // settle the transfers
    party.show_unspent_colorings("after asset send to oneself");
    party.wait_for_refresh(None);
    party.show_unspent_colorings("after asset send to oneself + refresh 1");
    mine(false);
    party.wait_for_refresh(None);

    // send InflationRight only
    // settle the transfers
    party.show_unspent_colorings("before InflationRights move");
    let unspents = party.list_unspents_with_sync(true);
    let inflation_right_amount = unspents
        .iter()
        .flat_map(|u| u.rgb_allocations.clone())
        .filter(|a| matches!(a.assignment, Assignment::InflationRight(_)))
        .map(|a| a.assignment.inflation_amount())
        .sum::<u64>();
    let receive_data = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::InflationRight(inflation_right_amount),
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
    // check asset allocations are still spendable (not selected as input)
    party.show_unspent_colorings("after InflationRights move");
    let balance = party.get_asset_balance(&asset.asset_id);
    let expected_balance = Balance {
        settled: asset_total,
        future: asset_total,
        spendable: asset_total,
    };
    assert_eq!(balance, expected_balance);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(None);
    mine(false);
    // check final balances
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(None);
    party.show_unspent_colorings("after InflationRights move + refresh");
    let balance = party.get_asset_balance(&asset.asset_id);
    let expected_balance = Balance {
        settled: asset_total,
        future: asset_total,
        spendable: asset_total,
    };
    assert_eq!(balance, expected_balance);
    let unspents = party.list_unspents_with_sync(true);
    let inflation_right_amount = unspents
        .iter()
        .flat_map(|u| u.rgb_allocations.clone())
        .filter(|a| matches!(a.assignment, Assignment::InflationRight(_)))
        .map(|a| a.assignment.inflation_amount())
        .sum::<u64>();
    assert_eq!(inflation_right_amount, 0);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn ifa_reject_list() {
    initialize();

    println!("\n=== SCENARIO 1: spending opout in rejectlist - send FAILS then WORKS");
    test_reject_list_scenario_1();

    println!(
        "\n=== SCENARIO 2: spending opout with ancestor in rejectlist - send FAILS then WORKS"
    );
    test_reject_list_scenario_2();

    println!("\n=== SCENARIO 3: spending opout in rejectlist but also in allowlist - WORKS");
    test_reject_list_scenario_3();

    println!(
        "\n=== SCENARIO 4: old ancestor in rejectlist but recent ancestor in allowlist - WORKS"
    );
    test_reject_list_scenario_4();

    println!("\n=== SCENARIO 5: rejected opout in DAG but not in ancestry chain - WORKS");
    test_reject_list_scenario_5();
}

#[cfg(feature = "electrum")]
fn test_reject_list_scenario_1() {
    let mut party_1 = get_funded_party!();
    let mut party_2 = get_funded_party!();
    let mut party_3 = get_funded_party!();

    let list_name = "reject1.list";

    write_opouts_to_reject_list(list_name, &[]);
    let asset = party_1.issue_asset_ifa(
        Some(&[100, 100]),
        Some(&[50]),
        Some(format!("http://localhost:8140/lists/{list_name}")),
    );

    let receive_data = party_2.blind_receive();
    let amt = 60;
    let recipient_map_1 = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amt),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid = party_1.send_retry(&recipient_map_1);
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(None);
    mine(false);
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(None);

    // add to the reject list the newly received allocation
    let opouts = party_2.extract_opouts_from_transfer(&asset.asset_id, &txid);
    assert_eq!(opouts.len(), 1);
    write_opouts_to_reject_list(list_name, &[opouts[0].to_string()]);

    // fail to send from the rejected allocation
    let receive_data = party_3.blind_receive();
    let mut recipient_map_2 = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(50),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let result = party_2.send_result(&recipient_map_2);
    assert_matches!(
        result,
        Err(Error::InsufficientAssignments { asset_id: ref t, .. }) if t == &asset.asset_id
    );

    // skip build dag check to see that receiver would refuse
    println!("setting MOCK_SKIP_BUILD_DAG");
    MOCK_SKIP_BUILD_DAG.replace(Some(()));
    let _txid = party_2.send_retry(&recipient_map_2);
    party_3.refresh_all();
    assert!(
        party_3.check_test_transfer_status_recipient(
            &receive_data.recipient_id,
            TransferStatus::Failed
        )
    );

    // send more assets
    let receive_data = party_2.blind_receive();
    let recipient_map_3 = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amt + 1),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let _txid = party_1.send_retry(&recipient_map_3);
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(None);
    mine(false);
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(None);

    // now the previously failed send works since enough allowed allocations
    let receive_data = party_3.blind_receive(); // avoid RecipientIDAlreadyUsed
    recipient_map_2.entry(asset.asset_id).and_modify(|r| {
        r[0].recipient_id = receive_data.recipient_id.clone();
        r[0].public_key = Some(receive_data.public_key.clone());
    });
    let _txid = party_2.send_retry(&recipient_map_2);
    party_3.wait_for_refresh(None);
    party_2.wait_for_refresh(None);
    mine(false);
    party_2.wait_for_refresh(None);
    party_3.wait_for_refresh(None);
}

#[cfg(feature = "electrum")]
fn test_reject_list_scenario_2() {
    let mut party_1 = get_funded_party!();
    let mut party_2 = get_funded_party!();
    let mut party_3 = get_funded_party!();
    let mut party_4 = get_funded_party!();

    let list_name = "reject2.list";

    write_opouts_to_reject_list(list_name, &[]);
    let asset = party_1.issue_asset_ifa(
        Some(&[200]),
        Some(&[50]),
        Some(format!("http://localhost:8140/lists/{list_name}")),
    );

    let receive_data = party_2.blind_receive();
    let recipient_map_1 = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(70),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid = party_1.send_retry(&recipient_map_1);
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(None);
    mine(false);
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(None);

    let receive_data = party_3.blind_receive();
    let amt = 60;
    let recipient_map_2 = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amt),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let _txid = party_2.send_retry(&recipient_map_2);
    party_3.wait_for_refresh(None);
    party_2.wait_for_refresh(None);
    mine(false);
    party_3.wait_for_refresh(None);
    party_2.wait_for_refresh(None);

    // add to the reject list the opout from the first transfer (ancestor of the 2nd)
    let opouts = party_2.extract_opouts_from_transfer(&asset.asset_id, &txid);
    assert_eq!(opouts.len(), 1);
    write_opouts_to_reject_list(list_name, &[opouts[0].to_string()]);

    // fail to send from the allocation with a rejected ancestor
    let receive_data = party_4.blind_receive();
    let mut recipient_map_3 = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(50),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let result = party_3.send_result(&recipient_map_3);
    assert_matches!(
        result,
        Err(Error::InsufficientAssignments { asset_id: ref t, .. }) if t == &asset.asset_id
    );

    // skip build dag check to see that receiver would refuse
    println!("setting MOCK_SKIP_BUILD_DAG");
    MOCK_SKIP_BUILD_DAG.replace(Some(()));
    let _txid = party_3.send_retry(&recipient_map_3);
    party_4.refresh_all();
    assert!(
        party_4.check_test_transfer_status_recipient(
            &receive_data.recipient_id,
            TransferStatus::Failed
        )
    );

    // send more assets
    let receive_data = party_3.blind_receive();
    let recipient_map_4 = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amt + 1),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let _txid = party_1.send_retry(&recipient_map_4);
    party_3.wait_for_refresh(None);
    party_1.wait_for_refresh(None);
    mine(false);
    party_3.wait_for_refresh(None);
    party_1.wait_for_refresh(None);

    // now the previously failed send works since enough allowed allocations
    let receive_data = party_4.blind_receive(); // avoid RecipientIDAlreadyUsed
    recipient_map_3.entry(asset.asset_id).and_modify(|r| {
        r[0].recipient_id = receive_data.recipient_id.clone();
        r[0].public_key = Some(receive_data.public_key.clone());
    });
    let _txid = party_3.send_retry(&recipient_map_3);
    party_4.wait_for_refresh(None);
    party_3.wait_for_refresh(None);
    mine(false);
    party_4.wait_for_refresh(None);
    party_3.wait_for_refresh(None);
}

#[cfg(feature = "electrum")]
fn test_reject_list_scenario_3() {
    let mut party_1 = get_funded_party!();
    let mut party_2 = get_funded_party!();
    let mut party_3 = get_funded_party!();

    let list_name = "reject3.list";

    write_opouts_to_reject_list(list_name, &[]);
    let asset = party_1.issue_asset_ifa(
        Some(&[100]),
        Some(&[50]),
        Some(format!("http://localhost:8140/lists/{list_name}")),
    );

    let receive_data = party_2.blind_receive();
    let amt = 60;
    let recipient_map_1 = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amt),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid = party_1.send_retry(&recipient_map_1);
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(None);
    mine(false);
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(None);

    // add to the reject list the newly received allocation
    // both in rejected and allowed mode
    let opouts = party_2.extract_opouts_from_transfer(&asset.asset_id, &txid);
    assert_eq!(opouts.len(), 1);
    let opout_str = opouts[0].to_string();
    write_opouts_to_reject_list(list_name, &[opout_str.clone(), format!("!{opout_str}")]);

    // send the newly received allocation (succeeds because the opout has been allowed)
    let receive_data = party_3.blind_receive();
    let recipient_map_2 = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(50),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let _txid = party_2.send_retry(&recipient_map_2);
    party_3.wait_for_refresh(None);
    party_2.wait_for_refresh(None);
    mine(false);
    party_2.wait_for_refresh(None);
    party_3.wait_for_refresh(None);
}

#[cfg(feature = "electrum")]
fn test_reject_list_scenario_4() {
    let mut party_1 = get_funded_party!();
    let mut party_2 = get_funded_party!();
    let mut party_3 = get_funded_party!();
    let mut party_4 = get_funded_party!();
    let mut party_5 = get_funded_party!();

    let list_name = "reject4.list";

    write_opouts_to_reject_list(list_name, &[]);
    let asset = party_1.issue_asset_ifa(
        Some(&[100]),
        Some(&[50]),
        Some(format!("http://localhost:8140/lists/{list_name}")),
    );

    let receive_data = party_2.blind_receive();
    let recipient_map_1 = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(80),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid_1 = party_1.send_retry(&recipient_map_1);
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(None);
    mine(false);
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(None);

    let receive_data = party_3.blind_receive();
    let recipient_map_2 = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(70),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid_2 = party_2.send_retry(&recipient_map_2);
    party_3.wait_for_refresh(None);
    party_2.wait_for_refresh(None);
    mine(false);
    party_3.wait_for_refresh(None);
    party_2.wait_for_refresh(None);

    let receive_data = party_4.blind_receive();
    let recipient_map_3 = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(65),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let _txid = party_3.send_retry(&recipient_map_3);
    party_4.wait_for_refresh(None);
    party_3.wait_for_refresh(None);
    mine(false);
    party_4.wait_for_refresh(None);
    party_3.wait_for_refresh(None);

    // add to the reject list the opout from first the first transfer and
    // allow the one from the second transfer (child of the first one)
    let opouts_1 = party_2.extract_opouts_from_transfer(&asset.asset_id, &txid_1);
    assert_eq!(opouts_1.len(), 1);
    let opouts_2 = party_3.extract_opouts_from_transfer(&asset.asset_id, &txid_2);
    assert_eq!(opouts_2.len(), 1);
    write_opouts_to_reject_list(
        list_name,
        &[opouts_1[0].to_string(), format!("!{}", opouts_2[0])],
    );

    // send the newly received allocation (succeeds because the more recent ancestor is allowed)
    let receive_data = party_5.blind_receive();
    let recipient_map_3 = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(50),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let _txid = party_4.send_retry(&recipient_map_3);
    party_5.wait_for_refresh(None);
    party_4.wait_for_refresh(None);
    mine(false);
    party_4.wait_for_refresh(None);
    party_5.wait_for_refresh(None);
}

#[cfg(feature = "electrum")]
fn test_reject_list_scenario_5() {
    let mut party_1 = get_funded_party!();
    let mut party_2 = get_funded_party!();
    let mut party_3 = get_funded_party!();
    let mut party_4 = get_funded_party!();

    let list_name = "reject5.list";

    write_opouts_to_reject_list(list_name, &[]);
    let asset = party_1.issue_asset_ifa(
        Some(&[150]),
        Some(&[100]),
        Some(format!("http://localhost:8140/lists/{list_name}")),
    );

    let receive_data = party_2.blind_receive();
    let recipient_map_1 = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(60),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid = party_1.send_retry(&recipient_map_1);
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(None);
    mine(false);
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(None);

    let receive_data = party_3.blind_receive();
    let recipient_map_2 = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(70),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let _txid = party_1.send_retry(&recipient_map_2);
    party_3.wait_for_refresh(None);
    party_1.wait_for_refresh(None);
    mine(false);
    party_3.wait_for_refresh(None);
    party_1.wait_for_refresh(None);

    // add to the reject list the allocation of the first transfer (sibling of the one we are about
    // to spend)
    let opouts = party_2.extract_opouts_from_transfer(&asset.asset_id, &txid);
    assert_eq!(opouts.len(), 1);
    write_opouts_to_reject_list(list_name, &[opouts[0].to_string()]);

    // send the newly received allocation (succeeds because the rejected allocation is in the DAG
    // but not in the opout ancestry chain)
    let receive_data = party_4.blind_receive();
    let recipient_map_3 = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(40),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let _txid = party_3.send_retry(&recipient_map_3);
    party_4.wait_for_refresh(None);
    party_3.wait_for_refresh(None);
    mine(false);
    party_3.wait_for_refresh(None);
    party_4.wait_for_refresh(None);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn pending_witness_ma1_blind_receive_fail() {
    initialize();

    let amount: u64 = 66;

    // sender wallet
    // recipient wallet
    let mut party = get_funded_party!();
    let mut rcv_wallet = get_test_wallet(true, Some(1)); // MAX_ALLOCATIONS_PER_UTXO = 1
    let rcv_online = rcv_wallet.go_online(test_go_online_options(None)).unwrap();
    let mut rcv_party = party!(rcv_wallet, rcv_online);

    // issue
    let asset = party.issue_asset_nia(None);

    // send
    let receive_data = rcv_party.witness_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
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
    let OperationResult { txid, .. } = party
        .wallet
        .send(
            party.online,
            recipient_map.clone(),
            true, // donation, so TX gets broadcast right away
            FEE_RATE,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            Some(PROXY_ENDPOINT.clone()),
        )
        .unwrap();
    assert!(!txid.is_empty());

    // sync recipient wallet (no refresh) to see the new UTXO but not the new allocation
    rcv_party
        .wallet
        .sync(
            rcv_party.online,
            SyncOptions {
                keychain: SyncKeychain::Colored,
                strategy: SyncStrategy::FastSync,
            },
        )
        .unwrap();

    // make sure the recipient wallet sees 1 colorable UTXO with no RGB allocations
    let unspents = rcv_party.list_unspents(false);
    assert_eq!(unspents.len(), 1);
    assert!(
        unspents
            .iter()
            .all(|u| u.utxo.colorable && u.rgb_allocations.is_empty())
    );

    // try to blind the new UTXO: it should error as it already has the max allocation number
    let result = rcv_party.blind_receive_result();
    assert!(matches!(result, Err(Error::InsufficientAllocationSlots)));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn pending_witness_txo() {
    initialize();

    let amount: u64 = 66;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_empty_party!();

    // issue
    let asset = party.issue_asset_nia(None);

    //
    // normal
    //

    // send
    let _guard = stop_mining();
    let receive_data = rcv_party.witness_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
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
    let txid = party.send_retry(&recipient_map);
    assert!(!txid.is_empty());
    let rcv_transfer = rcv_party.get_test_transfer_recipient(&receive_data.recipient_id);
    let (rcv_transfer_data, _) = rcv_party.get_test_transfer_data(&rcv_transfer);
    assert_eq!(
        rcv_transfer_data.status,
        TransferStatus::WaitingCounterparty
    );

    // check the recipient doesn't see the TXO yet + has one pending witness script
    let rcv_txos = rcv_party.db_txos();
    assert!(!rcv_txos.iter().any(|t| t.txid == txid));
    let rcv_pending_witness_scripts = rcv_party.db_pending_witness_scripts();
    assert_eq!(rcv_pending_witness_scripts.len(), 1);

    // sync recipient wallet
    rcv_party
        .wallet
        .sync(
            rcv_party.online,
            SyncOptions {
                keychain: SyncKeychain::Colored,
                strategy: SyncStrategy::FastSync,
            },
        )
        .unwrap();

    // check the recipient doesn't see the TXO yet + has one pending witness
    let rcv_txos = rcv_party.db_txos();
    assert!(!rcv_txos.iter().any(|t| t.txid == txid));
    let rcv_pending_witness_scripts = rcv_party.db_pending_witness_scripts();
    assert_eq!(rcv_pending_witness_scripts.len(), 1);

    // refresh the recipient to move the transfer to WaitingConfirmations
    rcv_party.refresh_all();
    let rcv_transfer = rcv_party.get_test_transfer_recipient(&receive_data.recipient_id);
    let (rcv_transfer_data, _) = rcv_party.get_test_transfer_data(&rcv_transfer);
    assert_eq!(
        rcv_transfer_data.status,
        TransferStatus::WaitingConfirmations
    );

    // check the recipient now sees the TXO yet as inexistent + pending witness
    let rcv_txos = rcv_party.db_txos();
    let rcv_witness_txos: Vec<database::entities::txo::Model> =
        rcv_txos.into_iter().filter(|t| t.txid == txid).collect();
    assert_eq!(rcv_witness_txos.len(), 1);
    let rcv_txo = rcv_witness_txos.first().unwrap();
    assert!(!rcv_txo.exists);
    assert!(rcv_txo.pending_witness);
    let rcv_outpoint = Outpoint {
        txid,
        vout: rcv_txo.vout,
    };

    // check the recipient still has the pending witness script
    let rcv_pending_witness_scripts = rcv_party.db_pending_witness_scripts();
    assert_eq!(rcv_pending_witness_scripts.len(), 1);

    // refresh the sender to move the transfer to WaitingConfirmations (broadcast)
    party.refresh_all();

    // sync recipient wallet
    rcv_party
        .wallet
        .sync(
            rcv_party.online,
            SyncOptions {
                keychain: SyncKeychain::Colored,
                strategy: SyncStrategy::FastSync,
            },
        )
        .unwrap();

    // check the recipient TXO now exists and is still pending witness
    let rcv_txo = rcv_party.db_txo(&rcv_outpoint).unwrap();
    assert!(rcv_txo.exists);
    assert!(rcv_txo.pending_witness);

    // check the recipient pending witness script has been deleted
    let rcv_pending_witness_scripts = rcv_party.db_pending_witness_scripts();
    assert!(rcv_pending_witness_scripts.is_empty());

    // mine + refresh the recipient to move the transfer to Settled
    drop(_guard);
    mine(false);
    rcv_party.refresh_all();
    party.refresh_all(); // so that change is spendable
    let rcv_transfer = rcv_party.get_test_transfer_recipient(&receive_data.recipient_id);
    let (rcv_transfer_data, _) = rcv_party.get_test_transfer_data(&rcv_transfer);
    assert_eq!(rcv_transfer_data.status, TransferStatus::Settled);

    // check the recipient TXO still exists and is no more pending witness
    let rcv_txo = rcv_party.db_txo(&rcv_outpoint).unwrap();
    assert!(rcv_txo.exists);
    assert!(!rcv_txo.pending_witness);

    //
    // donation
    //

    // new recipient wallet
    let mut rcv_party = get_empty_party!();

    // send (donation)
    let _guard = stop_mining();
    let receive_data = rcv_party.witness_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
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
    let OperationResult { txid, .. } = party
        .wallet
        .send(
            party.online,
            recipient_map.clone(),
            true,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            Some(PROXY_ENDPOINT.clone()),
        )
        .unwrap();
    assert!(!txid.is_empty());
    let rcv_transfer = rcv_party.get_test_transfer_recipient(&receive_data.recipient_id);
    let (rcv_transfer_data, _) = rcv_party.get_test_transfer_data(&rcv_transfer);
    assert_eq!(
        rcv_transfer_data.status,
        TransferStatus::WaitingCounterparty
    );

    // check the recipient doesn't see the TXO yet + has one pending witness script
    let rcv_txos = rcv_party.db_txos();
    assert!(!rcv_txos.iter().any(|t| t.txid == txid));
    let rcv_pending_witness_scripts = rcv_party.db_pending_witness_scripts();
    assert_eq!(rcv_pending_witness_scripts.len(), 1);

    // sync recipient wallet
    rcv_party
        .wallet
        .sync(
            rcv_party.online,
            SyncOptions {
                keychain: SyncKeychain::Colored,
                strategy: SyncStrategy::FastSync,
            },
        )
        .unwrap();

    // check the recipient now sees the TXO, as existent + pending witness
    let rcv_txos = rcv_party.db_txos();
    let rcv_witness_txos: Vec<_> = rcv_txos.into_iter().filter(|t| t.txid == txid).collect();
    assert_eq!(rcv_witness_txos.len(), 1);
    let rcv_txo = rcv_witness_txos.first().unwrap();
    assert!(rcv_txo.exists);
    assert!(rcv_txo.pending_witness);
    let rcv_outpoint = Outpoint {
        txid,
        vout: rcv_txo.vout,
    };

    // check pending witness script has been deleted
    let rcv_pending_witness_scripts = rcv_party.db_pending_witness_scripts();
    assert!(rcv_pending_witness_scripts.is_empty());

    // refresh to move the transfer to WaitingConfirmations
    rcv_party.refresh_all();
    let rcv_transfer = rcv_party.get_test_transfer_recipient(&receive_data.recipient_id);
    let (rcv_transfer_data, _) = rcv_party.get_test_transfer_data(&rcv_transfer);
    assert_eq!(
        rcv_transfer_data.status,
        TransferStatus::WaitingConfirmations
    );

    // check the TXO is still existent + pending witness
    let rcv_txo = rcv_party.db_txo(&rcv_outpoint).unwrap();
    assert!(rcv_txo.exists);
    assert!(rcv_txo.pending_witness);

    // refresh + mine to move the transfer to Settled
    party.refresh_all();
    drop(_guard);
    mine(false);
    rcv_party.refresh_all();
    let rcv_transfer = rcv_party.get_test_transfer_recipient(&receive_data.recipient_id);
    let (rcv_transfer_data, _) = rcv_party.get_test_transfer_data(&rcv_transfer);
    assert_eq!(rcv_transfer_data.status, TransferStatus::Settled);

    // check the TXO is still existent but not pending witness anymore
    let rcv_txo = rcv_party.db_txo(&rcv_outpoint).unwrap();
    assert!(rcv_txo.exists);
    assert!(!rcv_txo.pending_witness);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn blinded_change_failed_xfer() {
    initialize();

    let amount: u64 = 66;

    // wallets
    let mut party_1 = get_funded_noutxo_party!();
    let mut party_2 = get_funded_party!();

    // create 2 small UTXOs on wallet 1: 1 for issuance, 1 for change
    party_1.create_utxos(true, Some(2), Some(487), FEE_RATE, None);

    // issue
    let asset = party_1.issue_asset_nia(None);

    // send 1: 1 > 2 (no broadcast, fail instead)
    party_1.show_unspent_colorings("wallet 1: pre send 1");
    println!(
        "balance 1: {:?}",
        party_1.get_asset_balance(&asset.asset_id)
    );
    let receive_data = party_2
        .wallet
        .blind_receive(
            Some(party_2.online),
            None,
            Assignment::Any,
            ReceiveAmountPolicy::Whatever,
            default_rcv_expiration(), // v1.0: keep the proxy reservation valid for the send; the recipient is failed via its explicit batch idx (is_fallible, no expiry needed)
            TRANSPORT_ENDPOINTS.clone(),
            MIN_CONFIRMATIONS,
            None,
            None,
        )
        .unwrap();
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
    // fail transfer on recipient side
    std::thread::sleep(Duration::from_secs(2));
    // send
    assert!(party_2.fail_transfers(Some(1), false, false).unwrap());
    let txid = party_1.send_retry(&recipient_map);
    assert!(!txid.is_empty());
    // fail transfer on sender side
    assert!(party_1.fail_transfers(Some(2), false, false).unwrap());

    // send 2: 1 > 2 (complete)
    party_1.show_unspent_colorings("wallet 1: pre send 2");
    println!(
        "balance 1: {:?}",
        party_1.get_asset_balance(&asset.asset_id)
    );
    let receive_data = party_2.blind_receive();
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
    let txid = party_1.send_retry(&recipient_map);
    assert!(!txid.is_empty());
    // settle
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(None);
    mine(false);
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(None);

    // create another small UTXO on wallet 1 for blinded change
    party_1.create_utxos(false, Some(1), Some(487), FEE_RATE, None);

    // send 3: 1 > 2 (spend the change)
    party_1.show_unspent_colorings("wallet 1: pre send 3");
    println!(
        "balance 1: {:?}",
        party_1.get_asset_balance(&asset.asset_id)
    );
    let receive_data = party_2.blind_receive();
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
    let txid = party_1.send_retry(&recipient_map);
    assert!(!txid.is_empty());
    // settle
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(None);
    mine(false);
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(None);

    // send 4: 2 > 1 (spend the received allocation)
    party_2.show_unspent_colorings("wallet 2: pre send 4");
    println!(
        "balance 2: {:?}",
        party_2.get_asset_balance(&asset.asset_id)
    );
    let receive_data = party_1.blind_receive();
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
    let txid = party_2.send_retry(&recipient_map);
    assert!(!txid.is_empty());
    // settle
    party_1.wait_for_refresh(None);
    party_2.wait_for_refresh(None);
    mine(false);
    party_1.wait_for_refresh(None);
    party_2.wait_for_refresh(None);

    party_1.show_unspent_colorings("wallet 1: final");
    println!(
        "balance 1: {:?}",
        party_1.get_asset_balance(&asset.asset_id)
    );
    party_2.show_unspent_colorings("wallet 2: final");
    println!(
        "balance 2: {:?}",
        party_2.get_asset_balance(&asset.asset_id)
    );
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn blinded_change_send_begin_only() {
    initialize();

    let amount: u64 = 66;

    // wallets
    let mut party_1 = get_funded_noutxo_party!();
    let mut party_2 = get_funded_party!();

    // create 2 small UTXOs on wallet 1: 1 for issuance, 1 for change
    party_1.create_utxos(true, Some(2), Some(487), FEE_RATE, None);

    // issue
    let asset = party_1.issue_asset_nia(None);

    // send 1: 1 > 2 (send_begin only)
    party_1.show_unspent_colorings("wallet 1: pre send 1");
    println!(
        "balance 1: {:?}",
        party_1.get_asset_balance(&asset.asset_id)
    );
    let receive_data = party_2
        .wallet
        .blind_receive(
            Some(party_2.online),
            None,
            Assignment::Any,
            ReceiveAmountPolicy::Whatever,
            default_rcv_expiration(), // v1.0: keep the proxy reservation valid for the send; the recipient is failed via its explicit batch idx (is_fallible, no expiry needed)
            TRANSPORT_ENDPOINTS.clone(),
            MIN_CONFIRMATIONS,
            None,
            None,
        )
        .unwrap();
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
    // fail transfer on recipient side
    std::thread::sleep(Duration::from_secs(2));
    // send (send_begin only)
    assert!(party_2.fail_transfers(Some(1), false, false).unwrap());
    let result = party_1.send_begin_result(&recipient_map).unwrap();
    assert!(!result.psbt.is_empty());
    // fail the initiated transfer to free up UTXOs for the next send
    assert!(
        party_1
            .fail_transfers(result.batch_transfer_idx, false, false)
            .unwrap()
    );

    // send 2: 1 > 2 (complete)
    party_1.show_unspent_colorings("wallet 1: pre send 2");
    println!(
        "balance 1: {:?}",
        party_1.get_asset_balance(&asset.asset_id)
    );
    let receive_data = party_2.blind_receive();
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
    // send
    let txid = party_1.send_retry(&recipient_map);
    assert!(!txid.is_empty());
    // settle
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(None);
    mine(false);
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(None);

    // create another small UTXO on wallet 1 for blinded change
    party_1.create_utxos(false, Some(1), Some(487), FEE_RATE, None);

    // send 3: 1 > 2 (spend the change)
    party_1.show_unspent_colorings("wallet 1: pre send 3");
    println!(
        "balance 1: {:?}",
        party_1.get_asset_balance(&asset.asset_id)
    );
    let receive_data = party_2.blind_receive();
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
    let txid = party_1.send_retry(&recipient_map);
    assert!(!txid.is_empty());
    // settle
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(None);
    mine(false);
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(None);

    // send 4: 2 > 1 (spend the received allocation)
    party_2.show_unspent_colorings("wallet 2: pre send 4");
    println!(
        "balance 2: {:?}",
        party_2.get_asset_balance(&asset.asset_id)
    );
    let receive_data = party_1.blind_receive();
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
    let txid = party_2.send_retry(&recipient_map);
    assert!(!txid.is_empty());
    // settle
    party_1.wait_for_refresh(None);
    party_2.wait_for_refresh(None);
    mine(false);
    party_1.wait_for_refresh(None);
    party_2.wait_for_refresh(None);

    party_1.show_unspent_colorings("wallet 1: final");
    println!(
        "balance 1: {:?}",
        party_1.get_asset_balance(&asset.asset_id)
    );
    party_2.show_unspent_colorings("wallet 2: final");
    println!(
        "balance 2: {:?}",
        party_2.get_asset_balance(&asset.asset_id)
    );
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn donation_recipient_nack() {
    initialize();

    let amount: u64 = 10;

    // wallets
    let mut party_1 = get_funded_party!();
    let mut party_2 = get_funded_party!();

    // issue
    let asset = party_1.issue_asset_nia(None);

    // send 1: 1 > 2 (donation, fail from recipient side)
    party_1.show_unspent_colorings("wallet 1: pre send 1");
    println!(
        "balance 1: {:?}",
        party_1.get_asset_balance(&asset.asset_id)
    );
    let receive_data = party_2
        .wallet
        .blind_receive(
            Some(party_2.online),
            None,
            Assignment::Any,
            ReceiveAmountPolicy::Whatever,
            default_rcv_expiration(), // v1.0: keep the proxy reservation valid for the send; the recipient is failed via its explicit batch idx (is_fallible, no expiry needed)
            TRANSPORT_ENDPOINTS.clone(),
            MIN_CONFIRMATIONS,
            None,
            None,
        )
        .unwrap();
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
    // fail transfer on recipient side
    std::thread::sleep(Duration::from_secs(2));
    // send
    assert!(party_2.fail_transfers(Some(1), false, false).unwrap());
    let txid = party_1
        .wallet
        .send(
            party_1.online,
            recipient_map,
            true,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            Some(PROXY_ENDPOINT.clone()),
        )
        .unwrap()
        .txid;
    assert!(!txid.is_empty());
    // a donation broadcasts immediately and has no sender-proxy ACK machinery, so a recipient NACK
    // cannot stop it
    assert!(party_1.check_test_transfer_status_sender(&txid, TransferStatus::WaitingConfirmations));
    // settle on sender side
    mine(false);
    party_1.wait_for_transfer_status_sender(None, &txid, TransferStatus::Settled);
    assert!(
        party_2.check_test_transfer_status_recipient(
            &receive_data.recipient_id,
            TransferStatus::Failed
        )
    );

    // send 2: 1 > 2 (spend change)
    party_1.show_unspent_colorings("wallet 1: pre send 2");
    println!(
        "balance 1: {:?}",
        party_1.get_asset_balance(&asset.asset_id)
    );
    let receive_data = party_2.blind_receive();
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
    let txid = party_1.send_retry(&recipient_map);
    assert!(!txid.is_empty());
    // settle
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(None);
    mine(false);
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(None);

    // send 3: 2 > 1 (spend received allocation)
    party_2.show_unspent_colorings("wallet 2: pre send 3");
    println!(
        "balance 2: {:?}",
        party_2.get_asset_balance(&asset.asset_id)
    );
    let receive_data = party_1.blind_receive();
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
    let txid = party_2.send_retry(&recipient_map);
    assert!(!txid.is_empty());
    // settle
    party_1.wait_for_refresh(None);
    party_2.wait_for_refresh(None);
    mine(false);
    party_1.wait_for_refresh(None);
    party_2.wait_for_refresh(None);

    party_1.show_unspent_colorings("wallet 1: final");
    println!(
        "balance 1: {:?}",
        party_1.get_asset_balance(&asset.asset_id)
    );
    party_2.show_unspent_colorings("wallet 2: final");
    println!(
        "balance 2: {:?}",
        party_2.get_asset_balance(&asset.asset_id)
    );
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn send_end_without_send_begin() {
    initialize();

    let amount: u64 = 10;

    // wallets
    let mut party_1 = get_funded_party!();
    let mut party_2 = get_funded_party!();

    // issue
    let asset = party_1.issue_asset_nia(None);

    // send begin on wallet 1 to create PSBT
    let receive_data = party_1.blind_receive();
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
    let unsigned_psbt = party_1.send_begin_result(&recipient_map).unwrap();

    let signed_psbt = party_1.wallet.sign_psbt(unsigned_psbt.psbt, None).unwrap();
    let psbt_txid = Psbt::from_str(&signed_psbt)
        .unwrap()
        .extract_tx()
        .unwrap()
        .compute_txid()
        .to_string();
    let result = party_2.wallet.send_end(party_2.online, signed_psbt);
    assert_matches!(result, Err(Error::UnknownTransfer { txid }) if txid == psbt_txid);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn allocations() {
    fn get_coloring_map(
        party: &SinglesigParty,
        unspents: &[Unspent],
    ) -> HashMap<DbTxo, Vec<DbColoring>> {
        let mut coloring_map: HashMap<DbTxo, Vec<DbColoring>> = HashMap::new();
        let db_txos = party.db_txos();
        let db_colorings = party.db_colorings();
        for u in unspents {
            let outpoint = &u.utxo.outpoint;
            let db_txo = db_txos
                .iter()
                .find(|t| t.txid == outpoint.txid && t.vout == outpoint.vout)
                .unwrap();
            let txo_colorings: Vec<&DbColoring> = db_colorings
                .iter()
                .filter(|c| c.txo_idx == db_txo.idx)
                .collect();
            coloring_map.insert(db_txo.clone(), txo_colorings.into_iter().cloned().collect());
        }
        coloring_map
    }

    fn check_allocations(
        party: &SinglesigParty,
        unspents_colorable: &[Unspent],
        amounts_user: &[u64],
        amounts_auto: &[u64],
        pending_xfer: bool,
    ) {
        let coloring_map = get_coloring_map(party, unspents_colorable);
        let db_asset_transfers = party.db_asset_transfers();
        let assignments_auto: Vec<_> = amounts_auto
            .iter()
            .map(|a| Assignment::Fungible(*a))
            .collect();
        // check input colorings
        let input_colorings: Vec<_> = coloring_map
            .values()
            .flatten()
            .filter(|c| c.r#type == ColoringType::Input)
            .collect();
        if pending_xfer {
            let assignments_user: Vec<_> = amounts_user
                .iter()
                .map(|a| Assignment::Fungible(*a))
                .collect();
            let assignments_all: Vec<_> = assignments_user
                .iter()
                .chain(assignments_auto.iter())
                .collect();
            assert_eq!(input_colorings.len(), assignments_all.len());
            for ass in assignments_all {
                input_colorings
                    .iter()
                    .find(|c| &c.assignment == ass)
                    .unwrap();
            }
            assert!(
                input_colorings
                    .iter()
                    .filter(|c| assignments_user.contains(&c.assignment))
                    .all(|c| db_asset_transfers
                        .iter()
                        .find(|a| a.idx == c.asset_transfer_idx)
                        .unwrap()
                        .user_driven)
            );
            assert!(
                input_colorings
                    .iter()
                    .filter(|c| assignments_auto.contains(&c.assignment))
                    .all(|c| !db_asset_transfers
                        .iter()
                        .find(|a| a.idx == c.asset_transfer_idx)
                        .unwrap()
                        .user_driven)
            );
        } else {
            assert_eq!(input_colorings.len(), 0);
        }
        // check change colorings
        let change_colorings: Vec<_> = coloring_map
            .values()
            .flatten()
            .filter(|c| c.r#type == ColoringType::Change)
            .collect();
        assert_eq!(change_colorings.len(), amounts_auto.len());
        for ass in &assignments_auto {
            change_colorings
                .iter()
                .find(|c| &c.assignment == ass)
                .unwrap();
        }
        assert!(
            change_colorings
                .iter()
                .filter(|c| assignments_auto.contains(&c.assignment))
                .all(|c| !db_asset_transfers
                    .iter()
                    .find(|a| a.idx == c.asset_transfer_idx)
                    .unwrap()
                    .user_driven)
        );
    }

    fn check_unspents(
        unspents_colorable: &[Unspent],
        amounts_user: &[u64],
        amounts_auto: &[u64],
        pending_xfer: bool,
    ) {
        let assignments_auto: Vec<_> = amounts_auto
            .iter()
            .map(|a| Assignment::Fungible(*a))
            .collect();
        // check input
        let inputs: Vec<_> = unspents_colorable
            .iter()
            .filter(|u| u.rgb_allocations.iter().all(|a| a.settled))
            .collect();
        if pending_xfer {
            assert_eq!(unspents_colorable.len(), 2);
            assert_eq!(inputs.len(), 1);
            let assignments_user: Vec<_> = amounts_user
                .iter()
                .map(|a| Assignment::Fungible(*a))
                .collect();
            let assignments_all: Vec<_> = assignments_user
                .iter()
                .chain(assignments_auto.iter())
                .collect();
            let assignments_input: Vec<_> = inputs[0]
                .rgb_allocations
                .iter()
                .map(|a| &a.assignment)
                .collect();
            assert_eq!(assignments_input.len(), assignments_all.len());
            for ass in assignments_all {
                assert!(assignments_input.contains(&ass));
            }
        } else {
            assert_eq!(unspents_colorable.len(), 1);
        }
        // check change
        let changes: Vec<_> = if pending_xfer {
            unspents_colorable
                .iter()
                .filter(|u| u.rgb_allocations.iter().any(|a| !a.settled))
                .collect()
        } else {
            unspents_colorable
                .iter()
                .filter(|u| u.rgb_allocations.iter().any(|a| a.settled))
                .collect()
        };
        assert_eq!(changes.len(), 1);
        let assignments_change: Vec<_> = changes[0]
            .rgb_allocations
            .iter()
            .map(|a| &a.assignment)
            .collect();
        assert_eq!(assignments_change.len(), assignments_auto.len());
        for ass in assignments_auto {
            assert!(assignments_change.contains(&&ass));
        }
    }

    initialize();

    let amount_1: u64 = 10;
    let amount_2: u64 = 20;
    let amount_3: u64 = 30;
    let amount_4: u64 = 40;
    let amount_5: u64 = 50;
    let amount_6: u64 = 60;
    let amounts_user = [amount_1, amount_2];
    let amounts_auto = [amount_3, amount_4, amount_5, amount_6];

    // wallets
    // - wallet 1 (standard)
    // - wallet 2 (1 UTXO, 6 max allocations per UTXO)
    // issue (allocations all on the same UTXO)
    let mut party_1 = get_funded_party!();
    let mut party_2 = offline_party!(get_test_wallet(true, Some(6))); // MAX_ALLOCATIONS_PER_UTXO = 6
    let online_2 = party_2.go_online(true, None);
    let mut party_2 = party!(party_2.wallet, online_2);
    fund_wallet(party_2.get_address());
    party_2.create_utxos(true, Some(1), None, FEE_RATE, None);

    let asset_1 = party_1.issue_asset_nia(None);
    let asset_2 = party_1.issue_asset_cfa(None, None);
    party_1.show_unspent_colorings("wallet 1 after issuance");

    // send to wallet 2, creating 6 allocations (4x asset 1, 2x asset 2) on the same UTXO
    let receive_data_1 = party_2.blind_receive();
    let receive_data_2 = party_2.blind_receive();
    let receive_data_3 = party_2.blind_receive();
    let receive_data_4 = party_2.blind_receive();
    let receive_data_5 = party_2.blind_receive();
    let receive_data_6 = party_2.blind_receive();
    let recipient_map = HashMap::from([
        (
            asset_1.asset_id.clone(),
            vec![
                Recipient {
                    assignment: Assignment::Fungible(amount_1),
                    recipient_id: receive_data_1.recipient_id.clone(),
                    public_key: Some(receive_data_1.public_key.clone()),
                    expiration_timestamp: Some(receive_data_1.expiration_timestamp),
                    encryption: Encryption::Optional,
                    witness_data: None,
                    transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
                },
                Recipient {
                    assignment: Assignment::Fungible(amount_2),
                    recipient_id: receive_data_2.recipient_id.clone(),
                    public_key: Some(receive_data_2.public_key.clone()),
                    expiration_timestamp: Some(receive_data_2.expiration_timestamp),
                    encryption: Encryption::Optional,
                    witness_data: None,
                    transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
                },
                Recipient {
                    assignment: Assignment::Fungible(amount_3),
                    recipient_id: receive_data_3.recipient_id.clone(),
                    public_key: Some(receive_data_3.public_key.clone()),
                    expiration_timestamp: Some(receive_data_3.expiration_timestamp),
                    encryption: Encryption::Optional,
                    witness_data: None,
                    transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
                },
                Recipient {
                    assignment: Assignment::Fungible(amount_4),
                    recipient_id: receive_data_4.recipient_id.clone(),
                    public_key: Some(receive_data_4.public_key.clone()),
                    expiration_timestamp: Some(receive_data_4.expiration_timestamp),
                    encryption: Encryption::Optional,
                    witness_data: None,
                    transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
                },
            ],
        ),
        (
            asset_2.asset_id.clone(),
            vec![
                Recipient {
                    assignment: Assignment::Fungible(amount_5),
                    recipient_id: receive_data_5.recipient_id.clone(),
                    public_key: Some(receive_data_5.public_key.clone()),
                    expiration_timestamp: Some(receive_data_5.expiration_timestamp),
                    encryption: Encryption::Optional,
                    witness_data: None,
                    transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
                },
                Recipient {
                    assignment: Assignment::Fungible(amount_6),
                    recipient_id: receive_data_6.recipient_id.clone(),
                    public_key: Some(receive_data_6.public_key.clone()),
                    expiration_timestamp: Some(receive_data_6.expiration_timestamp),
                    encryption: Encryption::Optional,
                    witness_data: None,
                    transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
                },
            ],
        ),
    ]);
    let txid = party_1.send_retry(&recipient_map);
    assert!(!txid.is_empty());
    // settle transfers
    party_2.refresh_all();
    party_1.refresh_all();
    mine(false);
    party_2.refresh_all();
    party_1.refresh_all();
    party_1.show_unspent_colorings("wallet 1 after setup send");
    party_2.show_unspent_colorings("wallet 2 after setup send");
    // check received allocation colorings
    let unspents_colorable = party_2.get_colorable_unspents_with_sync(false);
    let amounts_all = amounts_user
        .iter()
        .chain(amounts_auto.iter())
        .copied()
        .collect::<Vec<u64>>();
    check_allocations(&party_2, &unspents_colorable, &amounts_all, &[], false);

    // send the 2 smallest allocations from wallet 2
    let _guard = stop_mining();
    let receive_data = party_1.blind_receive();
    let recipient_map = HashMap::from([(
        asset_1.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount_1 + amount_2),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid = party_2.send_retry(&recipient_map);
    assert!(!txid.is_empty());
    // check allocation colorings
    // - main transition allocations have input colorings, user driven
    // - extra transition allocations have input + change colorings, not user driven
    party_2.show_unspent_colorings("wallet 2 after send (WaitingCounterparty)");
    party_1.show_unspent_colorings("wallet 1 after send (WaitingCounterparty)");
    let unspents_colorable = party_2.get_colorable_unspents_with_sync(false);
    print_unspents(
        &unspents_colorable,
        "wallet 2 unspents after send (WaitingCounterparty)",
    );
    check_allocations(
        &party_2,
        &unspents_colorable,
        &amounts_user,
        &amounts_auto,
        true,
    );
    // check unspent allocations (settled inputs, pending changes)
    check_unspents(&unspents_colorable, &amounts_user, &amounts_auto, true);

    // progress transfer to WaitingConfirmations
    party_1.refresh_all();
    party_2.refresh_all();
    // check allocation colorings (same as in WaitingCounterparty)
    party_2.show_unspent_colorings("wallet 2 after send (WaitingConfirmations)");
    party_1.show_unspent_colorings("wallet 1 after send (WaitingConfirmations)");
    let unspents_colorable = party_2.get_colorable_unspents_with_sync(false);
    print_unspents(
        &unspents_colorable,
        "wallet 2 unspents after send (WaitingConfirmations)",
    );
    check_allocations(
        &party_2,
        &unspents_colorable,
        &amounts_user,
        &amounts_auto,
        true,
    );
    // check unspent allocations (same as in WaitingCounterparty)
    check_unspents(&unspents_colorable, &amounts_user, &amounts_auto, true);

    // settle transfer
    drop(_guard);
    mine(false);
    party_1.refresh_all();
    party_2.refresh_all();
    // check allocation colorings (no input colorings, same change colorings)
    party_2.show_unspent_colorings("wallet 2 after send (Settled)");
    party_1.show_unspent_colorings("wallet 1 after send (Settled)");
    let unspents_colorable = party_2.get_colorable_unspents_with_sync(false);
    print_unspents(
        &unspents_colorable,
        "wallet 2 unspents after send (Settled)",
    );
    check_allocations(
        &party_2,
        &unspents_colorable,
        &amounts_user,
        &amounts_auto,
        false,
    );
    // check unspent allocations
    check_unspents(&unspents_colorable, &amounts_user, &amounts_auto, false);

    // send half of the smallest remaining allocation from wallet 2
    let receive_data = party_1.blind_receive();
    let recipient_map = HashMap::from([(
        asset_1.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount_3 / 2),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid = party_2.send_retry(&recipient_map);
    assert!(!txid.is_empty());
    // check allocation colorings
    // - main transition allocations have input colorings, user driven
    // - extra transition allocations have input + change colorings, not user driven
    party_2.show_unspent_colorings("wallet 2 after 2nd send (WaitingCounterparty)");
    party_1.show_unspent_colorings("wallet 1 after 2nd send (WaitingCounterparty)");
    let amounts_input = [amount_3, amount_4, amount_5, amount_6];
    let amounts_change = [amount_3 / 2, amount_4, amount_5, amount_6];
    let unspents_colorable = party_2.get_colorable_unspents_with_sync(false);
    print_unspents(
        &unspents_colorable,
        "wallet 2 unspents after 2nd send (WaitingCounterparty)",
    );
    let coloring_map = get_coloring_map(&party_2, &unspents_colorable);
    let db_batch_transfers = party_2.db_batch_transfers();
    let db_asset_transfers = party_2.db_asset_transfers();
    // check input colorings
    let input_colorings: Vec<_> = coloring_map
        .values()
        .flatten()
        .filter(|c| c.r#type == ColoringType::Input)
        .collect();
    // - 4 colorings
    assert_eq!(input_colorings.len(), 4);
    for amt in amounts_input {
        input_colorings
            .iter()
            .find(|c| c.assignment == Assignment::Fungible(amt))
            .unwrap();
    }
    // - input for the main transition is user driven
    assert!(
        input_colorings
            .iter()
            .filter(|c| c.assignment == Assignment::Fungible(amount_3))
            .all(|c| db_asset_transfers
                .iter()
                .find(|a| a.idx == c.asset_transfer_idx)
                .unwrap()
                .user_driven)
    );
    // - other inputs are not user driven
    for amt in amounts_change {
        assert!(
            input_colorings
                .iter()
                .filter(|c| c.assignment == Assignment::Fungible(amt))
                .all(|c| !db_asset_transfers
                    .iter()
                    .find(|a| a.idx == c.asset_transfer_idx)
                    .unwrap()
                    .user_driven)
        );
    }
    // check change colorings
    let change_colorings: Vec<_> = coloring_map
        .values()
        .flatten()
        .filter(|c| c.r#type == ColoringType::Change)
        .filter(|c| {
            db_batch_transfers
                .iter()
                .find(|b| {
                    b.idx
                        == db_asset_transfers
                            .iter()
                            .find(|a| a.idx == c.asset_transfer_idx)
                            .unwrap()
                            .batch_transfer_idx
                })
                .unwrap()
                .waiting()
        })
        .collect();
    // - 4 pending ones
    assert_eq!(change_colorings.len(), 4);
    for amt in amounts_change {
        change_colorings
            .iter()
            .find(|c| c.assignment == Assignment::Fungible(amt))
            .unwrap();
    }
    // - change from the main transition is user driven
    assert!(
        change_colorings
            .iter()
            .filter(|c| c.assignment == Assignment::Fungible(amount_3 / 2))
            .all(|c| db_asset_transfers
                .iter()
                .find(|a| a.idx == c.asset_transfer_idx)
                .unwrap()
                .user_driven)
    );
    // - other changes are not user driven
    for amt in [amount_4, amount_5, amount_6] {
        assert!(
            change_colorings
                .iter()
                .filter(|c| c.assignment == Assignment::Fungible(amt))
                .all(|c| !db_asset_transfers
                    .iter()
                    .find(|a| a.idx == c.asset_transfer_idx)
                    .unwrap()
                    .user_driven)
        );
    }
}

// End-to-end RGB on P2WPKH: fund + create_utxos + issue NIA + receive + send.
// Exercises the OpretFirst commitment on a non-taproot output with both
// blinded and witness recipients.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn p2wpkh_send_receive_nia() {
    initialize();

    let amount_blind: u64 = 40;
    let amount_witness: u64 = 26;
    let total = amount_blind + amount_witness;

    let mut party = get_funded_party_p2wpkh();
    let mut rcv_party = get_funded_party_p2wpkh();

    let asset = party.issue_asset_nia(None);

    // two recipients on the P2WPKH receiver: one blinded, one witness
    let receive_blind = rcv_party.blind_receive();
    let receive_witness = rcv_party.witness_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![
            Recipient {
                assignment: Assignment::Fungible(amount_blind),
                recipient_id: receive_blind.recipient_id.clone(),
                public_key: Some(receive_blind.public_key.clone()),
                expiration_timestamp: Some(receive_blind.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            },
            Recipient {
                assignment: Assignment::Fungible(amount_witness),
                recipient_id: receive_witness.recipient_id.clone(),
                public_key: Some(receive_witness.public_key.clone()),
                expiration_timestamp: Some(receive_witness.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: Some(WitnessData {
                    amount_sat: 1000,
                    blinding: None,
                }),
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            },
        ],
    )]);
    let txid = party.send_retry(&recipient_map);
    assert!(!txid.is_empty());

    // drive transfers from WaitingCounterparty to Settled
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    mine(false);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));

    // settled balance on both sides
    let balance_sender = party.get_asset_balance(&asset.asset_id);
    assert_eq!(balance_sender.settled, AMOUNT - total);
    let balance_receiver = rcv_party.get_asset_balance(&asset.asset_id);
    assert_eq!(balance_receiver.settled, total);
}

// Cross-type RGB transfer (P2TR → P2WPKH) with a full send-back roundtrip.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn cross_type_p2tr_to_p2wpkh() {
    initialize();

    let amount: u64 = 66;
    let amount_back: u64 = 10;

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party_p2wpkh();

    let asset = party.issue_asset_nia(None);

    // P2TR → P2WPKH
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

    // drive transfers from WaitingCounterparty to Settled
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    mine(false);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));

    let balance_sender = party.get_asset_balance(&asset.asset_id);
    assert_eq!(balance_sender.settled, AMOUNT - amount);
    let balance_receiver = rcv_party.get_asset_balance(&asset.asset_id);
    assert_eq!(balance_receiver.settled, amount);

    // P2WPKH → P2TR (send some back to complete the roundtrip)
    let receive_back = party.blind_receive();
    let recipient_map_back = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount_back),
            recipient_id: receive_back.recipient_id.clone(),
            public_key: Some(receive_back.public_key.clone()),
            expiration_timestamp: Some(receive_back.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid_back = rcv_party.send_retry(&recipient_map_back);
    assert!(!txid_back.is_empty());

    party.wait_for_refresh(None);
    rcv_party.wait_for_refresh(None);
    mine(false);
    party.wait_for_refresh(None);
    rcv_party.wait_for_refresh(None);

    let balance_sender = party.get_asset_balance(&asset.asset_id);
    assert_eq!(balance_sender.settled, AMOUNT - amount + amount_back);
    let balance_receiver = rcv_party.get_asset_balance(&asset.asset_id);
    assert_eq!(balance_receiver.settled, amount - amount_back);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn unsafe_history_waits_for_safe_height() {
    initialize();

    let amount_1: u64 = 66;
    let amount_2: u64 = 33;

    // wallets
    let mut party_1 = get_funded_party!();
    let mut party_2 = get_funded_party!();

    // issue
    let asset = party_1.issue_asset_nia(None);

    // 1st transfer: wallet 1 > wallet 2
    let receive_data_1 = party_2.blind_receive();
    let recipient_map_1 = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount_1),
            recipient_id: receive_data_1.recipient_id.clone(),
            public_key: Some(receive_data_1.public_key.clone()),
            expiration_timestamp: Some(receive_data_1.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid_1 = party_1.send_retry(&recipient_map_1);
    assert!(!txid_1.is_empty());
    let _guard = stop_mining_when_alone();
    party_2.wait_for_refresh(None);
    party_1.wait_for_refresh(Some(&asset.asset_id));
    force_mine_no_resume_when_alone(false);
    party_2.wait_for_transfer_status_recipient(
        None,
        &receive_data_1.recipient_id,
        TransferStatus::Settled,
    );
    party_1.wait_for_transfer_status_sender(
        Some(&asset.asset_id),
        &txid_1,
        TransferStatus::Settled,
    );

    // 2nd transfer: wallet 1 > wallet 2 with min_confirmations = 2, out-of-band exchange
    // txid_1 has only one confirmation, so transfer parks in WaitingSafeHeight
    let receive_data_2 = party_2
        .wallet
        .blind_receive(
            Some(party_2.online),
            None,
            Assignment::Any,
            ReceiveAmountPolicy::Whatever,
            (now().unix_timestamp() + DURATION_RCV_TRANSFER as i64) as u64,
            vec![],
            2,
            None,
            None,
        )
        .unwrap();
    let recipient_map_2 = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount_2),
            recipient_id: receive_data_2.recipient_id.clone(),
            public_key: Some(receive_data_2.public_key.clone()),
            expiration_timestamp: Some(receive_data_2.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: vec![],
        }],
    )]);
    let txid_2 = party_1.send_retry(&recipient_map_2);
    assert!(!txid_2.is_empty());

    // consignment delivered out-of-band; transfer parks in WaitingSafeHeight because it contains
    // unsafe history
    let consignment_path = party_1
        .wallet
        .get_send_consignment_path(&asset.asset_id, &txid_2)
        .to_string_lossy()
        .to_string();
    let refreshed = party_2
        .wallet
        .provide_out_of_band_consignment(party_2.online, consignment_path, vec![])
        .unwrap();
    assert_eq!(
        refreshed
            .get(&receive_data_2.batch_transfer_idx)
            .unwrap()
            .updated_status,
        Some(TransferStatus::WaitingSafeHeight)
    );
    assert!(party_2.check_test_transfer_status_recipient(
        &receive_data_2.recipient_id,
        TransferStatus::WaitingSafeHeight
    ));

    // mine another block so txid_1 reaches 2 confirmations, making the history safe: on refresh
    // wait_safe_height moves the transfer to WaitingBroadcast. Being an out-of-band exchange, no
    // ACK is posted: communicating it is left to the user
    force_mine_no_resume_when_alone(false);
    party_2.wait_for_refresh_raw(None, Some(&[receive_data_2.batch_transfer_idx]));
    assert!(party_2.check_test_transfer_status_recipient(
        &receive_data_2.recipient_id,
        TransferStatus::WaitingBroadcast
    ));

    // sender records the ACK out-of-band and broadcasts txid_2
    let res = party_1
        .wallet
        .provide_out_of_band_ack(party_1.online, receive_data_2.recipient_id.clone())
        .unwrap()
        .expect("recording the recipient's ACK should complete and broadcast the batch");
    assert_eq!(res.txid, txid_2);
    assert!(
        party_1.check_test_transfer_status_sender(&txid_2, TransferStatus::WaitingConfirmations)
    );

    // recipient sees the broadcast and moves to WaitingConfirmations
    party_2.wait_for_refresh_raw(None, Some(&[receive_data_2.batch_transfer_idx]));
    assert!(party_2.check_test_transfer_status_recipient(
        &receive_data_2.recipient_id,
        TransferStatus::WaitingConfirmations
    ));

    // mine, sender (min_confirmations = 1) settles, recipient (min_confirmations = 2) still in WaitingConfirmations
    force_mine_no_resume_when_alone(false);
    party_1.wait_for_transfer_status_sender(
        Some(&asset.asset_id),
        &txid_2,
        TransferStatus::Settled,
    );
    assert!(!party_2.refresh_all());
    assert!(party_2.check_test_transfer_status_recipient(
        &receive_data_2.recipient_id,
        TransferStatus::WaitingConfirmations
    ));

    // mine again so txid_2 reaches 2 confirmations, recipient settles
    force_mine_no_resume_when_alone(false);
    party_2.wait_for_refresh_raw(None, Some(&[receive_data_2.batch_transfer_idx]));
    assert!(party_2.check_test_transfer_status_recipient(
        &receive_data_2.recipient_id,
        TransferStatus::Settled
    ));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn begin_end() {
    initialize();

    let mut party = get_funded_party!();
    let asset = party.issue_asset_nia(None);
    let receive_data = party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(AMOUNT),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);

    // begin does not update backup_info with dry_run=true
    let bak_info_before = party.db_backup_info();
    let _res = party
        .wallet
        .send_begin(
            party.online,
            recipient_map.clone(),
            false,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            Some(PROXY_ENDPOINT.clone()),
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
        .send_begin(
            party.online,
            recipient_map,
            false,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            Some(PROXY_ENDPOINT.clone()),
            false,
        )
        .unwrap();
    let bak_info_after = party.db_backup_info();
    assert!(bak_info_after.last_operation_timestamp > bak_info_before.last_operation_timestamp);

    let signed_psbt = party.wallet.sign_psbt(res.psbt, None).unwrap();

    // end updates backup_info
    let bak_info_before = party.db_backup_info();
    party.wallet.send_end(party.online, signed_psbt).unwrap();
    let bak_info_after = party.db_backup_info();
    assert!(bak_info_after.last_operation_timestamp > bak_info_before.last_operation_timestamp);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn out_of_band_success() {
    initialize();

    let amount_blind: u64 = 66;
    let amount_witness: u64 = 77;
    let amount_sat: u64 = 1000;

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let asset = party.issue_asset_nia(None);

    // receiver creates two invoices with no transport endpoints (out-of-band exchange): a blind
    // one and a witness one, so the same consignment has to be matched both ways
    let receive_blind = rcv_party
        .wallet
        .blind_receive(
            Some(rcv_party.online),
            None,
            Assignment::Any,
            ReceiveAmountPolicy::Whatever,
            default_rcv_expiration(),
            vec![],
            MIN_CONFIRMATIONS,
            None,
            None,
        )
        .unwrap();
    let receive_witness = rcv_party
        .wallet
        .witness_receive(
            Some(rcv_party.online),
            None,
            Assignment::Any,
            ReceiveAmountPolicy::Whatever,
            default_rcv_expiration(),
            vec![],
            MIN_CONFIRMATIONS,
            None,
            None,
            None,
        )
        .unwrap();
    // the out-of-band exchange stores no transport endpoint at all
    for recipient_id in [&receive_blind.recipient_id, &receive_witness.recipient_id] {
        let rcv_transfer = rcv_party.get_test_transfer_recipient(recipient_id);
        let tte_data = rcv_party.db_transfer_transport_endpoints_data(rcv_transfer.idx);
        assert!(tte_data.is_empty());
    }

    // sender pays both invoices in a single batch, using the out-of-band exchange (no transport
    // endpoints from the invoices)
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![
            // the out-of-band exchange has no use for the recipient's public key: it may be left
            // out (as here) or provided (as for the witness recipient below), it is ignored
            Recipient {
                assignment: Assignment::Fungible(amount_blind),
                recipient_id: receive_blind.recipient_id.clone(),
                public_key: None,
                expiration_timestamp: None,
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: vec![],
            },
            Recipient {
                assignment: Assignment::Fungible(amount_witness),
                recipient_id: receive_witness.recipient_id.clone(),
                public_key: Some(receive_witness.public_key.clone()),
                expiration_timestamp: Some(receive_witness.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: Some(WitnessData {
                    amount_sat,
                    blinding: None,
                }),
                transport_endpoints: vec![],
            },
        ],
    )]);
    // every recipient is out-of-band: no sender transport endpoint is needed either
    let operation_result = party
        .wallet
        .send(
            party.online,
            recipient_map,
            false,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            None,
        )
        .unwrap();
    let txid = operation_result.txid;
    assert!(!txid.is_empty());

    // the sender's out-of-band transfers store no transport endpoint either
    let (send_transfers, _, _) = party.get_test_transfers_sender(&txid);
    let send_transfers = send_transfers.get(&asset.asset_id).unwrap();
    assert_eq!(send_transfers.len(), 2);
    for send_transfer in send_transfers {
        let send_tte_data = party.db_transfer_transport_endpoints_data(send_transfer.idx);
        assert!(send_tte_data.is_empty());
    }

    // the consignment is delivered out-of-band: locate the file the sender wrote
    let consignment_path = party
        .wallet
        .get_send_consignment_path(&asset.asset_id, &txid);
    let consignment_path = consignment_path.to_string_lossy().to_string();

    // the receiver validates the out-of-band consignment: it matches both pending receives (the
    // blind one on its secret seal, the witness one on the witness TX output paying its script
    // pubkey). With no signed tx, they move to WaitingBroadcast, leaving the ACKs to be
    // communicated out-of-band
    let refreshed = rcv_party
        .wallet
        .provide_out_of_band_consignment(rcv_party.online, consignment_path, vec![])
        .unwrap();
    assert_eq!(refreshed.len(), 2);
    assert!(
        refreshed
            .values()
            .all(|t| t.updated_status == Some(TransferStatus::WaitingBroadcast))
    );
    for recipient_id in [&receive_blind.recipient_id, &receive_witness.recipient_id] {
        let rcv_transfer = rcv_party.get_test_transfer_recipient(recipient_id);
        let (rcv_transfer_data, rcv_asset_transfer) =
            rcv_party.get_test_transfer_data(&rcv_transfer);
        assert_eq!(rcv_transfer_data.status, TransferStatus::WaitingBroadcast);
        assert_eq!(rcv_asset_transfer.asset_id, Some(asset.asset_id.clone()));
    }

    // the sender, having received the ACKs out-of-band, records them: only the second one
    // completes the batch and broadcasts the transfer
    assert!(
        party
            .wallet
            .provide_out_of_band_ack(party.online, receive_blind.recipient_id.clone())
            .unwrap()
            .is_none()
    );
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::WaitingCounterparty));
    let res = party
        .wallet
        .provide_out_of_band_ack(party.online, receive_witness.recipient_id.clone())
        .unwrap()
        .expect("recording the last recipient's ACK should complete and broadcast the batch");
    assert_eq!(res.txid, txid);
    let (send_transfers, _, _) = party.get_test_transfers_sender(&txid);
    assert!(
        send_transfers
            .get(&asset.asset_id)
            .unwrap()
            .iter()
            .all(|t| t.ack == Some(true))
    );
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::WaitingConfirmations));

    // mine and refresh both sides to settle
    mine(false);
    rcv_party.refresh_all();
    party.refresh_all();
    for recipient_id in [&receive_blind.recipient_id, &receive_witness.recipient_id] {
        assert!(
            rcv_party.check_test_transfer_status_recipient(recipient_id, TransferStatus::Settled)
        );
    }
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::Settled));

    // the receiver got the asset from both receives
    let rcv_balance = rcv_party.get_asset_balance(&asset.asset_id);
    assert_eq!(rcv_balance.settled, amount_blind + amount_witness);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn out_of_band_ack_self_send() {
    initialize();

    // a send to self: the incoming and the outgoing transfer share the recipient ID
    let mut party = get_funded_party!();
    let asset = party.issue_asset_nia(None);
    let receive = party
        .wallet
        .witness_receive(
            Some(party.online),
            None,
            Assignment::Any,
            ReceiveAmountPolicy::Whatever,
            default_rcv_expiration(),
            vec![],
            MIN_CONFIRMATIONS,
            None,
            None,
            None,
        )
        .unwrap();
    assert!(matches!(
        party.wallet.provide_out_of_band_ack(party.online, s!("unknown_recipient_id")),
        Err(Error::CannotProvideOutOfBandAck { details })
            if details == "no transfer found for the provided recipient ID"
    ));
    assert!(matches!(
        party.wallet.provide_out_of_band_ack(party.online, receive.recipient_id.clone()),
        Err(Error::CannotProvideOutOfBandAck { details })
            if details == "only outgoing transfers can be ACKed"
    ));
    let sent = party
        .wallet
        .send(
            party.online,
            HashMap::from([(
                asset.asset_id.clone(),
                vec![Recipient {
                    assignment: Assignment::Fungible(66),
                    recipient_id: receive.recipient_id.clone(),
                    public_key: None,
                    expiration_timestamp: None,
                    encryption: Encryption::Optional,
                    witness_data: Some(WitnessData {
                        amount_sat: 1000,
                        blinding: None,
                    }),
                    transport_endpoints: vec![],
                }],
            )]),
            false,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            None,
        )
        .unwrap();
    let consignment_path = party
        .wallet
        .get_send_consignment_path(&asset.asset_id, &sent.txid)
        .to_string_lossy()
        .to_string();
    let received = party
        .wallet
        .provide_out_of_band_consignment(party.online, consignment_path, vec![])
        .unwrap();
    assert_eq!(received.len(), 1);
    let receive_idx = *received.keys().next().unwrap();
    assert_ne!(receive_idx, sent.batch_transfer_idx);
    assert_eq!(
        received[&receive_idx].updated_status,
        Some(TransferStatus::WaitingBroadcast)
    );

    let acked = party
        .wallet
        .provide_out_of_band_ack(party.online, receive.recipient_id.clone())
        .unwrap()
        .unwrap();
    assert_eq!(acked.batch_transfer_idx, sent.batch_transfer_idx);
    assert_eq!(acked.txid, sent.txid);
    let transfers = party
        .wallet
        .list_transfers(AssetFilter::Id(asset.asset_id), TransferScope::All)
        .unwrap();
    assert_eq!(
        transfers
            .iter()
            .find(|t| t.batch_transfer_idx == receive_idx)
            .unwrap()
            .status,
        TransferStatus::WaitingBroadcast
    );
    assert_eq!(
        transfers
            .iter()
            .find(|t| t.batch_transfer_idx == sent.batch_transfer_idx)
            .unwrap()
            .status,
        TransferStatus::WaitingConfirmations
    );
    // with no pending send left, the error is about the outgoing transfer, not the incoming one
    assert!(matches!(
        party.wallet.provide_out_of_band_ack(party.online, receive.recipient_id),
        Err(Error::CannotProvideOutOfBandAck { details })
            if details == "only WaitingCounterparty transfers can be ACKed"
    ));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn out_of_band_ack_reused_recipient() {
    initialize();

    let mut party = get_funded_noutxo_party!();
    // each send needs an empty UTXO for its change
    party.create_utxos(false, Some(10), None, FEE_RATE, None);
    // separate allocations allow two sends to the same recipient to be pending at once
    let asset = party.issue_asset_nia(Some(&[100, 100, 100, 100]));
    let mut receiver = get_test_wallet(true, None);
    let receive = receiver
        .witness_receive(
            None,
            None,
            Assignment::Any,
            ReceiveAmountPolicy::Whatever,
            default_rcv_expiration(),
            vec![],
            MIN_CONFIRMATIONS,
            None,
            None,
            None,
        )
        .unwrap();
    let send = |party: &mut SinglesigParty| {
        party
            .wallet
            .send(
                party.online,
                HashMap::from([(
                    asset.asset_id.clone(),
                    vec![Recipient {
                        assignment: Assignment::Fungible(66),
                        recipient_id: receive.recipient_id.clone(),
                        public_key: None,
                        expiration_timestamp: None,
                        encryption: Encryption::Optional,
                        witness_data: Some(WitnessData {
                            amount_sat: 1000,
                            blinding: None,
                        }),
                        transport_endpoints: vec![],
                    }],
                )]),
                false,
                FEE_RATE,
                MIN_CONFIRMATIONS,
                default_send_expiration(),
                None,
            )
            .unwrap()
    };
    let ack = |party: &mut SinglesigParty| {
        party
            .wallet
            .provide_out_of_band_ack(party.online, receive.recipient_id.clone())
    };

    // a failed send to the recipient doesn't hide a retry
    let failed = send(&mut party);
    assert!(
        party
            .wallet
            .fail_transfers(party.online, Some(failed.batch_transfer_idx), false, false)
            .unwrap()
    );
    assert!(matches!(
        ack(&mut party),
        Err(Error::CannotProvideOutOfBandAck { details })
            if details == "only WaitingCounterparty transfers can be ACKed"
    ));
    let retry = send(&mut party);
    let acked = ack(&mut party).unwrap().unwrap();
    assert_eq!(acked.batch_transfer_idx, retry.batch_transfer_idx);
    assert_eq!(acked.txid, retry.txid);
    mine(false);
    let refreshed = party
        .wallet
        .refresh(party.online, None, vec![], false)
        .unwrap();
    assert_eq!(
        refreshed[&retry.batch_transfer_idx].updated_status,
        Some(TransferStatus::Settled)
    );

    // nor does a settled one hide a further send to it
    let reused = send(&mut party);
    let acked = ack(&mut party).unwrap().unwrap();
    assert_eq!(acked.batch_transfer_idx, reused.batch_transfer_idx);
    assert_eq!(acked.txid, reused.txid);

    // with two pending sends to the recipient, the ACK can't tell which one it's for: it's refused,
    // leaving both sends as they were
    let send_1 = send(&mut party);
    let send_2 = send(&mut party);
    assert!(matches!(
        ack(&mut party),
        Err(Error::CannotProvideOutOfBandAck { details })
            if details == "recipient ID matches several pending sends"
    ));
    for batch_transfer_idx in [send_1.batch_transfer_idx, send_2.batch_transfer_idx] {
        let transfers = party
            .wallet
            .list_transfers(
                AssetFilter::AnyOrNone,
                TransferScope::BatchTransfer(batch_transfer_idx),
            )
            .unwrap();
        assert_eq!(transfers.len(), 1);
        assert_eq!(transfers[0].status, TransferStatus::WaitingCounterparty);
    }
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn out_of_band_fail() {
    initialize();

    let amount: u64 = 66;

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let asset = party.issue_asset_nia(None);

    // send rejects empty-string transport endpoints
    let receive_data = rcv_party
        .wallet
        .blind_receive(
            Some(rcv_party.online),
            None,
            Assignment::Any,
            ReceiveAmountPolicy::Whatever,
            default_rcv_expiration(),
            vec![],
            MIN_CONFIRMATIONS,
            None,
            None,
        )
        .unwrap();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: vec![s!("")],
        }],
    )]);
    let result = party.send_result(&recipient_map);
    assert!(matches!(
        result,
        Err(Error::InvalidTransportEndpoints { details: m })
            if m == "transport endpoints cannot be empty strings"
    ));

    // provide_out_of_band_ack rejects a JSON-RPC (automated) transport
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
    let operation_result = party.send(recipient_map, FEE_RATE, None);
    let result = party
        .wallet
        .provide_out_of_band_ack(party.online, receive_data.recipient_id.clone());
    assert!(matches!(
        result,
        Err(Error::CannotProvideOutOfBandAck { details: _ })
    ));

    // provide_out_of_band_ack rejects an unknown recipient ID
    let result = party
        .wallet
        .provide_out_of_band_ack(party.online, s!("unknown_recipient_id"));
    assert!(matches!(
        result,
        Err(Error::CannotProvideOutOfBandAck { details: _ })
    ));

    // provide_out_of_band_ack rejects an incoming transfer (the recipient side)
    let result = rcv_party
        .wallet
        .provide_out_of_band_ack(rcv_party.online, receive_data.recipient_id.clone());
    assert!(matches!(
        result,
        Err(Error::CannotProvideOutOfBandAck { details: _ })
    ));

    // provide_out_of_band_consignment with a consignment matching no pending transfer
    let consignment_path = party
        .wallet
        .get_send_consignment_path(&asset.asset_id, &operation_result.txid)
        .to_string_lossy()
        .to_string();
    let result = party.wallet.provide_out_of_band_consignment(
        party.online,
        consignment_path.clone(),
        vec![],
    );
    assert!(matches!(
        result,
        Err(Error::CannotProvideOutOfBandConsignment { details: m })
            if m == "no pending receive transfer matches the provided consignment"
    ));

    // provide_out_of_band_consignment with a consignment carrying no bundle
    let mut consignment = RgbTransfer::load_file(&consignment_path).unwrap();
    consignment.bundles = Default::default();
    let bundleless_file = tempfile::NamedTempFile::with_prefix("out_of_band_fail::").unwrap();
    consignment.save_file(bundleless_file.path()).unwrap();
    let result = rcv_party.wallet.provide_out_of_band_consignment(
        rcv_party.online,
        bundleless_file.path().to_string_lossy().to_string(),
        vec![],
    );
    assert!(matches!(
        result,
        Err(Error::CannotProvideOutOfBandConsignment { details: m })
            if m == "no pending receive transfer matches the provided consignment"
    ));

    // provide_out_of_band_consignment with a non-existing consignment file
    let result = party.wallet.provide_out_of_band_consignment(
        party.online,
        s!("/nonexistent/consignment.rgbc"),
        vec![],
    );
    assert!(matches!(
        result,
        Err(Error::InvalidFilePath { file_path: _ })
    ));

    // provide_out_of_band_consignment with an invalid consignment
    party.fail_transfers_single(operation_result.batch_transfer_idx);
    let receive_out_of_band = rcv_party
        .wallet
        .blind_receive(
            Some(rcv_party.online),
            None,
            Assignment::Any,
            ReceiveAmountPolicy::Whatever,
            default_rcv_expiration(),
            vec![],
            MIN_CONFIRMATIONS,
            None,
            None,
        )
        .unwrap();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount),
            recipient_id: receive_out_of_band.recipient_id.clone(),
            public_key: Some(receive_out_of_band.public_key.clone()),
            expiration_timestamp: Some(receive_out_of_band.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: vec![],
        }],
    )]);
    let operation_result = party.send(recipient_map, FEE_RATE, None);
    // tampering with a transition doesn't change the contract ID (which comes from the genesis),
    // so the consignment still matches the pending receive, but it no longer validates
    let consignment_path = party
        .wallet
        .get_send_consignment_path(&asset.asset_id, &operation_result.txid)
        .to_string_lossy()
        .to_string();
    let mut consignment = RgbTransfer::load_file(&consignment_path).unwrap();
    let witness_id = consignment.bundled_witnesses().next().unwrap().witness_id();
    assert!(consignment.modify_bundle(witness_id, |witness_bundle| {
        let bundle = witness_bundle.bundle_mut();
        let mut known_transitions = bundle.known_transitions.to_unconfined();
        known_transitions[0].transition.nonce =
            known_transitions[0].transition.nonce.wrapping_add(1);
        bundle.known_transitions =
            amplify::confinement::NonEmptyVec::from_iter_checked(known_transitions);
    }));
    assert_eq!(consignment.contract_id().to_string(), asset.asset_id);
    let invalid_file = tempfile::NamedTempFile::with_prefix("out_of_band_fail::").unwrap();
    consignment.save_file(invalid_file.path()).unwrap();
    // the consignment is matched to the pending receive, then refused on validation
    let refreshed = rcv_party
        .wallet
        .provide_out_of_band_consignment(
            rcv_party.online,
            invalid_file.path().to_string_lossy().to_string(),
            vec![],
        )
        .unwrap();
    assert_eq!(refreshed.len(), 1);
    assert_eq!(
        refreshed.into_values().next().unwrap().updated_status,
        Some(TransferStatus::Failed)
    );
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_out_of_band.recipient_id,
        TransferStatus::Failed
    ));
    assert!(rcv_party.list_assets(&[]).nia.unwrap().is_empty());

    // provide_out_of_band_ack rejects a transfer that is no longer WaitingCounterparty
    party.fail_transfers_single(operation_result.batch_transfer_idx);
    assert!(
        party.check_test_transfer_status_sender(&operation_result.txid, TransferStatus::Failed)
    );
    let result = party
        .wallet
        .provide_out_of_band_ack(party.online, receive_out_of_band.recipient_id.clone());
    assert!(matches!(
        result,
        Err(Error::CannotProvideOutOfBandAck { details: m })
            if m == "only WaitingCounterparty transfers can be ACKed"
    ));

    // provide_out_of_band_ack on an expired transfer
    // allow operations expiring within seconds
    MOCK_CLOCK_SKEW_MARGIN.replace(Some(1));
    let expiration_secs: u64 = 2;
    let receive_expiring = rcv_party
        .wallet
        .blind_receive(
            Some(rcv_party.online),
            None,
            Assignment::Any,
            ReceiveAmountPolicy::Whatever,
            default_rcv_expiration(),
            vec![],
            MIN_CONFIRMATIONS,
            None,
            None,
        )
        .unwrap();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount),
            recipient_id: receive_expiring.recipient_id.clone(),
            public_key: Some(receive_expiring.public_key.clone()),
            expiration_timestamp: Some(receive_expiring.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: vec![],
        }],
    )]);
    let operation_result = party.send(
        recipient_map,
        FEE_RATE,
        Some((now().unix_timestamp() + expiration_secs as i64) as u64),
    );
    // wait for expiration to be in the past
    std::thread::sleep(std::time::Duration::from_millis(
        expiration_secs * 1000 + 2000,
    ));
    let result = party
        .wallet
        .provide_out_of_band_ack(party.online, receive_expiring.recipient_id.clone());
    assert!(matches!(
        result,
        Err(Error::CannotProvideOutOfBandAck { details: m })
            if m == "transfer could not be completed"
    ));
    assert!(party.check_test_transfer_status_sender(
        &operation_result.txid,
        TransferStatus::WaitingCounterparty
    ));
    let (send_transfer, _, _) = party.get_test_transfer_sender(&operation_result.txid);
    assert_eq!(send_transfer.ack, None);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn out_of_band_media() {
    initialize();

    let amount: u64 = 66;

    // build an out-of-band recipient map for the given asset/recipient
    fn out_of_band_recipient_map(
        asset_id: &str,
        recipient_id: &str,
        public_key: &str,
        amount: u64,
    ) -> HashMap<String, Vec<Recipient>> {
        HashMap::from([(
            asset_id.to_string(),
            vec![Recipient {
                assignment: Assignment::Fungible(amount),
                recipient_id: recipient_id.to_string(),
                public_key: Some(public_key.to_string()),
                expiration_timestamp: None,
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: vec![],
            }],
        )])
    }

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();
    let asset_a = party.issue_asset_cfa(Some(&[AMOUNT]), Some(FILE_STR.to_string()));
    let asset_b = party.issue_asset_cfa(Some(&[AMOUNT]), Some(FILE_STR.to_string()));

    // three out-of-band receives, all on the same wallet
    let receive_data_1 = rcv_party
        .wallet
        .blind_receive(
            Some(rcv_party.online),
            None,
            Assignment::Any,
            ReceiveAmountPolicy::Whatever,
            default_rcv_expiration(),
            vec![],
            MIN_CONFIRMATIONS,
            None,
            None,
        )
        .unwrap();
    let receive_data_2 = rcv_party
        .wallet
        .blind_receive(
            Some(rcv_party.online),
            None,
            Assignment::Any,
            ReceiveAmountPolicy::Whatever,
            default_rcv_expiration(),
            vec![],
            MIN_CONFIRMATIONS,
            None,
            None,
        )
        .unwrap();
    let receive_data_3 = rcv_party
        .wallet
        .blind_receive(
            Some(rcv_party.online),
            None,
            Assignment::Any,
            ReceiveAmountPolicy::Whatever,
            default_rcv_expiration(),
            vec![],
            MIN_CONFIRMATIONS,
            None,
            None,
        )
        .unwrap();

    // three separate sends (one per receiver)
    let (consignment_path_1, batch_transfer_idx_1) = {
        let recipient_map = out_of_band_recipient_map(
            &asset_a.asset_id,
            &receive_data_1.recipient_id,
            &receive_data_1.public_key,
            amount,
        );
        let op_result = party.send(recipient_map, FEE_RATE, None);
        (
            party
                .wallet
                .get_send_consignment_path(&asset_a.asset_id, &op_result.txid)
                .to_string_lossy()
                .to_string(),
            op_result.batch_transfer_idx,
        )
    };
    party.fail_transfers_single(batch_transfer_idx_1);
    party.show_unspent_colorings("party after send 1");
    let (consignment_path_2, batch_transfer_idx_2) = {
        let recipient_map = out_of_band_recipient_map(
            &asset_a.asset_id,
            &receive_data_2.recipient_id,
            &receive_data_2.public_key,
            amount,
        );
        let op_result = party.send(recipient_map, FEE_RATE, None);
        (
            party
                .wallet
                .get_send_consignment_path(&asset_a.asset_id, &op_result.txid)
                .to_string_lossy()
                .to_string(),
            op_result.batch_transfer_idx,
        )
    };
    party.fail_transfers_single(batch_transfer_idx_2);
    party.show_unspent_colorings("party after send 2");
    let consignment_path_3 = {
        let recipient_map = out_of_band_recipient_map(
            &asset_b.asset_id,
            &receive_data_3.recipient_id,
            &receive_data_3.public_key,
            amount,
        );
        let op_result = party.send(recipient_map, FEE_RATE, None);
        party
            .wallet
            .get_send_consignment_path(&asset_b.asset_id, &op_result.txid)
            .to_string_lossy()
            .to_string()
    };

    // A) failure: unknown asset, no media provided
    let refreshed_1 = rcv_party
        .wallet
        .provide_out_of_band_consignment(rcv_party.online, consignment_path_1, vec![])
        .unwrap();
    assert_eq!(refreshed_1.len(), 1);
    assert_eq!(
        refreshed_1.into_values().next().unwrap().updated_status,
        Some(TransferStatus::Failed)
    );
    let cfa_assets = rcv_party.list_assets(&[]).cfa.unwrap();
    assert!(cfa_assets.is_empty());

    // B) success: media provided out-of-band, asset imported, media saved to disk
    let refreshed_2 = rcv_party
        .wallet
        .provide_out_of_band_consignment(
            rcv_party.online,
            consignment_path_2,
            vec![FILE_STR.to_string()],
        )
        .unwrap();
    assert_eq!(refreshed_2.len(), 1);
    assert_eq!(
        refreshed_2.into_values().next().unwrap().updated_status,
        Some(TransferStatus::WaitingBroadcast)
    );
    let cfa_assets = rcv_party.list_assets(&[]).cfa.unwrap();
    assert_eq!(cfa_assets.len(), 1);
    let media = cfa_assets[0].media.clone().unwrap();
    let dst_bytes = std::fs::read(std::path::PathBuf::from(&media.file_path)).unwrap();
    let src_bytes = std::fs::read(std::path::PathBuf::from(FILE_STR)).unwrap();
    assert_eq!(dst_bytes, src_bytes);

    // C) success: different asset but same media (already on disk), no media provided out-of-band
    let refreshed_3 = rcv_party
        .wallet
        .provide_out_of_band_consignment(rcv_party.online, consignment_path_3, vec![])
        .unwrap();
    assert_eq!(refreshed_3.len(), 1);
    assert_eq!(
        refreshed_3.into_values().next().unwrap().updated_status,
        Some(TransferStatus::WaitingBroadcast)
    );
    let cfa_assets = rcv_party.list_assets(&[]).cfa.unwrap();
    assert_eq!(cfa_assets.len(), 2);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn out_of_band_media_cleanup() {
    initialize();

    let image_str = ["tests", "qrcode.png"].join(MAIN_SEPARATOR_STR);

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // UDA with token media plus one attachment (two distinct digests)
    let asset = party.issue_asset_uda(Some(DETAILS), Some(FILE_STR), vec![&image_str]);

    let receive_data = rcv_party
        .wallet
        .blind_receive(
            Some(rcv_party.online),
            None,
            Assignment::Any,
            ReceiveAmountPolicy::Whatever,
            default_rcv_expiration(),
            vec![],
            MIN_CONFIRMATIONS,
            None,
            None,
        )
        .unwrap();

    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::NonFungible,
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: vec![],
        }],
    )]);
    let operation_result = party.send(recipient_map, FEE_RATE, None);
    let consignment_path = party
        .wallet
        .get_send_consignment_path(&asset.asset_id, &operation_result.txid)
        .to_string_lossy()
        .to_string();

    let file_bytes = std::fs::read(FILE_STR).unwrap();
    let saved_digest = hash_bytes_hex(&file_bytes);
    let saved_media_path = rcv_party.wallet.get_media_dir().join(&saved_digest);
    assert!(!saved_media_path.exists());

    // provide only token media; the attachment is missing, so the first saved file is cleaned up
    let refreshed = rcv_party
        .wallet
        .provide_out_of_band_consignment(
            rcv_party.online,
            consignment_path,
            vec![FILE_STR.to_string()],
        )
        .unwrap();
    assert_eq!(refreshed.len(), 1);
    assert_eq!(
        refreshed.into_values().next().unwrap().updated_status,
        Some(TransferStatus::Failed)
    );
    assert!(!saved_media_path.exists());
    assert!(
        rcv_party
            .list_assets(&[])
            .uda
            .unwrap_or_default()
            .is_empty()
    );
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn proxy_media_cleanup() {
    initialize();

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();
    let proxy_client = get_proxy_client(None);

    let image_str = ["tests", "qrcode.png"].join(MAIN_SEPARATOR_STR);
    let token_bytes = std::fs::read(FILE_STR).unwrap();
    let token_digest = hash_bytes_hex(&token_bytes);
    let saved_media_path = rcv_party.wallet.get_media_dir().join(&token_digest);

    // the attachment media cannot be resolved from the proxy in two ways: it's not there at all,
    // or what's there doesn't hash to the digest the contract declares. Both refuse the
    // consignment, cleaning up the token media saved just before
    for (case, post_mismatching_media) in [("missing", false), ("mismatching", true)] {
        // the proxy is shared between tests and stores media by digest, so give each case's
        // attachment contents unique to it: neither another test sending the same file (e.g.
        // send_received_uda_success) nor the other case can have posted its media already
        let mut attachment_bytes = std::fs::read(&image_str).unwrap();
        attachment_bytes.extend_from_slice(format!("proxy_media_cleanup::{case}").as_bytes());
        let attachment_file =
            tempfile::NamedTempFile::with_prefix(format!("proxy_media_cleanup::{case}::")).unwrap();
        std::fs::write(attachment_file.path(), &attachment_bytes).unwrap();
        let attachment_str = attachment_file.path().to_string_lossy().to_string();
        let attachment_digest = hash_bytes_hex(&attachment_bytes);
        assert_ne!(attachment_digest, token_digest);

        // UDA with token media plus one attachment (two distinct digests)
        let asset = party.issue_asset_uda(Some(DETAILS), Some(FILE_STR), vec![&attachment_str]);

        let receive_data = rcv_party.blind_receive();

        // keep the consignment local so we control exactly which media files reach the proxy
        let recipient_map = HashMap::from([(
            asset.asset_id.clone(),
            vec![Recipient {
                assignment: Assignment::NonFungible,
                recipient_id: receive_data.recipient_id.clone(),
                public_key: Some(receive_data.public_key.clone()),
                expiration_timestamp: Some(receive_data.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: vec![],
            }],
        )]);
        let operation_result = party.send(recipient_map, FEE_RATE, None);
        let txid = operation_result.txid.clone();
        assert!(!txid.is_empty());

        let consignment_path = party
            .wallet
            .get_send_consignment_path(&asset.asset_id, &txid);

        assert!(!saved_media_path.exists());

        // post the consignment and the token media; for the mismatching case also post the
        // attachment under its contract digest but with the token's contents
        let (sender_sk, transfer_id) = post_test_consignment(
            &proxy_client,
            &receive_data.recipient_id,
            &receive_data.public_key,
            &consignment_path,
            &hash_bytes_hex(&std::fs::read(&consignment_path).unwrap()),
        );
        post_test_media(
            &proxy_client,
            &sender_sk,
            &transfer_id,
            &token_digest,
            Path::new(FILE_STR),
        );
        if post_mismatching_media {
            post_test_media(
                &proxy_client,
                &sender_sk,
                &transfer_id,
                &attachment_digest,
                Path::new(FILE_STR),
            );
        }

        rcv_party.wait_for_refresh(None);

        assert!(
            rcv_party.check_test_transfer_status_recipient(
                &receive_data.recipient_id,
                TransferStatus::Failed
            ),
            "{case} attachment media should refuse the consignment"
        );
        // the token media, saved before the attachment failed to resolve, has been cleaned up
        assert!(
            !saved_media_path.exists(),
            "{case}: token media not cleaned up"
        );
        // the unresolved attachment has not been saved either
        assert!(
            !rcv_party
                .wallet
                .get_media_dir()
                .join(&attachment_digest)
                .exists(),
            "{case}: attachment media should not be saved"
        );
        assert!(
            rcv_party
                .list_assets(&[])
                .uda
                .unwrap_or_default()
                .is_empty(),
            "{case}: no asset should be imported"
        );

        // free the batch's allocations for the next case
        party.fail_transfers_single(operation_result.batch_transfer_idx);
    }
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn out_of_band_mixed_batch() {
    initialize();

    let amount_proxy: u64 = 66;
    let amount_out_of_band: u64 = 77;

    let mut party = get_funded_party!();
    let mut rcv_proxy = get_funded_party!();
    let mut rcv_out_of_band = get_funded_party!();

    let asset = party.issue_asset_nia(None);

    // one recipient receives via the JSON-RPC proxy, the other via out-of-band exchange
    let receive_proxy = rcv_proxy.blind_receive();
    let receive_out_of_band = rcv_out_of_band
        .wallet
        .blind_receive(
            Some(rcv_out_of_band.online),
            None,
            Assignment::Any,
            ReceiveAmountPolicy::Whatever,
            default_rcv_expiration(),
            vec![],
            MIN_CONFIRMATIONS,
            None,
            None,
        )
        .unwrap();

    // a single batch pays both recipients
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![
            Recipient {
                assignment: Assignment::Fungible(amount_proxy),
                recipient_id: receive_proxy.recipient_id.clone(),
                public_key: Some(receive_proxy.public_key.clone()),
                expiration_timestamp: Some(receive_proxy.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            },
            Recipient {
                assignment: Assignment::Fungible(amount_out_of_band),
                recipient_id: receive_out_of_band.recipient_id.clone(),
                public_key: None, // not needed for the out-of-band exchange
                expiration_timestamp: None,
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: vec![],
            },
        ],
    )]);
    // a transfer waiting for ACKs cannot mix proxy and out-of-band recipients (temporary
    // limitation): the sender proxy would release the TX to the proxy recipient without waiting
    // for the out-of-band ACK
    let result = party.send_begin_result(&recipient_map);
    assert!(matches!(
        result,
        Err(Error::InvalidTransportEndpoints { details: m })
            if m == "proxy and out-of-band recipients cannot be mixed in the same transfer"
    ));

    // a donation waits for no ACK, so it can mix them: the TX is broadcast right away
    let operation_result = party
        .wallet
        .send(
            party.online,
            recipient_map,
            true,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            Some(PROXY_ENDPOINT.clone()),
        )
        .unwrap();
    let txid = operation_result.txid;
    assert!(!txid.is_empty());
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::WaitingConfirmations));

    // the out-of-band recipient validates its consignment (delivered out-of-band)
    let consignment_path = party
        .wallet
        .get_send_consignment_path(&asset.asset_id, &txid)
        .to_string_lossy()
        .to_string();
    let refreshed = rcv_out_of_band
        .wallet
        .provide_out_of_band_consignment(rcv_out_of_band.online, consignment_path, vec![])
        .unwrap();
    assert_eq!(refreshed.len(), 1);

    // the proxy recipient gets its consignment from the proxy
    assert!(rcv_proxy.refresh_all());

    // mine and settle all parties
    mine(false);
    rcv_proxy.refresh_all();
    rcv_out_of_band.refresh_all();
    party.refresh_all();
    assert!(rcv_proxy.check_test_transfer_status_recipient(
        &receive_proxy.recipient_id,
        TransferStatus::Settled
    ));
    assert!(rcv_out_of_band.check_test_transfer_status_recipient(
        &receive_out_of_band.recipient_id,
        TransferStatus::Settled
    ));
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::Settled));

    // each recipient got its amount
    assert_eq!(
        rcv_proxy.get_asset_balance(&asset.asset_id).settled,
        amount_proxy
    );
    assert_eq!(
        rcv_out_of_band.get_asset_balance(&asset.asset_id).settled,
        amount_out_of_band
    );
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn out_of_band_consignment_multiple_receives() {
    initialize();

    let amount_1: u64 = 66;
    let amount_2: u64 = 77;

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let asset = party.issue_asset_nia(None);

    // the same wallet creates two out-of-band invoices
    let receive_1 = rcv_party
        .wallet
        .blind_receive(
            Some(rcv_party.online),
            None,
            Assignment::Any,
            ReceiveAmountPolicy::Whatever,
            default_rcv_expiration(),
            vec![],
            MIN_CONFIRMATIONS,
            None,
            None,
        )
        .unwrap();
    let receive_2 = rcv_party
        .wallet
        .blind_receive(
            Some(rcv_party.online),
            None,
            Assignment::Any,
            ReceiveAmountPolicy::Whatever,
            default_rcv_expiration(),
            vec![],
            MIN_CONFIRMATIONS,
            None,
            None,
        )
        .unwrap();

    // a single batch pays both invoices (with the same asset), producing one consignment that
    // satisfies both
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![
            Recipient {
                assignment: Assignment::Fungible(amount_1),
                recipient_id: receive_1.recipient_id.clone(),
                public_key: Some(receive_1.public_key.clone()),
                expiration_timestamp: Some(receive_1.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: vec![],
            },
            Recipient {
                assignment: Assignment::Fungible(amount_2),
                recipient_id: receive_2.recipient_id.clone(),
                public_key: Some(receive_2.public_key.clone()),
                expiration_timestamp: Some(receive_2.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: vec![],
            },
        ],
    )]);
    let operation_result = party.send(recipient_map, FEE_RATE, None);
    let txid = operation_result.txid;

    // providing the single out-of-band consignment processes both receives
    let consignment_path = party
        .wallet
        .get_send_consignment_path(&asset.asset_id, &txid)
        .to_string_lossy()
        .to_string();
    let refreshed = rcv_party
        .wallet
        .provide_out_of_band_consignment(rcv_party.online, consignment_path, vec![])
        .unwrap();
    assert_eq!(refreshed.len(), 2);
    assert!(
        refreshed
            .values()
            .all(|t| t.updated_status == Some(TransferStatus::WaitingBroadcast))
    );
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_1.recipient_id,
        TransferStatus::WaitingBroadcast
    ));
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_2.recipient_id,
        TransferStatus::WaitingBroadcast
    ));

    // the sender records both out-of-band ACKs; the second completes the (single) outgoing batch
    assert!(
        party
            .wallet
            .provide_out_of_band_ack(party.online, receive_1.recipient_id.clone())
            .unwrap()
            .is_none()
    );
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::WaitingCounterparty));
    let res = party
        .wallet
        .provide_out_of_band_ack(party.online, receive_2.recipient_id.clone())
        .unwrap()
        .expect("second ACK should complete and broadcast the batch");
    assert_eq!(res.txid, txid);
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::WaitingConfirmations));

    // mine and settle
    mine(false);
    rcv_party.refresh_all();
    party.refresh_all();
    assert!(
        rcv_party
            .check_test_transfer_status_recipient(&receive_1.recipient_id, TransferStatus::Settled)
    );
    assert!(
        rcv_party
            .check_test_transfer_status_recipient(&receive_2.recipient_id, TransferStatus::Settled)
    );
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::Settled));

    // the wallet received both amounts
    assert_eq!(
        rcv_party.get_asset_balance(&asset.asset_id).settled,
        amount_1 + amount_2
    );
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn proxy_auth() {
    initialize();

    let amount: u64 = 66;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // issue
    let asset = party.issue_asset_nia(None);

    // receive on the authenticated proxy (the recipient needs the key to reserve its ID)
    let transport_endpoints = vec![PROXY_ENDPOINT_AUTH.clone()];
    rcv_party.set_proxy_auth_keys(HashMap::from([(
        PROXY_ENDPOINT_AUTH.clone(),
        PROXY_AUTH_SEED.to_string(),
    )]));
    let receive_data = rcv_party.blind_receive_with_endpoints(None, transport_endpoints.clone());
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints,
        }],
    )]);

    // the authenticated proxy rejects an unsigned ack.prepare from the sender
    let result = party.wallet.send(
        party.online,
        recipient_map.clone(),
        false,
        FEE_RATE,
        MIN_CONFIRMATIONS,
        default_send_expiration(),
        Some(PROXY_ENDPOINT_AUTH.clone()),
    );
    assert!(matches!(result, Err(Error::Proxy { details }) if details == "Missing: signature"));
    // the failed send was rolled back entirely, only the issuance transfer is left
    assert_eq!(party.list_transfers(Some(&asset.asset_id)).len(), 1);

    // the authenticated proxy rejects an ack.prepare signed with the wrong key
    let mut wrong_seed = hex::decode(PROXY_AUTH_SEED).unwrap();
    wrong_seed[0] ^= 1;
    party.set_proxy_auth_keys(HashMap::from([(
        PROXY_ENDPOINT_AUTH.clone(),
        hex::encode(wrong_seed),
    )]));
    let result = party.wallet.send(
        party.online,
        recipient_map.clone(),
        false,
        FEE_RATE,
        MIN_CONFIRMATIONS,
        default_send_expiration(),
        Some(PROXY_ENDPOINT_AUTH.clone()),
    );
    assert!(matches!(result, Err(Error::InvalidProxyAuthSignature)));
    // the failed send was rolled back entirely, only the issuance transfer is left
    assert_eq!(party.list_transfers(Some(&asset.asset_id)).len(), 1);

    // the send goes through once the sender sets the proxy authentication key
    party.set_proxy_auth_keys(HashMap::from([(
        PROXY_ENDPOINT_AUTH.clone(),
        PROXY_AUTH_SEED.to_string(),
    )]));
    let txid = party
        .wallet
        .send(
            party.online,
            recipient_map,
            false,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            Some(PROXY_ENDPOINT_AUTH.clone()),
        )
        .unwrap()
        .txid;
    assert!(!txid.is_empty());
    let (transfer, _, _) = party.get_test_transfer_sender(&txid);
    let tte_data = party.db_transfer_transport_endpoints_data(transfer.idx);
    assert_eq!(tte_data.len(), 1);
    assert_eq!(tte_data[0].1.endpoint, PROXY_URL_AUTH);
    assert!(tte_data[0].0.used);

    // settle the transfer
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    mine(false);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    let rcv_transfer = rcv_party.get_test_transfer_recipient(&receive_data.recipient_id);
    let (rcv_transfer_data, _) = rcv_party.get_test_transfer_data(&rcv_transfer);
    let (transfer, _, _) = party.get_test_transfer_sender(&txid);
    let (transfer_data, _) = party.get_test_transfer_data(&transfer);
    assert_eq!(rcv_transfer_data.status, TransferStatus::Settled);
    assert_eq!(transfer_data.status, TransferStatus::Settled);
}

/// A recipient NACKs a transfer whose sender proxy retention grace is below its acceptable minimum,
/// as it may not obtain a released TX in time (`v1.0-changes-spec.md` 6.4).
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn recipient_nacks_short_retention_grace() {
    initialize();

    let amount: u64 = 66;
    // the test proxy grants the default retention grace, which is below this minimum
    MOCK_MIN_RETENTION_GRACE.replace(Some(u32::MAX));

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let asset = party.issue_asset_nia(None);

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

    // the recipient NACKs and fails the transfer
    rcv_party.wait_for_transfer_status_recipient(
        None,
        &receive_data.recipient_id,
        TransferStatus::Failed,
    );
    let transfer = rcv_party.get_test_transfer_recipient(&receive_data.recipient_id);
    assert_eq!(transfer.ack, None);

    // the sender sees the NACK and fails the transfer too
    party.wait_for_transfer_status_sender(Some(&asset.asset_id), &txid, TransferStatus::Failed);
}

/// A recipient that ACKed a batch transfer without obtaining the TX keeps posting its ACK and, if no
/// definite answer is obtained, fails the transfer only once the broadcast deadline (the operation
/// `expires_at` returned by `ack.post` plus the sender proxy retention grace) and the confirmation
/// margin have passed (`v1.0-changes-spec.md` 6.4).
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn recipient_waits_broadcast_deadline() {
    initialize();

    let amount: u64 = 66;
    let retention_grace: u32 = 5;
    let confirmation_margin: u32 = 5;
    MOCK_RETENTION_GRACE.replace(Some(retention_grace));
    MOCK_MIN_RETENTION_GRACE.replace(Some(0));
    MOCK_CONFIRMATION_MARGIN.replace(Some(confirmation_margin));
    // allow the short operation expiration below
    MOCK_CLOCK_SKEW_MARGIN.replace(Some(5));

    let mut party = get_funded_party!();
    let mut rcv_party_1 = get_funded_party!();
    let mut rcv_party_2 = get_funded_party!();

    let asset = party.issue_asset_nia(None);

    // the sender proxy is reached through a proxy that can be made to fail ack.post calls
    let fail_ack = Arc::new(AtomicBool::new(false));
    let (server, _mock, _) = failing_ack_proxy(fail_ack.clone());
    let failing_ack_endpoint = format!("rpc://{}/json-rpc", server.host_with_port());

    // batch send: recipient 1 ACKs, recipient 2 never responds, so the TX is never released
    let receive_data_1 = rcv_party_1.blind_receive();
    let receive_data_2 = rcv_party_2.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        [&receive_data_1, &receive_data_2]
            .iter()
            .map(|receive_data| Recipient {
                assignment: Assignment::Fungible(amount),
                recipient_id: receive_data.recipient_id.clone(),
                public_key: Some(receive_data.public_key.clone()),
                expiration_timestamp: Some(receive_data.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            })
            .collect(),
    )]);
    let expiration = now().unix_timestamp() + 20;
    let send_result = party
        .wallet
        .send(
            party.online,
            recipient_map,
            false,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            expiration as u64,
            Some(failing_ack_endpoint),
        )
        .unwrap();
    assert!(!send_result.txid.is_empty());
    // the sender saved the broadcast deadline
    let deadline = expiration + i64::from(retention_grace);
    let batch_transfer = party.db_batch_transfer(send_result.batch_transfer_idx);
    assert_eq!(batch_transfer.broadcast_deadline, Some(deadline));

    // recipient 1 ACKs, gets no TX and saves the broadcast deadline from the returned expires_at
    rcv_party_1.wait_for_refresh(None);
    assert!(rcv_party_1.check_test_transfer_status_recipient(
        &receive_data_1.recipient_id,
        TransferStatus::WaitingBroadcast
    ));
    let batch_transfer = rcv_party_1.db_batch_transfer(receive_data_1.batch_transfer_idx);
    assert_eq!(batch_transfer.broadcast_deadline, Some(deadline));

    // the sender proxy stops answering: before the broadcast deadline plus the confirmation margin
    // the transfer keeps waiting and cannot be failed
    fail_ack.store(true, Ordering::Relaxed);
    let sleep_until = |timestamp: i64| {
        let sleep_secs = std::cmp::max(timestamp - now().unix_timestamp(), 0) as u64;
        std::thread::sleep(Duration::from_secs(sleep_secs));
    };
    // past the operation expiration, which alone doesn't allow failing it
    sleep_until(expiration + 2);
    let refresh_res = rcv_party_1.refresh_result(None, &[]).unwrap();
    let refreshed = &refresh_res[&receive_data_1.batch_transfer_idx];
    assert!(refreshed.updated_status.is_none());
    assert_matches!(refreshed.failure, Some(Error::Proxy { .. }));
    let res = rcv_party_1.fail_transfers(Some(receive_data_1.batch_transfer_idx), false, false);
    assert_matches!(res, Err(Error::CannotFailBatchTransfer));
    assert!(!rcv_party_1.fail_transfers_all());
    assert!(rcv_party_1.check_test_transfer_status_recipient(
        &receive_data_1.recipient_id,
        TransferStatus::WaitingBroadcast
    ));

    // past the broadcast deadline plus the confirmation margin the TX is not on-chain, so the
    // transfer is failed
    sleep_until(deadline + i64::from(confirmation_margin) + 2);
    let refresh_res = rcv_party_1.refresh_result(None, &[]).unwrap();
    let refreshed = &refresh_res[&receive_data_1.batch_transfer_idx];
    assert!(refreshed.failure.is_none());
    assert_eq!(refreshed.updated_status, Some(TransferStatus::Failed));
}

/// A recipient whose released TX is not confirmed by the broadcast deadline plus the confirmation
/// margin fails the transfer (`v1.0-changes-spec.md` 6.4). Mining is stopped, as the TX must not
/// get confirmed.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn recipient_fails_unconfirmed_past_deadline() {
    initialize();

    let amount: u64 = 66;
    let retention_grace: u32 = 5;
    let confirmation_margin: u32 = 5;
    MOCK_RETENTION_GRACE.replace(Some(retention_grace));
    MOCK_MIN_RETENTION_GRACE.replace(Some(0));
    MOCK_CONFIRMATION_MARGIN.replace(Some(confirmation_margin));
    // allow the short operation expiration below
    MOCK_CLOCK_SKEW_MARGIN.replace(Some(5));

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let asset = party.issue_asset_nia(None);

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
    let expiration = now().unix_timestamp() + 20;
    let _guard = stop_mining();
    let txid = party
        .send(recipient_map, FEE_RATE, Some(expiration as u64))
        .txid;
    assert!(!txid.is_empty());

    // the recipient ACKs, obtains the TX and broadcasts it, saving it
    rcv_party.wait_for_refresh(None);
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data.recipient_id,
        TransferStatus::WaitingConfirmations
    ));
    let deadline = expiration + i64::from(retention_grace);
    let batch_transfer = rcv_party.db_batch_transfer(receive_data.batch_transfer_idx);
    assert_eq!(batch_transfer.broadcast_deadline, Some(deadline));
    let saved_tx = rcv_party
        .wallet
        .get_receive_consignment_path(
            &rcv_party.get_test_transfer_recipient(&receive_data.recipient_id),
        )
        .with_file_name("rcv_signed.tx");
    assert!(saved_tx.exists());

    // before the broadcast deadline plus the confirmation margin the transfer keeps waiting
    let refresh_res = rcv_party.refresh_result(None, &[]).unwrap();
    assert!(
        refresh_res[&receive_data.batch_transfer_idx]
            .updated_status
            .is_none()
    );

    // the TX is never mined: past the broadcast deadline plus the confirmation margin the
    // transfer is failed
    let sleep_secs = std::cmp::max(
        deadline + i64::from(confirmation_margin) + 2 - now().unix_timestamp(),
        0,
    ) as u64;
    std::thread::sleep(Duration::from_secs(sleep_secs));
    let refresh_res = rcv_party.refresh_result(None, &[]).unwrap();
    let refreshed = &refresh_res[&receive_data.batch_transfer_idx];
    assert!(refreshed.failure.is_none());
    assert_eq!(refreshed.updated_status, Some(TransferStatus::Failed));
}

/// The operation `expires_at` an `ack.post` returns comes from the sender proxy, which the sender
/// picks, so a recipient cannot trust it: an expiration beyond the invoice one is refused instead
/// of being saved as the broadcast deadline, since the margins the deadline checks add to it would
/// overflow, leaving the transfer impossible to refresh or fail (`v1.0-changes-spec.md` 6.1, 6.4).
/// Mining is stopped, as the deadline of an unconfirmed TX is the one being checked.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn hostile_sender_proxy_expiration() {
    initialize();

    let amount: u64 = 66;
    let retention_grace: u32 = 5;
    MOCK_RETENTION_GRACE.replace(Some(retention_grace));
    MOCK_MIN_RETENTION_GRACE.replace(Some(0));

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let asset = party.issue_asset_nia(None);

    // the sender proxy returns the highest expiration whose deadline doesn't overflow on the spot:
    // saving it would overflow the confirmation margin added to it by every later check
    let hostile_expiration = i64::MAX - i64::from(retention_grace);
    let (server, _mock) = expires_at_proxy(hostile_expiration.to_string());
    let sender_endpoint = format!("rpc://{}/json-rpc", server.host_with_port());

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
    let _guard = stop_mining();
    let txid = party
        .wallet
        .send(
            party.online,
            recipient_map,
            false,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            Some(sender_endpoint),
        )
        .unwrap()
        .txid;
    assert!(!txid.is_empty());

    // the recipient ACKs and obtains the TX, but, without a broadcast deadline, a failed broadcast
    // of it fails the refresh, leaving the receive as it was for the next refresh to try again
    MOCK_BROADCAST_FAILURES.replace(1);
    let refresh_res = rcv_party.refresh_result(None, &[]).unwrap();
    assert_eq!(MOCK_BROADCAST_FAILURES.take(), 0);
    let refreshed = &refresh_res[&receive_data.batch_transfer_idx];
    assert!(matches!(
        refreshed.failure,
        Some(Error::FailedBroadcast { .. })
    ));
    assert!(refreshed.updated_status.is_none());
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data.recipient_id,
        TransferStatus::WaitingCounterparty
    ));

    // the recipient ACKs again and obtains the TX
    rcv_party.wait_for_refresh(None);
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data.recipient_id,
        TransferStatus::WaitingConfirmations
    ));

    // a further refresh checks the broadcast deadline of the TX, not confirmed yet, against the
    // confirmation margin: saving the expiration the sender proxy returned as the deadline would
    // make that check overflow, here and on every later refresh
    let refresh_res = rcv_party.refresh_result(None, &[]).unwrap();
    let refreshed = &refresh_res[&receive_data.batch_transfer_idx];
    assert!(refreshed.failure.is_none());
    assert!(refreshed.updated_status.is_none());
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data.recipient_id,
        TransferStatus::WaitingConfirmations
    ));

    // the expiration the sender proxy returned is past the invoice one, so it cannot be the
    // operation expiration and gives no broadcast deadline
    let batch_transfer = rcv_party.db_batch_transfer(receive_data.batch_transfer_idx);
    assert_eq!(batch_transfer.broadcast_deadline, None);
}

/// A sender proxy releasing something other than the signed TX the recipient accepted (a malformed
/// payload, another TX, or the expected TX with its witnesses stripped, encrypted with a key of
/// the proxy) doesn't get it saved or broadcast: the recipient, having ACKed, keeps waiting for
/// the expected TX, which it gets by polling the proxy once that releases it.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn hostile_sender_proxy_released_tx() {
    initialize();

    let amount: u64 = 66;

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let asset = party.issue_asset_nia(None);

    let receive_data = rcv_party.blind_receive();

    // the sender proxy starts by releasing a valid TX, encrypted with the sender's operation key
    // and matching the hash it comes with, but not the one the consignment is anchored to
    let release = Arc::new(std::sync::Mutex::new(HostileRelease::OtherTx));
    let sender_seed = Arc::new(std::sync::OnceLock::new());
    let (_server, _mock, sender_endpoint) = released_tx_proxy(
        release.clone(),
        &receive_data.public_key,
        sender_seed.clone(),
    );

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
    let txid = party
        .wallet
        .send(
            party.online,
            recipient_map,
            false,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            Some(sender_endpoint),
        )
        .unwrap()
        .txid;
    assert!(!txid.is_empty());
    let (_, _, sender_batch_transfer) = party.get_test_transfer_sender(&txid);
    let operation_seed = sender_batch_transfer.operation_secret_key.unwrap();
    sender_seed.set(operation_seed.try_into().unwrap()).unwrap();

    // the recipient ACKs and ignores the released TX: nothing is saved or broadcast and the
    // receive waits for the broadcast of the expected TX
    MOCK_BROADCAST_FAILURES.replace(1);
    let refresh_res = rcv_party.refresh_result(None, &[]).unwrap();
    assert_eq!(MOCK_BROADCAST_FAILURES.take(), 1);
    let refreshed = &refresh_res[&receive_data.batch_transfer_idx];
    assert!(refreshed.failure.is_none(), "{:?}", refreshed.failure);
    assert_eq!(
        refreshed.updated_status,
        Some(TransferStatus::WaitingBroadcast)
    );
    let batch_transfer = rcv_party.db_batch_transfer(receive_data.batch_transfer_idx);
    assert_eq!(batch_transfer.txid, Some(txid.clone()));
    let consignment_path = rcv_party.wallet.get_receive_consignment_path(
        &rcv_party.get_test_transfer_recipient(&receive_data.recipient_id),
    );
    assert!(consignment_path.exists());
    let signed_tx_path = consignment_path.with_file_name("rcv_signed.tx");
    assert!(!signed_tx_path.exists());

    // whatever the proxy releases in its place on later refreshes is ignored as well
    for hostile_release in [
        HostileRelease::InvalidBase64,
        HostileRelease::InvalidCiphertext,
        HostileRelease::InvalidHash,
        HostileRelease::InvalidTx,
        HostileRelease::OtherTx,
        HostileRelease::StrippedWitnesses,
    ] {
        *release.lock().unwrap() = hostile_release;
        MOCK_BROADCAST_FAILURES.replace(1);
        let refresh_res = rcv_party.refresh_result(None, &[]).unwrap();
        assert_eq!(MOCK_BROADCAST_FAILURES.take(), 1, "{hostile_release:?}");
        let refreshed = &refresh_res[&receive_data.batch_transfer_idx];
        assert!(
            refreshed.failure.is_none(),
            "{hostile_release:?}: {:?}",
            refreshed.failure
        );
        assert!(refreshed.updated_status.is_none(), "{hostile_release:?}");
        assert!(!signed_tx_path.exists(), "{hostile_release:?}");
    }

    // once the proxy releases the expected TX the recipient gets it by polling, saves it and
    // broadcasts it
    *release.lock().unwrap() = HostileRelease::Untouched;
    let refresh_res = rcv_party.refresh_result(None, &[]).unwrap();
    let refreshed = &refresh_res[&receive_data.batch_transfer_idx];
    assert!(refreshed.failure.is_none(), "{:?}", refreshed.failure);
    assert_eq!(
        refreshed.updated_status,
        Some(TransferStatus::WaitingConfirmations)
    );
    let saved_tx: bitcoin::Transaction =
        bitcoin::consensus::deserialize(&fs::read(&signed_tx_path).unwrap()).unwrap();
    assert_eq!(saved_tx.compute_txid().to_string(), txid);

    // the sender has not refreshed since the send, so the TX that gets mined is the one the
    // recipient broadcast
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::WaitingCounterparty));
    mine(false);
    rcv_party.wait_for_refresh(None);
    assert!(
        rcv_party.check_test_transfer_status_recipient(
            &receive_data.recipient_id,
            TransferStatus::Settled
        )
    );
    // the sender sees the ACK and its TX on-chain, then settles
    party.wait_for_refresh(Some(&asset.asset_id));
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::WaitingConfirmations));
    party.wait_for_refresh(Some(&asset.asset_id));
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::Settled));
}

/// The recipient of a donation whose sender proxy releases something other than its signed TX
/// falls back to the one the consignment carries, broadcasting it instead of waiting for the
/// sender to. Mining is stopped until the receive has been checked in status WaitingConfirmations.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn hostile_sender_proxy_released_tx_donation() {
    initialize();

    let amount: u64 = 66;

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let asset = party.issue_asset_nia(None);

    let receive_data = rcv_party.blind_receive();

    // a donation is not registered on the sender proxy, which releases a TX for it nonetheless
    let release = Arc::new(std::sync::Mutex::new(HostileRelease::OtherTx));
    let sender_seed = Arc::new(std::sync::OnceLock::new());
    let (_server, _mock, sender_endpoint) = released_tx_proxy(
        release.clone(),
        &receive_data.public_key,
        sender_seed.clone(),
    );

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
    let guard = stop_mining();
    let txid = party
        .wallet
        .send(
            party.online,
            recipient_map,
            true,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            Some(sender_endpoint),
        )
        .unwrap()
        .txid;
    assert!(!txid.is_empty());
    let (_, _, sender_batch_transfer) = party.get_test_transfer_sender(&txid);
    let operation_seed = sender_batch_transfer.operation_secret_key.unwrap();
    sender_seed.set(operation_seed.try_into().unwrap()).unwrap();

    // the recipient ACKs, ignores the released TX and broadcasts the one in the consignment
    // instead, which fails the refresh if it cannot be broadcast
    MOCK_BROADCAST_FAILURES.replace(1);
    let refresh_res = rcv_party.refresh_result(None, &[]).unwrap();
    assert_eq!(MOCK_BROADCAST_FAILURES.take(), 0);
    let refreshed = &refresh_res[&receive_data.batch_transfer_idx];
    assert_matches!(refreshed.failure, Some(Error::FailedBroadcast { .. }));
    assert!(refreshed.updated_status.is_none());

    // the next refresh broadcasts it, with nothing saved from the proxy
    let refresh_res = rcv_party.refresh_result(None, &[]).unwrap();
    let refreshed = &refresh_res[&receive_data.batch_transfer_idx];
    assert!(refreshed.failure.is_none(), "{:?}", refreshed.failure);
    assert_eq!(
        refreshed.updated_status,
        Some(TransferStatus::WaitingConfirmations)
    );
    let signed_tx_path = rcv_party
        .wallet
        .get_receive_consignment_path(
            &rcv_party.get_test_transfer_recipient(&receive_data.recipient_id),
        )
        .with_file_name("rcv_signed.tx");
    assert!(!signed_tx_path.exists());

    drop(guard);
    mine(false);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    assert!(
        rcv_party.check_test_transfer_status_recipient(
            &receive_data.recipient_id,
            TransferStatus::Settled
        )
    );
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::Settled));
}

/// A recipient that ACKed a transfer whose sender proxy returned a hostile operation expiration
/// saves no broadcast deadline for it (see `hostile_sender_proxy_expiration`), so it keeps polling
/// the sender proxy and fails the transfer once the proxy reports the operation expired, as the
/// TX can then no longer be released (`v1.0-changes-spec.md` 6.4). Recipient 2 never responds, so
/// the TX is never released and recipient 1 keeps waiting for it.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn hostile_sender_proxy_expiration_can_be_failed() {
    initialize();

    let amount: u64 = 66;
    let retention_grace: u32 = 5;
    MOCK_RETENTION_GRACE.replace(Some(retention_grace));
    MOCK_MIN_RETENTION_GRACE.replace(Some(0));
    // allow the short operation expiration below
    MOCK_CLOCK_SKEW_MARGIN.replace(Some(5));

    let mut party = get_funded_party!();
    let mut rcv_party_1 = get_funded_party!();
    let mut rcv_party_2 = get_funded_party!();

    let asset = party.issue_asset_nia(None);

    // the sender proxy returns the highest expiration whose deadline doesn't overflow on the spot:
    // saving it would overflow the margins added to it by every later check
    let hostile_expiration = i64::MAX - i64::from(retention_grace);
    let (server, _mock) = expires_at_proxy(hostile_expiration.to_string());
    let sender_endpoint = format!("rpc://{}/json-rpc", server.host_with_port());

    let receive_data_1 = rcv_party_1.blind_receive();
    let receive_data_2 = rcv_party_2.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        [&receive_data_1, &receive_data_2]
            .iter()
            .map(|receive_data| Recipient {
                assignment: Assignment::Fungible(amount),
                recipient_id: receive_data.recipient_id.clone(),
                public_key: Some(receive_data.public_key.clone()),
                expiration_timestamp: Some(receive_data.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            })
            .collect(),
    )]);
    let expiration = now().unix_timestamp() + 20;
    let send_result = party
        .wallet
        .send(
            party.online,
            recipient_map,
            false,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            expiration as u64,
            Some(sender_endpoint),
        )
        .unwrap();
    assert!(!send_result.txid.is_empty());

    // recipient 1 ACKs, gets no TX and refuses the expiration the sender proxy returned, so it
    // saves no broadcast deadline
    rcv_party_1.wait_for_refresh(None);
    assert!(rcv_party_1.check_test_transfer_status_recipient(
        &receive_data_1.recipient_id,
        TransferStatus::WaitingBroadcast
    ));
    let batch_transfer = rcv_party_1.db_batch_transfer(receive_data_1.batch_transfer_idx);
    assert_eq!(batch_transfer.broadcast_deadline, None);

    // a further refresh polls the sender proxy again, checking the deadlines that saving the
    // returned expiration would have made overflow, here and on every later refresh
    let refresh_res = rcv_party_1.refresh_result(None, &[]).unwrap();
    let refreshed = &refresh_res[&receive_data_1.batch_transfer_idx];
    assert!(refreshed.failure.is_none());
    assert!(refreshed.updated_status.is_none());

    // before the operation expiration the TX can still be released, so the transfer is kept
    let res = rcv_party_1.fail_transfers(Some(receive_data_1.batch_transfer_idx), false, false);
    assert_matches!(res, Err(Error::CannotFailBatchTransfer));
    assert!(rcv_party_1.check_test_transfer_status_recipient(
        &receive_data_1.recipient_id,
        TransferStatus::WaitingBroadcast
    ));

    // past the operation expiration the sender proxy reports it and the transfer is failed
    let sleep_secs = std::cmp::max(expiration + 2 - now().unix_timestamp(), 0) as u64;
    std::thread::sleep(Duration::from_secs(sleep_secs));
    let refresh_res = rcv_party_1.refresh_result(None, &[]).unwrap();
    let refreshed = &refresh_res[&receive_data_1.batch_transfer_idx];
    assert!(refreshed.failure.is_none());
    assert_eq!(refreshed.updated_status, Some(TransferStatus::Failed));
}

/// A draining proxy refuses the calls starting a new transfer (`-115`): the consignment is posted
/// to another transport endpoint of the invoice if there is one, while an operation cannot start on
/// a draining sender proxy.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn proxy_draining() {
    initialize();

    // some invoices list more than one transport endpoint
    MOCK_MAX_TRANSPORT_ENDPOINTS.replace(Some(2));

    let amount: u64 = 66;

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let asset = party.issue_asset_nia(None);

    let draining = Arc::new(AtomicBool::new(false));
    let (server, _mock) = draining_proxy(draining.clone());
    let draining_endpoint = format!("rpc://{}/json-rpc", server.host_with_port());

    // invoices reserved before the proxy starts draining
    let receive_data_1 =
        rcv_party.blind_receive_with_endpoints(None, vec![draining_endpoint.clone()]);
    let receive_data_2 = rcv_party.blind_receive_with_endpoints(
        None,
        vec![draining_endpoint.clone(), PROXY_ENDPOINT.clone()],
    );
    draining.store(true, Ordering::Relaxed);

    let recipient_map = |receive_data: &ReceiveData, transport_endpoints: Vec<String>| {
        HashMap::from([(
            asset.asset_id.clone(),
            vec![Recipient {
                assignment: Assignment::Fungible(amount),
                recipient_id: receive_data.recipient_id.clone(),
                public_key: Some(receive_data.public_key.clone()),
                expiration_timestamp: Some(receive_data.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints,
            }],
        )])
    };

    // the only recipient proxy is draining: the consignment cannot be posted
    let result = party.send_result(&recipient_map(
        &receive_data_1,
        vec![draining_endpoint.clone()],
    ));
    assert_matches!(result, Err(Error::ProxyDraining));

    // the sender proxy is draining: the operation cannot start
    let recipient_map_2 = recipient_map(
        &receive_data_2,
        vec![draining_endpoint.clone(), PROXY_ENDPOINT.clone()],
    );
    let result = party.wallet.send(
        party.online,
        recipient_map_2.clone(),
        false,
        FEE_RATE,
        MIN_CONFIRMATIONS,
        default_send_expiration(),
        Some(draining_endpoint),
    );
    assert_matches!(result, Err(Error::ProxyDraining));

    // the draining recipient proxy is skipped, the consignment is posted to the other one
    let send_result = party.send_result(&recipient_map_2).unwrap();
    let (transfer, _, _) = party.get_test_transfer_sender(&send_result.txid);
    let tte_data = party.db_transfer_transport_endpoints_data(transfer.idx);
    let used_tte: Vec<_> = tte_data.iter().filter(|(t, _)| t.used).collect();
    assert_eq!(used_tte.len(), 1);
    assert_eq!(used_tte[0].1.endpoint, PROXY_URL);

    // the transfer completes through it
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data_2.recipient_id,
        TransferStatus::WaitingConfirmations
    ));
    assert!(party.check_test_transfer_status_sender(
        &send_result.txid,
        TransferStatus::WaitingConfirmations
    ));
}

/// A proxy accepting fewer media per transfer than the transfer has (`max_media`) is skipped before
/// posting the consignment, trying the other transport endpoints of the invoice, as is one not
/// advertising it; media with the same digest count once.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn proxy_max_media() {
    initialize();

    // some invoices list more than one transport endpoint
    MOCK_MAX_TRANSPORT_ENDPOINTS.replace(Some(2));

    let image_str = ["tests", "qrcode.png"].join(MAIN_SEPARATOR_STR);

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // UDA with 3 media but 2 distinct digests (the 2nd attachment is the same file as the media)
    let asset = party.issue_asset_uda(Some(DETAILS), Some(FILE_STR), vec![&image_str, FILE_STR]);

    let max_media = Arc::new(AtomicUsize::new(1));
    let (server, _mock) = max_media_proxy(max_media.clone());
    let mock_url = format!("http://{}/json-rpc", server.host_with_port());
    let mock_endpoint = format!("rpc://{}/json-rpc", server.host_with_port());

    let recipient_map = |receive_data: &ReceiveData, transport_endpoints: Vec<String>| {
        HashMap::from([(
            asset.asset_id.clone(),
            vec![Recipient {
                assignment: Assignment::NonFungible,
                recipient_id: receive_data.recipient_id.clone(),
                public_key: Some(receive_data.public_key.clone()),
                expiration_timestamp: Some(receive_data.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints,
            }],
        )])
    };

    // the only recipient proxy accepts too few media: the consignment cannot be posted
    let receive_data_1 = rcv_party.blind_receive_with_endpoints(None, vec![mock_endpoint.clone()]);
    let result = party.send_result(&recipient_map(&receive_data_1, vec![mock_endpoint.clone()]));
    assert_matches!(result, Err(Error::ProxyTooManyMedia));

    // the only recipient proxy doesn't advertise max_media: it's skipped as well
    max_media.store(0, Ordering::Relaxed);
    let result = party.send_result(&recipient_map(&receive_data_1, vec![mock_endpoint.clone()]));
    assert_matches!(result, Err(Error::NoValidTransportEndpoint));
    max_media.store(1, Ordering::Relaxed);

    // the proxy accepting too few media is skipped, the consignment is posted to the other one
    let endpoints = vec![mock_endpoint.clone(), PROXY_ENDPOINT.clone()];
    let receive_data_2 = rcv_party.blind_receive_with_endpoints(None, endpoints.clone());
    let send_result = party
        .send_result(&recipient_map(&receive_data_2, endpoints))
        .unwrap();
    let (transfer, _, _) = party.get_test_transfer_sender(&send_result.txid);
    let tte_data = party.db_transfer_transport_endpoints_data(transfer.idx);
    let used_tte: Vec<_> = tte_data.iter().filter(|(t, _)| t.used).collect();
    assert_eq!(used_tte.len(), 1);
    assert_eq!(used_tte[0].1.endpoint, PROXY_URL);

    // the transfer completes through it, with all the media
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    mine(false);
    rcv_party.wait_for_transfer_status_recipient(
        None,
        &receive_data_2.recipient_id,
        TransferStatus::Settled,
    );
    party.wait_for_refresh(Some(&asset.asset_id));
    let uda_assets = rcv_party.list_assets(&[AssetSchema::Uda]).uda.unwrap();
    let token = uda_assets[0].token.as_ref().unwrap();
    assert!(token.media.is_some());
    assert_eq!(token.attachments.len(), 2);

    // a proxy accepting exactly the distinct media of the transfer is used
    max_media.store(2, Ordering::Relaxed);
    let receive_data_3 = party.blind_receive_with_endpoints(None, vec![mock_endpoint.clone()]);
    let send_result = rcv_party
        .send_result(&recipient_map(&receive_data_3, vec![mock_endpoint]))
        .unwrap();
    let (transfer, _, _) = rcv_party.get_test_transfer_sender(&send_result.txid);
    let tte_data = rcv_party.db_transfer_transport_endpoints_data(transfer.idx);
    let used_tte: Vec<_> = tte_data.iter().filter(|(t, _)| t.used).collect();
    assert_eq!(used_tte.len(), 1);
    assert_eq!(used_tte[0].1.endpoint, mock_url);
    party.wait_for_refresh(None);
    rcv_party.wait_for_refresh(Some(&asset.asset_id));
    assert!(party.check_test_transfer_status_recipient(
        &receive_data_3.recipient_id,
        TransferStatus::WaitingConfirmations
    ));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn receive_multiple_allocations_refused() {
    initialize();

    let amount_1: u64 = 100;
    let amount_2: u64 = 50;
    // the second send pays its invoice 2 allocations: 1 of the requested amount minus 1, plus 1
    let spam: (u16, u64) = (1, 1);

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_noutxo_party!();
    let mut rcv_party_2 = get_funded_party!();

    // prepare UTXOs
    rcv_party.create_utxos(false, Some(1), None, FEE_RATE, None);

    // issue
    let asset = party.issue_asset_nia(Some(&[AMOUNT]));
    let asset_id = asset.asset_id.as_str();

    // a send paying the invoice a single allocation is accepted
    let receive_data_1 = rcv_party.blind_receive();
    send_to_blind_and_settle(
        &mut party,
        &mut rcv_party,
        asset_id,
        &receive_data_1,
        Assignment::Fungible(amount_1),
    );

    // a send paying the invoice more than one allocation is refused
    let receive_data_2 = rcv_party.blind_receive();
    MOCK_SPAM_RECIPIENT_ASSIGNMENTS.replace(Some(spam));
    send_to_blind_refused(
        &mut party,
        &mut rcv_party,
        asset_id,
        &receive_data_2,
        Assignment::Fungible(amount_2),
    );
    assert!(MOCK_SPAM_RECIPIENT_ASSIGNMENTS.take().is_none());

    // the sender gets its allocation back, the receiving UTXO only holds the first allocation
    assert_eq!(
        party.get_asset_balance(asset_id).spendable,
        AMOUNT - amount_1
    );
    assert_eq!(rcv_party.get_asset_balance(asset_id).spendable, amount_1);
    assert_eq!(single_colored_utxo_allocations(&mut rcv_party).len(), 1);

    // and it can be spent
    let receive_data_3 = rcv_party_2.blind_receive();
    send_to_blind_and_settle(
        &mut rcv_party,
        &mut rcv_party_2,
        asset_id,
        &receive_data_3,
        Assignment::Fungible(amount_1),
    );
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn receive_hidden_multiple_allocations_refused() {
    initialize();

    let amount: u64 = 50;
    // the send pays its invoice 3 allocations, listing the 2 extra ones as spent in the bundle
    // input map, by a transition the consignment doesn't carry
    let spam: (u16, u64) = (2, 1);

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // issue
    let asset = party.issue_asset_nia(Some(&[AMOUNT]));
    let asset_id = asset.asset_id.as_str();

    // the extra allocations are counted, as only the inputs of the known transitions are spent
    let receive_data = rcv_party.blind_receive();
    MOCK_SPAM_RECIPIENT_ASSIGNMENTS.replace(Some(spam));
    MOCK_SPAM_HIDDEN_SPENDS.replace(Some(()));
    send_to_blind_refused(
        &mut party,
        &mut rcv_party,
        asset_id,
        &receive_data,
        Assignment::Fungible(amount),
    );
    assert!(MOCK_SPAM_RECIPIENT_ASSIGNMENTS.take().is_none());
    assert!(MOCK_SPAM_HIDDEN_SPENDS.take().is_none());

    // the sender gets its allocation back, the receiver doesn't get the asset
    assert_eq!(party.get_asset_balance(asset_id).spendable, AMOUNT);
    assert_matches!(
        rcv_party.get_asset_balance_result(asset_id),
        Err(Error::AssetNotFound { .. })
    );
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn utxo_freeze_limit() {
    initialize();

    // a low limit, to check it with a few allocations
    let max_allocations: usize = 2;
    MOCK_MAX_UTXO_ASSET_ALLOCATIONS.replace(Some(max_allocations));
    let amount: u64 = 100;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_noutxo_party!();
    let mut rcv_party_2 = get_funded_party!();

    // prepare UTXOs
    rcv_party.create_utxos(false, Some(1), None, FEE_RATE, None);

    // issue
    let asset = party.issue_asset_nia(Some(&[AMOUNT]));
    let asset_id = asset.asset_id.as_str();

    // paying the only UTXO of the receiver up to the limit is accepted
    for _ in 0..max_allocations {
        send_and_settle(
            &mut party,
            &mut rcv_party,
            asset_id,
            Assignment::Fungible(amount),
        );
    }
    assert_eq!(
        single_colored_utxo_allocations(&mut rcv_party).len(),
        max_allocations
    );

    // no invoice can be made for one allocation more
    assert_matches!(
        rcv_party.blind_receive_result(),
        Err(Error::InsufficientAllocationSlots)
    );

    // paying it one allocation more, through an invoice made with a higher limit, is refused
    MOCK_MAX_UTXO_ASSET_ALLOCATIONS.replace(Some(max_allocations + 1));
    let receive_data = rcv_party.blind_receive();
    MOCK_MAX_UTXO_ASSET_ALLOCATIONS.replace(Some(max_allocations));
    send_to_blind_refused(
        &mut party,
        &mut rcv_party,
        asset_id,
        &receive_data,
        Assignment::Fungible(amount),
    );
    assert_eq!(
        single_colored_utxo_allocations(&mut rcv_party).len(),
        max_allocations
    );

    // and the UTXO can be spent
    let total = amount * max_allocations as u64;
    assert_eq!(rcv_party.get_asset_balance(asset_id).spendable, total);
    send_and_settle(
        &mut rcv_party,
        &mut rcv_party_2,
        asset_id,
        Assignment::Fungible(total),
    );
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn receive_max_allocations_per_utxo() {
    initialize();

    let max_allocations: u32 = 3;
    let amount: u64 = 100;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_noutxo_party!();
    rcv_party.set_max_allocations_per_utxo(max_allocations);

    // prepare UTXOs
    rcv_party.create_utxos(false, Some(1), None, FEE_RATE, None);

    // issue
    let asset = party.issue_asset_nia(Some(&[AMOUNT]));
    let asset_id = asset.asset_id.as_str();

    // the only UTXO of the receiver is filled up to the limit, the last slot by an invoice
    for _ in 0..max_allocations - 1 {
        send_and_settle(
            &mut party,
            &mut rcv_party,
            asset_id,
            Assignment::Fungible(amount),
        );
    }
    let receive_data = rcv_party.blind_receive();
    assert_matches!(
        rcv_party.blind_receive_result(),
        Err(Error::InsufficientAllocationSlots)
    );

    // paying the invoice once the setting has been lowered is refused
    rcv_party.set_max_allocations_per_utxo(max_allocations - 1);
    send_to_blind_refused(
        &mut party,
        &mut rcv_party,
        asset_id,
        &receive_data,
        Assignment::Fungible(amount),
    );
    assert_eq!(
        single_colored_utxo_allocations(&mut rcv_party).len(),
        max_allocations as usize - 1
    );

    // with the setting raised again, the last slot can be paid
    rcv_party.set_max_allocations_per_utxo(max_allocations);
    send_and_settle(
        &mut party,
        &mut rcv_party,
        asset_id,
        Assignment::Fungible(amount),
    );
    assert_eq!(
        single_colored_utxo_allocations(&mut rcv_party).len(),
        max_allocations as usize
    );
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn receive_counts_unpaid_invoices() {
    initialize();

    let max_allocations: u32 = 3;
    let amount: u64 = 100;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_noutxo_party!();
    rcv_party.set_max_allocations_per_utxo(max_allocations);

    // prepare UTXOs
    rcv_party.create_utxos(false, Some(1), None, FEE_RATE, None);

    // issue
    let asset = party.issue_asset_nia(Some(&[AMOUNT]));
    let asset_id = asset.asset_id.as_str();

    // the only UTXO of the receiver holds an allocation and two unpaid invoices
    send_and_settle(
        &mut party,
        &mut rcv_party,
        asset_id,
        Assignment::Fungible(amount),
    );
    let receive_data_1 = rcv_party.blind_receive();
    let receive_data_2 = rcv_party.blind_receive();
    let receive_utxo = |party: &SinglesigParty, receive_data: &ReceiveData| {
        let transfer = party.get_test_transfer_recipient(&receive_data.recipient_id);
        party.get_test_transfer_data(&transfer).0.receive_utxo
    };
    assert_eq!(
        receive_utxo(&rcv_party, &receive_data_1),
        receive_utxo(&rcv_party, &receive_data_2)
    );

    // with the setting lowered, paying the second invoice is refused, as the first one still holds
    // its slot
    rcv_party.set_max_allocations_per_utxo(max_allocations - 1);
    send_to_blind_refused(
        &mut party,
        &mut rcv_party,
        asset_id,
        &receive_data_2,
        Assignment::Fungible(amount),
    );

    // the refused invoice freed its slot, so the first one is paid
    send_to_blind_and_settle(
        &mut party,
        &mut rcv_party,
        asset_id,
        &receive_data_1,
        Assignment::Fungible(amount),
    );
    assert_eq!(
        single_colored_utxo_allocations(&mut rcv_party).len(),
        max_allocations as usize - 1
    );
}
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn change_respects_invoice_slots() {
    initialize();

    let max_allocations: u32 = 3;
    let amount: u64 = 100;
    // tiny UTXOs, so that sending leaves no BTC change and the RGB change goes to an existing UTXO
    let utxo_size: u32 = 500;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_noutxo_party!();
    rcv_party.set_max_allocations_per_utxo(max_allocations);
    let mut rcv_party_2 = get_funded_party!();

    // prepare UTXOs
    rcv_party.create_utxos(false, Some(2), Some(utxo_size), FEE_RATE, None);

    // issue
    let asset = party.issue_asset_nia(Some(&[AMOUNT]));
    let asset_id = asset.asset_id.as_str();

    // the receiver gets 3 allocations, on its 2 UTXOs (each invoice goes to the one holding fewer)
    for _ in 0..3 {
        send_and_settle(
            &mut party,
            &mut rcv_party,
            asset_id,
            Assignment::Fungible(amount),
        );
    }

    // an invoice goes on the UTXO holding a single allocation (U), which can't be spent while it's
    // unpaid, leaving the other one (S), holding 2, to be spent
    let receive_data = rcv_party.blind_receive();
    let transfer = rcv_party.get_test_transfer_recipient(&receive_data.recipient_id);
    let utxo_u = rcv_party
        .get_test_transfer_data(&transfer)
        .0
        .receive_utxo
        .unwrap();
    assert_eq!(utxo_num_allocations(&mut rcv_party, &utxo_u), Some(1));

    // sending spends S, moving its 2 allocations to the RGB change (the change and the allocation
    // not needed), which can't both go to U, as with the slot reserved by the invoice it would then
    // exceed the limit, and there's no other UTXO
    let receive_data_2 = rcv_party_2.blind_receive();
    let recipient_map = blind_recipient_map(asset_id, &receive_data_2, Assignment::Fungible(1));
    let result = rcv_party.send_result(&recipient_map);
    assert_matches!(result, Err(Error::InsufficientAllocationSlots));

    // with another UTXO the RGB change goes there
    rcv_party.create_utxos(false, Some(1), None, FEE_RATE, None);
    let txid = rcv_party.send_result(&recipient_map).unwrap().txid;
    let (transfer, _, _) = rcv_party.get_test_transfer_sender(&txid);
    let (transfer_data, _) = rcv_party.get_test_transfer_data(&transfer);
    let [utxo_change]: [Outpoint; 1] = transfer_data.change_utxos.try_into().unwrap();
    assert_ne!(utxo_change, utxo_u);
    rcv_party_2.wait_for_refresh(None);
    rcv_party.wait_for_refresh(Some(asset_id));
    mine(false);
    rcv_party_2.wait_for_refresh(None);
    rcv_party.wait_for_transfer_status_sender(Some(asset_id), &txid, TransferStatus::Settled);

    // and the invoice can still be paid
    send_to_blind_and_settle(
        &mut party,
        &mut rcv_party,
        asset_id,
        &receive_data,
        Assignment::Fungible(amount),
    );
    assert_eq!(utxo_num_allocations(&mut rcv_party, &utxo_u), Some(2));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn receive_processed_again_counted_once() {
    initialize();

    let max_allocations: u32 = 2;
    let amount: u64 = 100;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_noutxo_party!();
    rcv_party.set_max_allocations_per_utxo(max_allocations);

    // prepare UTXOs
    rcv_party.create_utxos(false, Some(1), None, FEE_RATE, None);

    // issue
    let asset = party.issue_asset_nia(Some(&[AMOUNT]));
    let asset_id = asset.asset_id.as_str();

    // the only UTXO of the receiver holds an allocation and an invoice taking its last slot
    send_and_settle(
        &mut party,
        &mut rcv_party,
        asset_id,
        Assignment::Fungible(amount),
    );
    let receive_data = rcv_party.blind_receive();

    // the consignment paying the invoice is processed but not ACKed, as by a watch-only multisig
    // wallet while the cosigners haven't decided yet: the transfer keeps waiting for the
    // counterparty, with its allocation saved
    let recipient_map = blind_recipient_map(asset_id, &receive_data, Assignment::Fungible(amount));
    let txid = party.send_result(&recipient_map).unwrap().txid;
    MOCK_HUB_ACCEPT_PENDING.replace(Some(()));
    let refresh_result = rcv_party.refresh_result(None, &[]).unwrap();
    assert!(refresh_result.values().all(|r| r.failure.is_none()));
    assert!(MOCK_HUB_ACCEPT_PENDING.take().is_none());
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data.recipient_id,
        TransferStatus::WaitingCounterparty
    ));

    // processing it again doesn't count the saved allocation on top of the one it pays
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(None);
    mine(false);
    rcv_party.wait_for_transfer_status_recipient(
        None,
        &receive_data.recipient_id,
        TransferStatus::Settled,
    );
    party.wait_for_transfer_status_sender(None, &txid, TransferStatus::Settled);

    // the allocation is saved once
    assert_eq!(
        single_colored_utxo_allocations(&mut rcv_party).len(),
        max_allocations as usize
    );
    assert_eq!(
        rcv_party.get_asset_balance(asset_id).settled,
        amount * max_allocations as u64
    );
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn utxo_freeze_concurrent_receives() {
    initialize();

    // a UTXO can hold a single allocation: either transfer fits on it, both together don't
    // (the limit is lowered once the invoices are made, as it would prevent the second one)
    MOCK_MAX_UTXO_ASSET_ALLOCATIONS.replace(Some(2));
    let amount: u64 = 50;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_noutxo_party!();

    // prepare UTXOs
    rcv_party.create_utxos(false, Some(1), None, FEE_RATE, None);

    // issue, on two UTXOs, so that two transfers can be pending at the same time
    let asset = party.issue_asset_nia(Some(&[AMOUNT, AMOUNT]));
    let asset_id = asset.asset_id.as_str();

    // two invoices on the victim's only UTXO
    let receive_data_1 = rcv_party.blind_receive();
    let receive_data_2 = rcv_party.blind_receive();
    let rcv_transfer_1 = rcv_party.get_test_transfer_recipient(&receive_data_1.recipient_id);
    let rcv_transfer_2 = rcv_party.get_test_transfer_recipient(&receive_data_2.recipient_id);
    assert_eq!(
        rcv_party
            .get_test_transfer_data(&rcv_transfer_1)
            .0
            .receive_utxo,
        rcv_party
            .get_test_transfer_data(&rcv_transfer_2)
            .0
            .receive_utxo
    );

    // both transfers are sent before the victim refreshes
    let mut txids = vec![];
    for receive_data in [&receive_data_1, &receive_data_2] {
        let recipient_map =
            blind_recipient_map(asset_id, receive_data, Assignment::Fungible(amount));
        txids.push(party.send_result(&recipient_map).unwrap().txid);
    }
    assert_ne!(txids[0], txids[1]);

    // the victim processes both in the same refresh: the unpaid invoice of the other one counts
    // against the first one, which is refused, freeing the slot for the second one, accepted
    MOCK_MAX_UTXO_ASSET_ALLOCATIONS.replace(Some(1));
    rcv_party.refresh_result(None, &[]).unwrap();
    let statuses: Vec<TransferStatus> = [&receive_data_1, &receive_data_2]
        .iter()
        .map(|rd| {
            let transfer = rcv_party.get_test_transfer_recipient(&rd.recipient_id);
            rcv_party.get_test_transfer_data(&transfer).0.status
        })
        .collect();
    assert_eq!(
        statuses
            .iter()
            .filter(|s| **s == TransferStatus::WaitingConfirmations)
            .count(),
        1
    );
    assert_eq!(
        statuses
            .iter()
            .filter(|s| **s == TransferStatus::Failed)
            .count(),
        1
    );

    // the accepted transfer settles, the refused one fails for the sender too
    party.wait_for_refresh(Some(asset_id));
    mine(false);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(asset_id));
    let (accepted, refused) = if statuses[0] == TransferStatus::Failed {
        (1, 0)
    } else {
        (0, 1)
    };
    assert!(party.check_test_transfer_status_sender(&txids[accepted], TransferStatus::Settled));
    assert!(party.check_test_transfer_status_sender(&txids[refused], TransferStatus::Failed));
    assert_eq!(single_colored_utxo_allocations(&mut rcv_party).len(), 1);
    assert_eq!(rcv_party.get_asset_balance(asset_id).settled, amount);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn utxo_allocations_limit_across_inputs() {
    utxo_allocations_limit_across_inputs_impl(10);
}

#[cfg(feature = "electrum")]
#[test]
#[ignore = "should be executed alone for performance reasons"]
#[parallel]
fn utxo_allocations_limit_across_inputs_full() {
    utxo_allocations_limit_across_inputs_impl(u16::MAX);
}

// check coin selection skips a UTXO that would make a send move more allocations of an asset than
// `max_allocations`, mocking the limit when lower than the real one
#[cfg(feature = "electrum")]
fn utxo_allocations_limit_across_inputs_impl(max_allocations: u16) {
    initialize();

    // UTXOs are filled by paying invoices many allocations
    MOCK_ACCEPT_MULTIPLE_ALLOCATIONS.replace(true);

    if max_allocations as usize != MAX_UTXO_ASSET_ALLOCATIONS {
        MOCK_MAX_UTXO_ASSET_ALLOCATIONS.replace(Some(max_allocations as usize));
    }
    // two UTXOs, each holding half of the allocations that can be spent plus one, so that each can
    // be spent alone but not together, and one with a single allocation of a larger amount
    let spam: (u16, u64) = (max_allocations / 2, 1);
    let amount_a: u64 = 33_000;
    let amount_b: u64 = 34_000;
    let amount_c: u64 = 50_000;
    // more than A holds, so that a second UTXO is needed
    let amount_send: u64 = 40_000;

    // wallets
    let mut party = get_funded_party!();
    // allowing as many allocations per UTXO as a bundle can spend
    let mut rcv_party = get_funded_noutxo_party!();
    rcv_party.set_max_allocations_per_utxo(u32::MAX);
    let mut rcv_party_2 = get_funded_party!();

    // prepare UTXOs
    rcv_party.create_utxos(false, Some(3), None, FEE_RATE, None);

    // issue
    let asset = party.issue_asset_nia(Some(&[amount_a + amount_b + amount_c + AMOUNT]));
    let asset_id = asset.asset_id.as_str();

    // fill the victim's UTXOs, each invoice going to a different one
    let mut receive_utxos = vec![];
    for (amount, spam) in [
        (amount_a, Some(spam)),
        (amount_b, Some(spam)),
        (amount_c, None),
    ] {
        let receive_data = rcv_party.blind_receive();
        let transfer = rcv_party.get_test_transfer_recipient(&receive_data.recipient_id);
        receive_utxos.push(rcv_party.get_test_transfer_data(&transfer).0.receive_utxo);
        MOCK_SPAM_RECIPIENT_ASSIGNMENTS.replace(spam);
        send_to_blind_and_settle(
            &mut party,
            &mut rcv_party,
            asset_id,
            &receive_data,
            Assignment::Fungible(amount),
        );
        assert!(MOCK_SPAM_RECIPIENT_ASSIGNMENTS.take().is_none());
    }
    assert_eq!(
        receive_utxos.iter().collect::<HashSet<_>>().len(),
        receive_utxos.len()
    );
    let unspents = rcv_party.list_unspents(true);
    let mut allocations: Vec<(u64, usize)> = unspents
        .iter()
        .filter(|u| !u.rgb_allocations.is_empty())
        .map(|u| {
            let sum = u
                .rgb_allocations
                .iter()
                .map(|a| a.assignment.main_amount())
                .sum();
            (sum, u.rgb_allocations.len())
        })
        .collect();
    allocations.sort();
    let num_spam = spam.0 as usize + 1;
    assert_eq!(
        allocations,
        vec![(amount_a, num_spam), (amount_b, num_spam), (amount_c, 1)]
    );
    assert!(2 * num_spam > max_allocations as usize);

    // UTXOs are selected by ascending amount, but B would make the send move more allocations than
    // a bundle can spend, so it's skipped and A and C are selected
    let receive_data = rcv_party_2.blind_receive();
    send_to_blind_and_settle(
        &mut rcv_party,
        &mut rcv_party_2,
        asset_id,
        &receive_data,
        Assignment::Fungible(amount_send),
    );
    assert_eq!(rcv_party_2.get_asset_balance(asset_id).settled, amount_send);

    // B is untouched
    let utxo_b = receive_utxos[1].clone().unwrap();
    let unspents = rcv_party.list_unspents(true);
    let unspent_b = unspents
        .iter()
        .find(|u| u.utxo.outpoint == utxo_b)
        .expect("UTXO B should be unspent");
    assert_eq!(unspent_b.rgb_allocations.len(), num_spam);
}

// check the UTXOs selected for an asset count for the other assets of the operation, with the
// inputs of asset X selected before the ones of asset Y if `x_first` (assets are selected by
// ascending asset ID), after them otherwise
#[cfg(feature = "electrum")]
fn utxo_allocations_limit_across_assets_impl(x_first: bool) {
    initialize();

    // UTXOs are filled by paying invoices many allocations
    MOCK_ACCEPT_MULTIPLE_ALLOCATIONS.replace(true);

    // a low limit, to check it without u16::MAX allocations
    let max_allocations: u16 = 10;
    MOCK_MAX_UTXO_ASSET_ALLOCATIONS.replace(Some(max_allocations as usize));
    let amount_x: u64 = 100;
    // 6 allocations of asset Y on each of 2 UTXOs: either fits the limit, both together don't
    let amount_y_1: u64 = 60;
    let spam_y_1: (u16, u64) = (5, 10);
    let amount_y_2: u64 = 30;
    let spam_y_2: (u16, u64) = (5, 5);
    let amount_y_send: u64 = 50;

    // wallets
    let mut party = get_funded_party!();
    // allowing as many allocations per UTXO as a bundle can spend
    let mut rcv_party = get_funded_noutxo_party!();
    rcv_party.set_max_allocations_per_utxo(u32::MAX);
    let mut rcv_party_2 = get_funded_party!();

    // prepare UTXOs
    rcv_party.create_utxos(false, Some(1), None, FEE_RATE, None);

    // issue, assigning the roles of X and Y by asset ID
    let asset_1 = party.issue_asset_nia(Some(&[AMOUNT]));
    let asset_2 = party.issue_asset_nia(Some(&[AMOUNT]));
    let (asset_first, asset_second) = if asset_1.asset_id < asset_2.asset_id {
        (asset_1, asset_2)
    } else {
        (asset_2, asset_1)
    };
    let (asset_x, asset_y) = if x_first {
        (asset_first, asset_second)
    } else {
        (asset_second, asset_first)
    };
    let asset_x_id = asset_x.asset_id.as_str();
    let asset_y_id = asset_y.asset_id.as_str();

    // UTXO 1 (the victim's only one for now) gets asset X and 6 allocations of asset Y
    let receive_data = rcv_party.blind_receive();
    send_to_blind_and_settle(
        &mut party,
        &mut rcv_party,
        asset_x_id,
        &receive_data,
        Assignment::Fungible(amount_x),
    );
    let receive_data = rcv_party.blind_receive();
    MOCK_SPAM_RECIPIENT_ASSIGNMENTS.replace(Some(spam_y_1));
    send_to_blind_and_settle(
        &mut party,
        &mut rcv_party,
        asset_y_id,
        &receive_data,
        Assignment::Fungible(amount_y_1),
    );
    assert!(MOCK_SPAM_RECIPIENT_ASSIGNMENTS.take().is_none());
    let utxo_1 = single_colored_utxo_allocations(&mut rcv_party);
    assert_eq!(utxo_1.len(), spam_y_1.0 as usize + 2);

    // UTXO 2 gets 6 allocations of asset Y, with a smaller total
    rcv_party.create_utxos(false, Some(1), None, FEE_RATE, None);
    let receive_data = rcv_party.blind_receive();
    let transfer = rcv_party.get_test_transfer_recipient(&receive_data.recipient_id);
    let utxo_2 = rcv_party
        .get_test_transfer_data(&transfer)
        .0
        .receive_utxo
        .unwrap();
    MOCK_SPAM_RECIPIENT_ASSIGNMENTS.replace(Some(spam_y_2));
    send_to_blind_and_settle(
        &mut party,
        &mut rcv_party,
        asset_y_id,
        &receive_data,
        Assignment::Fungible(amount_y_2),
    );
    assert!(MOCK_SPAM_RECIPIENT_ASSIGNMENTS.take().is_none());

    // send both assets: if X selects UTXO 1 first, which also holds 6 allocations of Y, Y then
    // skips UTXO 2 (the one with the smaller total), which would take the allocations of Y moved
    // by the operation past the limit, UTXO 1 being enough; if Y selects first, UTXO 2 isn't
    // enough and makes it skip UTXO 1, so Y retries from the UTXO with the most, selecting UTXO 1
    // only
    let receive_data_x = rcv_party_2.blind_receive();
    let receive_data_y = rcv_party_2.blind_receive();
    let mut recipient_map =
        blind_recipient_map(asset_x_id, &receive_data_x, Assignment::Fungible(amount_x));
    recipient_map.extend(blind_recipient_map(
        asset_y_id,
        &receive_data_y,
        Assignment::Fungible(amount_y_send),
    ));
    let txid = rcv_party.send_result(&recipient_map).unwrap().txid;
    rcv_party_2.wait_for_refresh(None);
    rcv_party.wait_for_refresh(None);
    mine(false);
    rcv_party_2.wait_for_refresh(None);
    rcv_party.wait_for_transfer_status_sender(None, &txid, TransferStatus::Settled);
    assert_eq!(rcv_party_2.get_asset_balance(asset_x_id).settled, amount_x);
    assert_eq!(
        rcv_party_2.get_asset_balance(asset_y_id).settled,
        amount_y_send
    );

    // UTXO 2 is untouched
    let unspents = rcv_party.list_unspents(true);
    let unspent_2 = unspents
        .iter()
        .find(|u| u.utxo.outpoint == utxo_2)
        .expect("UTXO 2 should be unspent");
    assert_eq!(unspent_2.rgb_allocations.len(), spam_y_2.0 as usize + 1);
}

#[cfg(feature = "electrum")]
#[test]
#[ignore = "should be executed alone for performance reasons"]
#[parallel]
fn send_many_allocations_full() {
    initialize();

    // UTXOs are filled by paying invoices many allocations
    MOCK_ACCEPT_MULTIPLE_ALLOCATIONS.replace(true);

    // many allocations on a single UTXO, each one moved by its own transition when the UTXO is
    // spent: with at least 104 bytes (input and consumer entry) for each of them, the RGB data
    // would exceed the MAX_VEC_SIZE bytes the global map of a PSBT can take to be parsed back
    let spam: (u16, u64) = (40_000, 1);
    let amount: u64 = 50_000;

    // wallets
    let mut party = get_funded_party!();
    // allowing as many allocations per UTXO as a bundle can spend
    let mut rcv_party = get_funded_noutxo_party!();
    rcv_party.set_max_allocations_per_utxo(u32::MAX);
    let mut rcv_party_2 = get_funded_party!();

    // prepare UTXOs
    rcv_party.create_utxos(false, Some(1), None, FEE_RATE, None);

    // issue
    let asset = party.issue_asset_nia(Some(&[AMOUNT + amount]));
    let asset_id = asset.asset_id.as_str();

    // fill the victim's UTXO
    let receive_data = rcv_party.blind_receive();
    MOCK_SPAM_RECIPIENT_ASSIGNMENTS.replace(Some(spam));
    send_to_blind_and_settle(
        &mut party,
        &mut rcv_party,
        asset_id,
        &receive_data,
        Assignment::Fungible(amount),
    );
    assert!(MOCK_SPAM_RECIPIENT_ASSIGNMENTS.take().is_none());
    assert_eq!(
        single_colored_utxo_allocations(&mut rcv_party).len(),
        spam.0 as usize + 1
    );

    // sending from it works, as the RGB data are removed from the PSBT once committed: the
    // allocation sent is the one needed, all the others are moved to the change
    let receive_data = rcv_party_2.blind_receive();
    send_to_blind_and_settle(
        &mut rcv_party,
        &mut rcv_party_2,
        asset_id,
        &receive_data,
        Assignment::Fungible(1),
    );
    assert_eq!(rcv_party_2.get_asset_balance(asset_id).settled, 1);
    assert_eq!(rcv_party.get_asset_balance(asset_id).spendable, amount - 1);
    assert_eq!(
        single_colored_utxo_allocations(&mut rcv_party).len(),
        spam.0 as usize
    );
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn utxo_allocations_limit_across_assets_x_first() {
    utxo_allocations_limit_across_assets_impl(true);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn utxo_allocations_limit_across_assets_y_first() {
    utxo_allocations_limit_across_assets_impl(false);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn broadcast_legacy_signed_psbt() {
    initialize();

    let amount: u64 = 66;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // issue
    let asset = party.issue_asset_nia(None);
    let asset_id = asset.asset_id.as_str();

    // send, keeping the signed PSBT
    let receive_data = rcv_party.blind_receive();
    let recipient_map = blind_recipient_map(asset_id, &receive_data, Assignment::Fungible(amount));
    let begin = party.send_begin_result(&recipient_map).unwrap();
    let signed_psbt = party.wallet.sign_psbt(begin.psbt, None).unwrap();
    let txid = party
        .wallet
        .send_end(party.online, signed_psbt.clone())
        .unwrap()
        .txid;

    // the signed TX is saved to broadcast it, not the signed PSBT
    let transfer_dir = party.wallet.get_transfer_dir(&txid);
    let signed_tx_path = transfer_dir.join("signed.tx");
    let signed_psbt_path = transfer_dir.join("signed.psbt");
    assert!(signed_tx_path.exists());
    assert!(!signed_psbt_path.exists());

    // a transfer created by a previous version, which saved the signed PSBT, is still broadcast
    fs::remove_file(&signed_tx_path).unwrap();
    fs::write(&signed_psbt_path, &signed_psbt).unwrap();
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(asset_id));
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::WaitingConfirmations));
    mine(false);
    rcv_party.wait_for_transfer_status_recipient(
        None,
        &receive_data.recipient_id,
        TransferStatus::Settled,
    );
    party.wait_for_transfer_status_sender(Some(asset_id), &txid, TransferStatus::Settled);
}
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn change_utxo_allocations_limit() {
    change_utxo_allocations_limit_impl(10);
}

#[cfg(feature = "electrum")]
#[test]
#[ignore = "should be executed alone for performance reasons"]
#[parallel]
fn change_utxo_allocations_limit_full() {
    change_utxo_allocations_limit_impl(MAX_UTXO_ASSET_ALLOCATIONS);
}

// check an existing UTXO isn't used as change if the allocations moved to the change would take it
// past `max_allocations`, mocking the limit when lower than the real one
#[cfg(feature = "electrum")]
fn change_utxo_allocations_limit_impl(max_allocations: usize) {
    initialize();

    // UTXOs are filled by paying invoices many allocations
    MOCK_ACCEPT_MULTIPLE_ALLOCATIONS.replace(true);

    if max_allocations != MAX_UTXO_ASSET_ALLOCATIONS {
        MOCK_MAX_UTXO_ASSET_ALLOCATIONS.replace(Some(max_allocations));
    }
    // UTXO S (rcv_party) is prepared with the max number of allocations that can be spent: 1 with
    // amount 100, the others with amount 2 (so spending 1 produces a change of 1); the sender pays
    // all of its allocation, as a transition assigns at most u16::MAX allocations of a type, which
    // leaves none for a change
    let spam: (u16, u64) = (max_allocations as u16 - 1, 2);
    let amount_s: u64 = spam.0 as u64 * spam.1 + 100;
    // UTXO D (rcv_party) holds a single allocation, larger than what S holds, so that S is
    // selected first when spending
    let amount_d: u64 = 1_000_000;
    // tiny UTXOs, so that sending from S leaves no BTC change and the RGB change goes to D
    let utxo_size: u32 = 500;

    // wallets
    let mut party = get_funded_party!();
    // allowing as many allocations per UTXO as a bundle can spend
    let mut rcv_party = get_funded_noutxo_party!();
    rcv_party.set_max_allocations_per_utxo(u32::MAX);
    let mut rcv_party_2 = get_funded_party!();

    // prepare UTXOs
    rcv_party.create_utxos(false, Some(2), Some(utxo_size), FEE_RATE, None);

    // issue
    let asset = party.issue_asset_nia(Some(&[amount_d + amount_s]));
    let asset_id = asset.asset_id.as_str();

    // D gets its allocation, then S gets its many ones (the second invoice is on the other UTXO,
    // as D already holds an allocation)
    let receive_data_d = rcv_party.blind_receive();
    send_to_blind_and_settle(
        &mut party,
        &mut rcv_party,
        asset_id,
        &receive_data_d,
        Assignment::Fungible(amount_d),
    );
    let receive_data_s = rcv_party.blind_receive();
    MOCK_SPAM_RECIPIENT_ASSIGNMENTS.replace(Some(spam));
    send_to_blind_and_settle(
        &mut party,
        &mut rcv_party,
        asset_id,
        &receive_data_s,
        Assignment::Fungible(amount_s),
    );
    assert!(MOCK_SPAM_RECIPIENT_ASSIGNMENTS.take().is_none());
    let utxo_of = |party: &SinglesigParty, receive_data: &ReceiveData| {
        let transfer = party.get_test_transfer_recipient(&receive_data.recipient_id);
        party
            .get_test_transfer_data(&transfer)
            .0
            .receive_utxo
            .unwrap()
    };
    let utxo_d = utxo_of(&rcv_party, &receive_data_d);
    let utxo_s = utxo_of(&rcv_party, &receive_data_s);
    assert_ne!(utxo_d, utxo_s);
    assert_eq!(utxo_num_allocations(&mut rcv_party, &utxo_d), Some(1));
    assert_eq!(
        utxo_num_allocations(&mut rcv_party, &utxo_s),
        Some(max_allocations)
    );

    // sending 1 spends S, moving its change plus all other allocations (extra) to the RGB change,
    // which can't go to D, as the TX has no BTC change and D would then hold more allocations than
    // can be spent, and there's no other UTXO for it
    let receive_data = rcv_party_2.blind_receive();
    let recipient_map = blind_recipient_map(asset_id, &receive_data, Assignment::Fungible(1));
    let result = rcv_party.send_result(&recipient_map);
    assert_matches!(result, Err(Error::InsufficientAllocationSlots));

    // with another UTXO the RGB change goes there
    rcv_party.create_utxos(false, Some(1), None, FEE_RATE, None);
    let txid = rcv_party.send_result(&recipient_map).unwrap().txid;
    let (transfer, _, _) = rcv_party.get_test_transfer_sender(&txid);
    let (transfer_data, _) = rcv_party.get_test_transfer_data(&transfer);
    let [utxo_change]: [Outpoint; 1] = transfer_data.change_utxos.try_into().unwrap();
    assert_ne!(utxo_change, utxo_d);
    assert_ne!(utxo_change, utxo_s);
    rcv_party_2.wait_for_refresh(None);
    rcv_party.wait_for_refresh(Some(asset_id));
    mine(false);
    rcv_party_2.wait_for_refresh(None);
    rcv_party.wait_for_transfer_status_sender(Some(asset_id), &txid, TransferStatus::Settled);
    assert_eq!(utxo_num_allocations(&mut rcv_party, &utxo_d), Some(1));
    assert_eq!(
        utxo_num_allocations(&mut rcv_party, &utxo_change),
        Some(max_allocations)
    );
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn change_spread_over_utxos() {
    initialize();

    let max_allocations: u32 = 2;
    let amount: u64 = 100;
    let amount_sent: u64 = 10;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_noutxo_party!();
    rcv_party.set_max_allocations_per_utxo(2 * max_allocations);
    let mut rcv_party_2 = get_funded_party!();

    // issue
    let asset_a = party.issue_asset_nia(Some(&[AMOUNT]));
    let asset_b = party.issue_asset_nia(Some(&[AMOUNT]));
    let asset_c = party.issue_asset_nia(Some(&[AMOUNT]));
    let asset_d = party.issue_asset_nia(Some(&[AMOUNT]));
    let asset_e = party.issue_asset_nia(Some(&[AMOUNT]));

    // UTXO S, the only one for now, gets an allocation of assets A, B, C and D
    rcv_party.create_utxos(false, Some(1), None, FEE_RATE, None);
    for asset in [&asset_a, &asset_b, &asset_c, &asset_d] {
        send_and_settle(
            &mut party,
            &mut rcv_party,
            &asset.asset_id,
            Assignment::Fungible(amount),
        );
    }
    let utxo_s = rcv_party
        .list_unspents(true)
        .into_iter()
        .find(|u| !u.rgb_allocations.is_empty())
        .unwrap()
        .utxo
        .outpoint;
    assert_eq!(
        utxo_num_allocations(&mut rcv_party, &utxo_s),
        Some(2 * max_allocations as usize)
    );

    // UTXOs U1 and U2 get an allocation of asset E each (each invoice goes to the one holding
    // fewer)
    rcv_party.create_utxos(false, Some(2), None, FEE_RATE, None);
    let mut utxos_u = vec![];
    for _ in 0..2 {
        let receive_data = rcv_party.blind_receive();
        let transfer = rcv_party.get_test_transfer_recipient(&receive_data.recipient_id);
        utxos_u.push(
            rcv_party
                .get_test_transfer_data(&transfer)
                .0
                .receive_utxo
                .unwrap(),
        );
        send_to_blind_and_settle(
            &mut party,
            &mut rcv_party,
            &asset_e.asset_id,
            &receive_data,
            Assignment::Fungible(amount),
        );
    }
    assert_ne!(utxos_u[0], utxos_u[1]);
    assert!(!utxos_u.contains(&utxo_s));

    // with the setting lowered, U1 and U2 have a free slot each. Sending A spends S, moving the
    // change of A and the allocations of B, C and D to the RGB change: the BTC change output gets
    // the first 2 of its 4 allocations, U1 and U2 one each
    rcv_party.set_max_allocations_per_utxo(max_allocations);
    let receive_data = rcv_party_2.blind_receive();
    let recipient_map = blind_recipient_map(
        &asset_a.asset_id,
        &receive_data,
        Assignment::Fungible(amount_sent),
    );
    let txid = rcv_party.send_result(&recipient_map).unwrap().txid;
    let (transfer, _, _) = rcv_party.get_test_transfer_sender(&txid);
    let (transfer_data, _) = rcv_party.get_test_transfer_data(&transfer);
    let [utxo_change]: [Outpoint; 1] = transfer_data.change_utxos.try_into().unwrap();
    assert_eq!(utxo_change.txid, txid);
    rcv_party_2.wait_for_refresh(None);
    rcv_party.wait_for_refresh(Some(&asset_a.asset_id));
    mine(false);
    rcv_party_2.wait_for_refresh(None);
    rcv_party.wait_for_transfer_status_sender(
        Some(&asset_a.asset_id),
        &txid,
        TransferStatus::Settled,
    );
    assert_eq!(utxo_num_allocations(&mut rcv_party, &utxo_s), None);
    for utxo in [&utxo_change, &utxos_u[0], &utxos_u[1]] {
        assert_eq!(
            utxo_num_allocations(&mut rcv_party, utxo),
            Some(max_allocations as usize)
        );
    }

    // the assets are all still spendable
    assert_eq!(
        rcv_party.get_asset_balance(&asset_a.asset_id).spendable,
        amount - amount_sent
    );
    for asset in [&asset_b, &asset_c, &asset_d] {
        assert_eq!(
            rcv_party.get_asset_balance(&asset.asset_id).spendable,
            amount
        );
    }
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn change_btc_output_within_limit() {
    initialize();

    let max_allocations: u32 = 3;
    let amount: u64 = 100;
    let amount_sent: u64 = 10;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_noutxo_party!();
    rcv_party.set_max_allocations_per_utxo(max_allocations);
    let mut rcv_party_2 = get_funded_party!();

    // issue
    let asset_a = party.issue_asset_nia(Some(&[AMOUNT]));
    let asset_b = party.issue_asset_nia(Some(&[AMOUNT]));
    let asset_c = party.issue_asset_nia(Some(&[AMOUNT]));

    // UTXO S, the only one, gets an allocation of assets A, B and C
    rcv_party.create_utxos(false, Some(1), None, FEE_RATE, None);
    for asset in [&asset_a, &asset_b, &asset_c] {
        send_and_settle(
            &mut party,
            &mut rcv_party,
            &asset.asset_id,
            Assignment::Fungible(amount),
        );
    }

    // with the setting lowered, the 3 allocations moved to the RGB change by sending A don't fit
    // on the BTC change output, and there's no other UTXO for the rest
    rcv_party.set_max_allocations_per_utxo(max_allocations - 1);
    let receive_data = rcv_party_2.blind_receive();
    let recipient_map = blind_recipient_map(
        &asset_a.asset_id,
        &receive_data,
        Assignment::Fungible(amount_sent),
    );
    let result = rcv_party.send_result(&recipient_map);
    assert_matches!(result, Err(Error::InsufficientAllocationSlots));

    // with another UTXO the rest goes there (the BTC change output gets as many as allowed)
    rcv_party.create_utxos(false, Some(1), None, FEE_RATE, None);
    let utxo_e = rcv_party
        .list_unspents(true)
        .into_iter()
        .find(|u| u.utxo.colorable && u.rgb_allocations.is_empty())
        .unwrap()
        .utxo
        .outpoint;
    let txid = rcv_party.send_result(&recipient_map).unwrap().txid;
    let (transfer, _, _) = rcv_party.get_test_transfer_sender(&txid);
    let (transfer_data, _) = rcv_party.get_test_transfer_data(&transfer);
    let [utxo_change]: [Outpoint; 1] = transfer_data.change_utxos.try_into().unwrap();
    assert_eq!(utxo_change.txid, txid);
    rcv_party_2.wait_for_refresh(None);
    rcv_party.wait_for_refresh(Some(&asset_a.asset_id));
    mine(false);
    rcv_party_2.wait_for_refresh(None);
    rcv_party.wait_for_transfer_status_sender(
        Some(&asset_a.asset_id),
        &txid,
        TransferStatus::Settled,
    );
    assert_eq!(
        utxo_num_allocations(&mut rcv_party, &utxo_change),
        Some(max_allocations as usize - 1)
    );
    assert_eq!(utxo_num_allocations(&mut rcv_party, &utxo_e), Some(1));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn change_allocations_placed_separately() {
    initialize();

    let amount_fungible: u64 = 66;
    let amount_inflation: u64 = 42;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // issue
    let asset = party.issue_asset_ifa(None, None, None);

    // with a single allocation allowed per UTXO, sending both fungible and inflation rights
    // leaves 2 change allocations, which go to different UTXOs
    party.set_max_allocations_per_utxo(1);
    let receive_data_fungible = rcv_party.blind_receive();
    let receive_data_inflation = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![
            blind_recipient(
                &receive_data_fungible,
                Assignment::Fungible(amount_fungible),
            ),
            blind_recipient(
                &receive_data_inflation,
                Assignment::InflationRight(amount_inflation),
            ),
        ],
    )]);
    let txid = party.send_retry(&recipient_map);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(None);
    mine(false);
    rcv_party.wait_for_refresh(None);
    party.wait_for_transfer_status_sender(None, &txid, TransferStatus::Settled);

    // the change went to the BTC change output and to a pre-existing UTXO, one allocation each
    let transfers = party.list_transfers(Some(&asset.asset_id));
    let send = transfers
        .iter()
        .find(|t| t.kind == TransferKind::Send)
        .unwrap();
    assert_eq!(send.change_utxos.len(), 2);
    assert_eq!(
        send.change_utxos.iter().filter(|o| o.txid == txid).count(),
        1
    );
    let unspents = party.list_unspents(true);
    let mut change_assignments: Vec<Assignment> = send
        .change_utxos
        .iter()
        .flat_map(|o| {
            let unspent = unspents.iter().find(|u| u.utxo.outpoint == *o).unwrap();
            assert_eq!(unspent.rgb_allocations.len(), 1);
            unspent.rgb_allocations.iter().map(|a| a.assignment.clone())
        })
        .collect();
    change_assignments.sort();
    let mut expected = vec![
        Assignment::Fungible(AMOUNT - amount_fungible),
        Assignment::InflationRight(AMOUNT_INFLATION - amount_inflation),
    ];
    expected.sort();
    assert_eq!(change_assignments, expected);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn batch_send_keeps_allocations_on_inputs_selected_for_other_assets() {
    initialize();

    let amount_a_sent: u64 = 100;
    let amount_a_received: u64 = 10;
    let amount_b_sent: u64 = 50;
    let amount_a_change = AMOUNT - amount_a_sent;

    // wallets
    let mut party = get_funded_noutxo_party!();
    let mut rcv_party = get_funded_party!();
    party.create_utxos(false, Some(1), None, FEE_RATE, None);

    // the settled amounts of the asset with ID `asset_id` held by each UTXO holding it
    let utxo_amounts = |party: &mut SinglesigParty, asset_id: &str| -> HashMap<Outpoint, u64> {
        party
            .list_unspents(true)
            .into_iter()
            .filter_map(|u| {
                let amount: u64 = u
                    .rgb_allocations
                    .iter()
                    .filter(|a| a.asset_id.as_deref() == Some(asset_id) && a.settled)
                    .map(|a| a.assignment.main_amount())
                    .sum();
                (amount > 0).then_some((u.utxo.outpoint, amount))
            })
            .collect()
    };

    // issue assets A and B on the only colorable UTXO
    let asset_a = party.issue_asset_nia(None);
    let asset_b = party.issue_asset_nia(None);

    // send some A, which moves B with the A change to a single UTXO C
    let receive_data = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset_a.asset_id.clone(),
        vec![blind_recipient(
            &receive_data,
            Assignment::Fungible(amount_a_sent),
        )],
    )]);
    let txid = party.send_retry(&recipient_map);
    assert!(!txid.is_empty());
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset_a.asset_id));
    mine(false);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset_a.asset_id));

    // receive a little A on a different UTXO U
    party.create_utxos(false, Some(2), None, FEE_RATE, None);
    let receive_data = party.blind_receive();
    let recipient_map = HashMap::from([(
        asset_a.asset_id.clone(),
        vec![blind_recipient(
            &receive_data,
            Assignment::Fungible(amount_a_received),
        )],
    )]);
    let txid = rcv_party.send_retry(&recipient_map);
    assert!(!txid.is_empty());
    party.wait_for_refresh(None);
    rcv_party.wait_for_refresh(Some(&asset_a.asset_id));
    mine(false);
    party.wait_for_refresh(None);
    rcv_party.wait_for_refresh(Some(&asset_a.asset_id));

    // check the layout: C holds A and B, U holds a little A only
    let amounts_a = utxo_amounts(&mut party, &asset_a.asset_id);
    let amounts_b = utxo_amounts(&mut party, &asset_b.asset_id);
    assert_eq!(amounts_a.len(), 2);
    assert_eq!(amounts_b.len(), 1);
    let (utxo_c, _) = amounts_b.iter().next().unwrap();
    assert_eq!(amounts_a.get(utxo_c), Some(&amount_a_change));
    assert!(amounts_a.values().any(|a| *a == amount_a_received));
    assert_eq!(
        party.get_asset_balance(&asset_a.asset_id).settled,
        amount_a_change + amount_a_received
    );

    // send A and B together: A is selected from U, B from C
    let receive_data_a = rcv_party.blind_receive();
    let receive_data_b = rcv_party.blind_receive();
    let recipient_map = HashMap::from([
        (
            asset_a.asset_id.clone(),
            vec![blind_recipient(
                &receive_data_a,
                Assignment::Fungible(amount_a_received),
            )],
        ),
        (
            asset_b.asset_id.clone(),
            vec![blind_recipient(
                &receive_data_b,
                Assignment::Fungible(amount_b_sent),
            )],
        ),
    ]);
    let txid = party.send_retry(&recipient_map);
    assert!(!txid.is_empty());
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(None);
    mine(false);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(None);
    let (transfers, _, _) = party.get_test_transfers_sender(&txid);
    for transfer in transfers.values().flatten() {
        let (transfer_data, _) = party.get_test_transfer_data(transfer);
        assert_eq!(transfer_data.status, TransferStatus::Settled);
    }

    // the A consignment carries only the A transition, spending the A on U: the A on C is moved
    // by an extra transition it doesn't carry, so the recipient doesn't learn about it
    let consignment_path = party
        .wallet
        .get_send_consignment_path(&asset_a.asset_id, &txid);
    let consignment = RgbTransfer::load_file(consignment_path).unwrap();
    let witness_bundle = consignment
        .bundled_witnesses()
        .find(|bw| bw.witness_id().to_string() == txid)
        .unwrap();
    let known_transitions = &witness_bundle.bundle.known_transitions;
    assert_eq!(known_transitions.len(), 1);
    let main_opid = known_transitions[0].opid;
    let opids: HashSet<_> = witness_bundle.bundle.input_map.values().copied().collect();
    assert!(opids.len() > 1);
    assert!(opids.contains(&main_opid));

    // the A on C, spent as an input of the B transition only, must be moved to the change
    assert_eq!(
        party.get_asset_balance(&asset_a.asset_id).settled,
        amount_a_change
    );
    assert_eq!(
        party.get_asset_balance(&asset_b.asset_id).settled,
        AMOUNT - amount_b_sent
    );
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn other_assets_amounts_past_u64() {
    initialize();

    // wallets
    let mut party = get_funded_noutxo_party!();
    let mut rcv_party = get_funded_party!();
    party.create_utxos(false, Some(1), None, FEE_RATE, None);

    // issue 2 assets to the same UTXO, with amounts that don't fit a u64 together
    let asset = party.issue_asset_nia(Some(&[u64::MAX]));
    let asset_extra = party.issue_asset_cfa(Some(&[u64::MAX]), None);
    let unspents: Vec<Unspent> = party
        .list_unspents(true)
        .into_iter()
        .filter(|u| !u.rgb_allocations.is_empty())
        .collect();
    assert_eq!(unspents.len(), 1);
    assert_eq!(unspents.first().unwrap().rgb_allocations.len(), 2);

    // send with another UTXO available so that UTXOs are sorted for input selection:
    // sorting sums all allocations, which overflows if assets are not tracked separately
    party.create_utxos(false, Some(1), None, FEE_RATE, None);
    let receive_data = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![blind_recipient(&receive_data, Assignment::Fungible(AMOUNT))],
    )]);
    let txid = party.send_retry(&recipient_map);
    assert!(!txid.is_empty());

    // settle the transfers
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    mine(false);
    rcv_party.wait_for_refresh(Some(&asset.asset_id));
    party.wait_for_refresh(Some(&asset.asset_id));

    // check the final balances
    assert_eq!(
        party.get_asset_balance(&asset.asset_id).settled,
        u64::MAX - AMOUNT
    );
    assert_eq!(
        party.get_asset_balance(&asset_extra.asset_id).settled,
        u64::MAX
    );
    assert_eq!(rcv_party.get_asset_balance(&asset.asset_id).settled, AMOUNT);
}

#[cfg(feature = "electrum")]
fn send_post_error_recipient(
    amount: u64,
    receive_data: &ReceiveData,
    transport_endpoint: &str,
) -> Recipient {
    Recipient {
        assignment: Assignment::Fungible(amount),
        recipient_id: receive_data.recipient_id.clone(),
        public_key: Some(receive_data.public_key.clone()),
        expiration_timestamp: Some(receive_data.expiration_timestamp),
        encryption: Encryption::Optional,
        witness_data: None,
        transport_endpoints: vec![transport_endpoint.to_string()],
    }
}

#[cfg(feature = "electrum")]
fn send_post_error_recipient_map(
    asset_id: &str,
    amount: u64,
    receive_data: &ReceiveData,
    transport_endpoint: &str,
) -> HashMap<String, Vec<Recipient>> {
    HashMap::from([(
        asset_id.to_string(),
        vec![send_post_error_recipient(
            amount,
            receive_data,
            transport_endpoint,
        )],
    )])
}

/// The outpoint holding the allocation of a just issued asset.
#[cfg(feature = "electrum")]
fn send_post_error_issue_outpoint(party: &mut SinglesigParty, asset_id: &str) -> Outpoint {
    party
        .list_unspents(false)
        .into_iter()
        .find(|u| {
            u.rgb_allocations
                .iter()
                .any(|a| a.asset_id.as_deref() == Some(asset_id))
        })
        .unwrap()
        .utxo
        .outpoint
}

#[cfg(feature = "electrum")]
fn send_post_error_is_unspent(outpoint: &Outpoint) -> bool {
    !miner_cli(&["gettxout", &outpoint.txid, &outpoint.vout.to_string()]).is_empty()
}

/// A send that was begun saving its transfer and then cancelled while being ended (its signed TX
/// revoked on the sender proxy after a post error) can be failed, to spend its inputs again, also
/// once the recipient has ACKed: the sender proxy then refuses to revoke the signed TX again, as
/// if it had been released, while the recipient never obtained it.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn send_post_error_revoked_fail_after_ack() {
    initialize();

    let amount: u64 = 66;

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();
    let asset = party.issue_asset_nia(None);
    let issue_outpoint = send_post_error_issue_outpoint(&mut party, &asset.asset_id);

    // the recipient proxy stores the consignment, then answers the post with an error
    let (_server, _mock, rcv_endpoint) = proxy_failing("consignment.post", true, -32000);
    let receive_data = rcv_party.blind_receive_with_endpoints(None, vec![rcv_endpoint.clone()]);
    let recipient_map =
        send_post_error_recipient_map(&asset.asset_id, amount, &receive_data, &rcv_endpoint);

    // the sender proxy revokes the signed TX before the recipient can ACK, so the send is
    // cancelled, leaving the transfer saved when it began, which reserves its inputs
    let begin = party.send_begin_result(&recipient_map).unwrap();
    let batch_transfer_idx = begin.batch_transfer_idx.unwrap();
    let signed_psbt = party.wallet.sign_psbt(begin.psbt, None).unwrap();
    let txid = psbt_txid(&signed_psbt);
    let result = party.wallet.send_end(party.online, signed_psbt.clone());
    assert_matches!(result, Err(Error::NoValidTransportEndpoint));
    let result = party.wallet.send_end(party.online, signed_psbt.clone());
    assert_matches!(result, Err(Error::SendCancelled));
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::Initiated));
    assert_eq!(party.get_asset_balance(&asset.asset_id).spendable, 0);

    // the recipient gets the consignment and ACKs, but can't obtain the signed TX
    rcv_party.wait_for_refresh(None);
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data.recipient_id,
        TransferStatus::WaitingBroadcast
    ));

    // the sender fails the send it can no longer complete
    assert!(party.fail_transfers_single(batch_transfer_idx));
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::Failed));
    let result = party.wallet.send_end(party.online, signed_psbt);
    assert_matches!(result, Err(Error::CannotEndTransfer { txid: t }) if t == txid);

    // the recipient still can't obtain the signed TX, so the inputs are unspent and the sender
    // can spend its whole balance again
    rcv_party.refresh_result(None, &[]).unwrap();
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data.recipient_id,
        TransferStatus::WaitingBroadcast
    ));
    assert!(send_post_error_is_unspent(&issue_outpoint));
    assert_eq!(
        party.get_asset_balance(&asset.asset_id),
        Balance {
            settled: AMOUNT,
            future: AMOUNT,
            spendable: AMOUNT,
        }
    );
}

/// A send saved as waiting for the counterparty, as a recipient may have its consignment, is not
/// ended again: a post error at a later attempt to end it would have the sender proxy revoke the
/// signed TX of a send that can still complete. The recipient then ACKs, obtains the signed TX and
/// broadcasts it.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn send_post_error_saved_not_ended_again() {
    initialize();

    let amount: u64 = 66;

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();
    let asset = party.issue_asset_nia(None);

    // the recipient proxy stores the consignment, then answers the post with an error, while the
    // sender proxy fails to revoke the signed TX at first
    let (_rcv_server, _rcv_mock, rcv_endpoint) = proxy_failing("consignment.post", true, -32000);
    let clean_failing = Arc::new(AtomicBool::new(true));
    let (_snd_server, _snd_mock, snd_endpoint) =
        proxy_failing_while("ack.clean", false, -32000, clean_failing.clone());
    let receive_data = rcv_party.blind_receive_with_endpoints(None, vec![rcv_endpoint.clone()]);
    let signed_psbt = send_post_error_begin(
        &mut party,
        &asset.asset_id,
        amount,
        &receive_data,
        &rcv_endpoint,
        &snd_endpoint,
    );
    let txid = psbt_txid(&signed_psbt);

    // the recipient may obtain the signed TX, so the send is saved
    party
        .wallet
        .send_end(party.online, signed_psbt.clone())
        .unwrap();
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::WaitingCounterparty));

    // the send is not ended again, so the signed TX is not revoked, even if the sender proxy would
    // now revoke it
    clean_failing.store(false, Ordering::Relaxed);
    let result = party.wallet.send_end(party.online, signed_psbt);
    assert_matches!(result, Err(Error::CannotEndTransfer { txid: t }) if t == txid);
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::WaitingCounterparty));

    // the recipient gets the consignment, ACKs, obtains the TX and broadcasts it
    rcv_party.wait_for_refresh(None);
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data.recipient_id,
        TransferStatus::WaitingConfirmations
    ));
    mine(false);
    rcv_party.wait_for_transfer_status_recipient(
        None,
        &receive_data.recipient_id,
        TransferStatus::Settled,
    );

    // the sender tracks the transfer and its change
    party.wait_for_transfer_status_sender(None, &txid, TransferStatus::Settled);
    let change = AMOUNT - amount;
    assert_eq!(
        party.get_asset_balance(&asset.asset_id),
        Balance {
            settled: change,
            future: change,
            spendable: change,
        }
    );
    assert_eq!(rcv_party.get_asset_balance(&asset.asset_id).settled, amount);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn send_post_error_not_revoked() {
    initialize();

    let amount: u64 = 66;

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();
    let asset = party.issue_asset_nia(None);

    // the recipient proxy stores the consignment, then answers the post with an error, while
    // the sender proxy can't be reached to revoke the signed TX
    let (_rcv_server, _rcv_mock, rcv_endpoint) = proxy_failing("consignment.post", true, -32000);
    let (_snd_server, _snd_mock, snd_endpoint) = proxy_failing("ack.clean", false, -32000);
    let receive_data = rcv_party.blind_receive_with_endpoints(None, vec![rcv_endpoint.clone()]);
    let recipient_map =
        send_post_error_recipient_map(&asset.asset_id, amount, &receive_data, &rcv_endpoint);

    // the recipient may obtain the signed TX, so the send is saved
    let txid = party
        .wallet
        .send(
            party.online,
            recipient_map,
            false,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            Some(snd_endpoint),
        )
        .unwrap()
        .txid;
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::WaitingCounterparty));

    // the recipient gets the consignment, ACKs, obtains the TX and broadcasts it
    rcv_party.wait_for_refresh(None);
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data.recipient_id,
        TransferStatus::WaitingConfirmations
    ));
    mine(false);
    rcv_party.wait_for_transfer_status_recipient(
        None,
        &receive_data.recipient_id,
        TransferStatus::Settled,
    );

    // the sender tracks the transfer and its change
    party.wait_for_transfer_status_sender(None, &txid, TransferStatus::Settled);
    let change = AMOUNT - amount;
    assert_eq!(
        party.get_asset_balance(&asset.asset_id),
        Balance {
            settled: change,
            future: change,
            spendable: change,
        }
    );
    assert_eq!(rcv_party.get_asset_balance(&asset.asset_id).settled, amount);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn send_post_error_donation() {
    initialize();

    let amount: u64 = 66;

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();
    let asset = party.issue_asset_nia(None);

    // the recipient proxy stores the consignment, which carries the signed TX, then answers the
    // post with an error
    let (_server, _mock, rcv_endpoint) = proxy_failing("consignment.post", true, -32000);
    let receive_data = rcv_party.blind_receive_with_endpoints(None, vec![rcv_endpoint.clone()]);
    let recipient_map =
        send_post_error_recipient_map(&asset.asset_id, amount, &receive_data, &rcv_endpoint);

    // the recipient can broadcast the TX, so the donation is saved and broadcast
    let txid = party
        .wallet
        .send(
            party.online,
            recipient_map,
            true,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            Some(PROXY_ENDPOINT.clone()),
        )
        .unwrap()
        .txid;
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::WaitingConfirmations));

    // both parties settle the transfer
    rcv_party.wait_for_refresh(None);
    mine(false);
    rcv_party.wait_for_transfer_status_recipient(
        None,
        &receive_data.recipient_id,
        TransferStatus::Settled,
    );
    party.wait_for_transfer_status_sender(None, &txid, TransferStatus::Settled);
    let change = AMOUNT - amount;
    assert_eq!(party.get_asset_balance(&asset.asset_id).settled, change);
    assert_eq!(rcv_party.get_asset_balance(&asset.asset_id).settled, amount);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn send_post_error_not_revoked_batch() {
    initialize();

    let amount: u64 = 66;

    let mut party = get_funded_party!();
    let mut rcv_party_1 = get_funded_party!();
    let mut rcv_party_2 = get_funded_party!();
    let asset = party.issue_asset_nia(None);
    let issue_outpoint = send_post_error_issue_outpoint(&mut party, &asset.asset_id);

    // the proxy of the 1st recipient stores the consignment, the one of the 2nd doesn't and
    // answers the post with an error, while the sender proxy can't be reached to revoke the
    // signed TX
    let (_rcv_server, _rcv_mock, rcv_endpoint_2) = proxy_failing("consignment.post", false, -32000);
    let (_snd_server, _snd_mock, snd_endpoint) = proxy_failing("ack.clean", false, -32000);
    let receive_data_1 = rcv_party_1.blind_receive();
    let receive_data_2 =
        rcv_party_2.blind_receive_with_endpoints(None, vec![rcv_endpoint_2.clone()]);
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![
            send_post_error_recipient(amount, &receive_data_1, &PROXY_ENDPOINT),
            send_post_error_recipient(amount, &receive_data_2, &rcv_endpoint_2),
        ],
    )]);

    // the 1st recipient has its consignment, so the send is saved
    let txid = party
        .wallet
        .send(
            party.online,
            recipient_map,
            false,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            Some(snd_endpoint),
        )
        .unwrap()
        .txid;
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::WaitingCounterparty));

    // the 1st recipient ACKs, but the signed TX is not released without the ACK of the 2nd one,
    // which has no consignment to get
    rcv_party_1.wait_for_refresh(None);
    assert!(rcv_party_1.check_test_transfer_status_recipient(
        &receive_data_1.recipient_id,
        TransferStatus::WaitingBroadcast
    ));
    rcv_party_2.refresh_result(None, &[]).unwrap();
    assert!(rcv_party_2.check_test_transfer_status_recipient(
        &receive_data_2.recipient_id,
        TransferStatus::WaitingCounterparty
    ));
    rcv_party_1.refresh_result(None, &[]).unwrap();
    assert!(rcv_party_1.check_test_transfer_status_recipient(
        &receive_data_1.recipient_id,
        TransferStatus::WaitingBroadcast
    ));

    // the TX cannot be broadcast, while the sender keeps track of the send
    party.refresh_result(None, &[]).unwrap();
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::WaitingCounterparty));
    assert!(send_post_error_is_unspent(&issue_outpoint));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn send_post_error_refused_but_stored() {
    initialize();

    let amount: u64 = 66;

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();
    let asset = party.issue_asset_nia(None);
    let issue_outpoint = send_post_error_issue_outpoint(&mut party, &asset.asset_id);

    // the recipient proxy stores the consignment, then answers the post as if it refused it
    // (invoice expired)
    let (_server, _mock, rcv_endpoint) = proxy_failing("consignment.post", true, -111);
    let receive_data = rcv_party.blind_receive_with_endpoints(None, vec![rcv_endpoint.clone()]);
    let recipient_map =
        send_post_error_recipient_map(&asset.asset_id, amount, &receive_data, &rcv_endpoint);

    // the refusal is not trusted: the signed TX is revoked before the send fails
    let result = party.send_result(&recipient_map);
    assert_matches!(result, Err(Error::InvoiceExpired));
    assert!(
        party
            .list_transfers(Some(&asset.asset_id))
            .iter()
            .all(|t| t.kind != TransferKind::Send)
    );

    // the recipient gets the consignment and ACKs, but can't obtain the signed TX
    rcv_party.wait_for_refresh(None);
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data.recipient_id,
        TransferStatus::WaitingBroadcast
    ));
    rcv_party.refresh_result(None, &[]).unwrap();
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data.recipient_id,
        TransferStatus::WaitingBroadcast
    ));
    assert!(send_post_error_is_unspent(&issue_outpoint));
    assert_eq!(
        party.get_asset_balance(&asset.asset_id),
        Balance {
            settled: AMOUNT,
            future: AMOUNT,
            spendable: AMOUNT,
        }
    );
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn send_post_error_donation_refused_but_stored() {
    initialize();

    let amount: u64 = 66;

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();
    let asset = party.issue_asset_nia(None);

    // the recipient proxy stores the consignment, which carries the signed TX, then answers the
    // post as if it refused it (invoice expired)
    let (_server, _mock, rcv_endpoint) = proxy_failing("consignment.post", true, -111);
    let receive_data = rcv_party.blind_receive_with_endpoints(None, vec![rcv_endpoint.clone()]);
    let recipient_map =
        send_post_error_recipient_map(&asset.asset_id, amount, &receive_data, &rcv_endpoint);

    // the refusal is not trusted: the recipient can broadcast the TX, so the donation is saved
    // and broadcast
    let txid = party
        .wallet
        .send(
            party.online,
            recipient_map,
            true,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            Some(PROXY_ENDPOINT.clone()),
        )
        .unwrap()
        .txid;
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::WaitingConfirmations));

    // both parties settle the transfer
    rcv_party.wait_for_refresh(None);
    mine(false);
    rcv_party.wait_for_transfer_status_recipient(
        None,
        &receive_data.recipient_id,
        TransferStatus::Settled,
    );
    party.wait_for_transfer_status_sender(None, &txid, TransferStatus::Settled);
    let change = AMOUNT - amount;
    assert_eq!(party.get_asset_balance(&asset.asset_id).settled, change);
    assert_eq!(rcv_party.get_asset_balance(&asset.asset_id).settled, amount);
}

// check that the send the wallet has begun is still to be ended, returning the index of its batch
// transfer
#[cfg(feature = "electrum")]
fn send_post_error_initiated(party: &mut SinglesigParty, asset_id: &str) -> i32 {
    let transfers = party.list_transfers(Some(asset_id));
    let mut sends = transfers.iter().filter(|t| t.kind == TransferKind::Send);
    let send = sends.next().unwrap();
    assert_eq!(send.status, TransferStatus::Initiated);
    assert!(sends.next().is_none());
    send.batch_transfer_idx
}

// begin a send to the recipient of the given invoice through the given transport endpoint, with
// the given sender proxy, returning the signed PSBT to end it with
#[cfg(feature = "electrum")]
fn send_post_error_begin(
    party: &mut SinglesigParty,
    asset_id: &str,
    amount: u64,
    receive_data: &ReceiveData,
    transport_endpoint: &str,
    sender_transport_endpoint: &str,
) -> String {
    let recipient_map =
        send_post_error_recipient_map(asset_id, amount, receive_data, transport_endpoint);
    let begin = party
        .wallet
        .send_begin(
            party.online,
            recipient_map,
            false,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            Some(sender_transport_endpoint.to_string()),
            false,
        )
        .unwrap();
    party.wallet.sign_psbt(begin.psbt, None).unwrap()
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn send_post_error_unreachable_revoked() {
    initialize();

    let amount: u64 = 66;

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();
    let asset = party.issue_asset_nia(None);
    let issue_outpoint = send_post_error_issue_outpoint(&mut party, &asset.asset_id);

    // the sender reaches the recipient proxy through a relay, which stops once the send has begun
    let relay = ProxyRelay::start();
    let receive_data = rcv_party.blind_receive();
    let signed_psbt = send_post_error_begin(
        &mut party,
        &asset.asset_id,
        amount,
        &receive_data,
        &relay.endpoint,
        &PROXY_ENDPOINT,
    );
    relay.stop();

    // the recipient proxy cannot be reached, so the send fails: the sender proxy revokes the
    // signed TX and the send is marked as cancelled
    let result = party.wallet.send_end(party.online, signed_psbt.clone());
    assert_matches!(result, Err(Error::Proxy { .. }));
    let txid = Psbt::from_str(&signed_psbt)
        .unwrap()
        .unsigned_tx
        .compute_txid()
        .to_string();
    let send_cancelled_file = party
        .wallet
        .get_transfer_dir(&txid)
        .join(SEND_CANCELLED_FILE);
    assert!(send_cancelled_file.exists());

    // the operation can no longer complete: ending it again tells that it was cancelled
    let result = party.wallet.send_end(party.online, signed_psbt.clone());
    assert_matches!(result, Err(Error::SendCancelled));

    // if the mark is lost the sender proxy still tells that the signed TX was revoked, so ending
    // the send again tells the same and marks it again
    std::fs::remove_file(&send_cancelled_file).unwrap();
    let result = party.wallet.send_end(party.online, signed_psbt);
    assert_matches!(result, Err(Error::SendCancelled));
    assert!(send_cancelled_file.exists());
    let batch_transfer_idx = send_post_error_initiated(&mut party, &asset.asset_id);

    // the inputs are unspent and the sender can spend its whole balance again once it fails the
    // send it has begun
    assert!(send_post_error_is_unspent(&issue_outpoint));
    assert!(party.fail_transfers_single(batch_transfer_idx));
    assert_eq!(
        party.get_asset_balance(&asset.asset_id),
        Balance {
            settled: AMOUNT,
            future: AMOUNT,
            spendable: AMOUNT,
        }
    );

    // the failed send didn't use the invoice, which a new send can pay
    let recipient_map =
        send_post_error_recipient_map(&asset.asset_id, amount, &receive_data, &PROXY_ENDPOINT);
    let txid = party.send_result(&recipient_map).unwrap().txid;
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    mine(false);
    rcv_party.wait_for_transfer_status_recipient(
        None,
        &receive_data.recipient_id,
        TransferStatus::Settled,
    );
    party.wait_for_transfer_status_sender(None, &txid, TransferStatus::Settled);
    let change = AMOUNT - amount;
    assert_eq!(party.get_asset_balance(&asset.asset_id).settled, change);
    assert_eq!(rcv_party.get_asset_balance(&asset.asset_id).settled, amount);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn send_post_error_unreachable_revoked_expired() {
    initialize();

    let amount: u64 = 66;
    let skew_margin: u32 = 15;
    MOCK_CLOCK_SKEW_MARGIN.replace(Some(skew_margin));

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();
    let asset = party.issue_asset_nia(None);

    // the sender reaches the recipient proxy through a relay, which stops once the send, which
    // expires shortly, has begun
    let relay = ProxyRelay::start();
    let receive_data = rcv_party.blind_receive();
    let recipient_map =
        send_post_error_recipient_map(&asset.asset_id, amount, &receive_data, &relay.endpoint);
    let expiration = now().unix_timestamp() + i64::from(skew_margin) + 5;
    let begin = party
        .wallet
        .send_begin(
            party.online,
            recipient_map,
            false,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            expiration as u64,
            Some(PROXY_ENDPOINT.clone()),
            false,
        )
        .unwrap();
    let signed_psbt = party.wallet.sign_psbt(begin.psbt, None).unwrap();
    relay.stop();

    // the recipient proxy cannot be reached, so the send fails and the sender proxy revokes the
    // signed TX
    let result = party.wallet.send_end(party.online, signed_psbt.clone());
    assert_matches!(result, Err(Error::Proxy { .. }));

    // once the operation has expired the sender proxy no longer tells that its signed TX was
    // revoked, but ending the send again still tells that it was cancelled, leaving it as begun
    let sleep_secs = std::cmp::max(expiration + 1 - now().unix_timestamp(), 0) as u64;
    std::thread::sleep(Duration::from_secs(sleep_secs));
    let result = party.wallet.send_end(party.online, signed_psbt);
    assert_matches!(result, Err(Error::SendCancelled));
    send_post_error_initiated(&mut party, &asset.asset_id);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn send_post_error_unreachable_released() {
    initialize();

    let amount: u64 = 66;

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();
    let asset = party.issue_asset_nia(None);

    // the sender reaches the recipient proxy through a relay
    let relay = ProxyRelay::start();
    let receive_data = rcv_party.blind_receive();
    let signed_psbt = send_post_error_begin(
        &mut party,
        &asset.asset_id,
        amount,
        &receive_data,
        &relay.endpoint,
        &PROXY_ENDPOINT,
    );

    // a first attempt to end the send "crashes" after posting the consignment, leaving it as begun
    println!("setting MOCK_SEND_END_CRASH");
    MOCK_SEND_END_CRASH.replace(Some(()));
    let crashed = party.wallet.send_end(party.online, signed_psbt.clone());
    assert_matches!(crashed, Err(Error::Internal { .. }));
    send_post_error_initiated(&mut party, &asset.asset_id);

    // the recipient gets the consignment and ACKs, so the sender proxy releases the signed TX
    rcv_party.wait_for_refresh(None);

    // the recipient proxy can no longer be reached when ending the send again, but a recipient
    // has the signed TX, which the sender proxy doesn't revoke: the operation is saved
    relay.stop();
    let txid = party
        .wallet
        .send_end(party.online, signed_psbt)
        .unwrap()
        .txid;
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::WaitingCounterparty));

    // both parties settle the transfer
    party.wait_for_refresh(Some(&asset.asset_id));
    mine(false);
    rcv_party.wait_for_transfer_status_recipient(
        None,
        &receive_data.recipient_id,
        TransferStatus::Settled,
    );
    party.wait_for_transfer_status_sender(None, &txid, TransferStatus::Settled);
    let change = AMOUNT - amount;
    assert_eq!(party.get_asset_balance(&asset.asset_id).settled, change);
    assert_eq!(rcv_party.get_asset_balance(&asset.asset_id).settled, amount);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn send_post_error_unreachable_not_revoked() {
    initialize();

    let amount: u64 = 66;

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();
    let asset = party.issue_asset_nia(None);

    // the sender reaches the recipient proxy through a relay, while its own proxy fails to revoke
    // the signed TX
    let relay = ProxyRelay::start();
    let (_snd_server, _snd_mock, snd_endpoint) = proxy_failing("ack.clean", false, -32000);
    let receive_data = rcv_party.blind_receive();
    let signed_psbt = send_post_error_begin(
        &mut party,
        &asset.asset_id,
        amount,
        &receive_data,
        &relay.endpoint,
        &snd_endpoint,
    );

    // a first attempt to end the send "crashes" after posting the consignment, leaving it as begun
    println!("setting MOCK_SEND_END_CRASH");
    MOCK_SEND_END_CRASH.replace(Some(()));
    let crashed = party.wallet.send_end(party.online, signed_psbt.clone());
    assert_matches!(crashed, Err(Error::Internal { .. }));
    send_post_error_initiated(&mut party, &asset.asset_id);

    // the recipient proxy can no longer be reached when ending the send again and whether the
    // signed TX has been released is not known, but the recipient may have the consignment from
    // the first attempt, as the sender proxy already knew the operation: the operation is saved
    relay.stop();
    let txid = party
        .wallet
        .send_end(party.online, signed_psbt)
        .unwrap()
        .txid;
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::WaitingCounterparty));

    // the recipient gets the consignment, ACKs, obtains the TX and broadcasts it
    rcv_party.wait_for_refresh(None);
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data.recipient_id,
        TransferStatus::WaitingConfirmations
    ));
    mine(false);
    rcv_party.wait_for_transfer_status_recipient(
        None,
        &receive_data.recipient_id,
        TransferStatus::Settled,
    );

    // the sender tracks the transfer and its change
    party.wait_for_transfer_status_sender(None, &txid, TransferStatus::Settled);
    let change = AMOUNT - amount;
    assert_eq!(
        party.get_asset_balance(&asset.asset_id),
        Balance {
            settled: change,
            future: change,
            spendable: change,
        }
    );
    assert_eq!(rcv_party.get_asset_balance(&asset.asset_id).settled, amount);
}

// a send ended again keeps the consignment of its first attempt, which the proxies have, even if
// the one it would build now is different
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn send_end_again_same_consignment() {
    initialize();

    let amount: u64 = 66;

    let mut issuer_party = get_funded_party!();
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();
    let asset = issuer_party.issue_asset_nia(None);

    // the sender received the asset with a settled transfer, whose witness goes in the
    // consignments it sends
    let receive_data = party.blind_receive();
    let txid_1 = send_to_blind_and_settle(
        &mut issuer_party,
        &mut party,
        &asset.asset_id,
        &receive_data,
        Assignment::Fungible(AMOUNT),
    );

    // the sender doesn't know that witness as mined yet, so the consignment it builds has no
    // SPV proof for it
    let witness_id = RgbTxid::from_str(&txid_1).unwrap();
    let witness_ord = |party: &SinglesigParty| {
        let txn = party.wallet.database().begin_transaction().unwrap();
        let stock = party.wallet.rgb_stock(&txn).unwrap();
        stock.witness_ord(witness_id).unwrap()
    };
    party
        .wallet
        .upsert_witness(witness_id, WitnessOrd::Tentative)
        .unwrap();
    assert_eq!(witness_ord(&party), Some(WitnessOrd::Tentative));

    // a first attempt to end the send "crashes" after registering the operation on the sender
    // proxy and posting the consignment, leaving it as begun
    let receive_data = rcv_party.blind_receive();
    let signed_psbt = send_post_error_begin(
        &mut party,
        &asset.asset_id,
        amount,
        &receive_data,
        &PROXY_ENDPOINT,
        &PROXY_ENDPOINT,
    );
    println!("setting MOCK_SEND_END_CRASH");
    MOCK_SEND_END_CRASH.replace(Some(()));
    let crashed = party.wallet.send_end(party.online, signed_psbt.clone());
    assert_matches!(crashed, Err(Error::Internal { .. }));
    let batch_transfer_idx = send_post_error_initiated(&mut party, &asset.asset_id);
    let txid = psbt_txid(&signed_psbt);
    let consignment_path = party
        .wallet
        .get_send_consignment_path(&asset.asset_id, &txid);
    let consignment_path_str = consignment_path.to_string_lossy().to_string();
    assert!(witness_spv_proof(&consignment_path_str, &txid_1).is_none());
    let consignment_hash = hash_file(&consignment_path).unwrap();

    // the sender now knows the witness as mined: a consignment built from here on carries its
    // SPV proof, so it differs from the one of the first attempt
    let update_res = party
        .wallet
        .update_witnesses(party.online, 0, vec![])
        .unwrap();
    assert!(update_res.failed.is_empty());
    assert_matches!(witness_ord(&party), Some(WitnessOrd::Mined(_)));

    // creating the consignments again leaves the one of the first attempt as it is
    party
        .wallet
        .create_consignments(signed_psbt.clone())
        .unwrap();
    let consignment_path = party
        .wallet
        .get_send_consignment_path(&asset.asset_id, &txid);
    assert_eq!(hash_file(&consignment_path).unwrap(), consignment_hash);

    // ending the send again completes it with the consignment of the first attempt, the only
    // one the proxies accept for the operation
    let res = party.wallet.send_end(party.online, signed_psbt).unwrap();
    assert_eq!(res.txid, txid);
    assert_eq!(hash_file(&consignment_path).unwrap(), consignment_hash);
    assert!(witness_spv_proof(&consignment_path_str, &txid_1).is_none());
    assert_eq!(res.batch_transfer_idx, batch_transfer_idx);
    let batch_transfer = party.db_batch_transfer(batch_transfer_idx);
    assert_eq!(batch_transfer.status, TransferStatus::WaitingCounterparty);
    let sent_hashes: Vec<Option<String>> = party
        .db_transfers()
        .into_iter()
        .filter(|t| t.recipient_id.as_ref() == Some(&receive_data.recipient_id))
        .map(|t| t.consignment_hash)
        .collect();
    assert_eq!(sent_hashes, vec![Some(consignment_hash)]);

    // both parties settle the transfer
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    mine(false);
    rcv_party.wait_for_transfer_status_recipient(
        None,
        &receive_data.recipient_id,
        TransferStatus::Settled,
    );
    party.wait_for_transfer_status_sender(None, &txid, TransferStatus::Settled);
    assert_eq!(rcv_party.get_asset_balance(&asset.asset_id).settled, amount);
}

// the consignments created before a send is ended are not the ones it's ended with: they are
// generated again, as the ones of a donation would otherwise lack the signed TX
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn send_end_replaces_created_consignments() {
    initialize();

    let amount: u64 = 66;

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();
    let asset = party.issue_asset_nia(None);

    // a donation whose consignment is created before it's ended, so from the unsigned PSBT
    let receive_data = rcv_party.blind_receive();
    let recipient_map =
        blind_recipient_map(&asset.asset_id, &receive_data, Assignment::Fungible(amount));
    let begin = party
        .wallet
        .send_begin(
            party.online,
            recipient_map,
            true,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            Some(PROXY_ENDPOINT.clone()),
            false,
        )
        .unwrap();
    let txid = psbt_txid(&begin.psbt);
    party
        .wallet
        .create_consignments(begin.psbt.clone())
        .unwrap();
    let witness_signed = |party: &SinglesigParty| {
        let consignment_path = party
            .wallet
            .get_send_consignment_path(&asset.asset_id, &txid);
        let consignment = RgbTransfer::load_file(&consignment_path).unwrap();
        let witness_bundle = consignment
            .bundled_witnesses()
            .find(|witness_bundle| witness_bundle.witness_id().to_string() == txid)
            .unwrap();
        witness_bundle
            .tx
            .input
            .iter()
            .all(|input| !input.witness.is_empty())
    };
    assert!(!witness_signed(&party));

    // ending the send generates the consignment again, with the signed TX
    let signed_psbt = party.wallet.sign_psbt(begin.psbt, None).unwrap();
    let res = party.wallet.send_end(party.online, signed_psbt).unwrap();
    assert_eq!(res.txid, txid);
    assert!(witness_signed(&party));

    // both parties settle the transfer
    rcv_party.wait_for_refresh(None);
    mine(false);
    rcv_party.wait_for_transfer_status_recipient(
        None,
        &receive_data.recipient_id,
        TransferStatus::Settled,
    );
    party.wait_for_transfer_status_sender(None, &txid, TransferStatus::Settled);
    assert_eq!(rcv_party.get_asset_balance(&asset.asset_id).settled, amount);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn recipient_amount_overflow() {
    initialize();
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();
    let asset = party.issue_asset_ifa(Some(&[1]), Some(&[1]), None);
    let recipients = [rcv_party.blind_receive(), rcv_party.blind_receive()];

    for assignments in [
        [Assignment::Fungible as fn(u64) -> Assignment; 2],
        [Assignment::InflationRight as fn(u64) -> Assignment; 2],
        [Assignment::Fungible, Assignment::InflationRight],
    ] {
        for (amounts, overflow) in [
            ([u64::MAX - 1, 1], false),
            ([u64::MAX, 1], true),
            ([u64::MAX, u64::MAX], true),
        ] {
            let recipient_map = HashMap::from([(
                asset.asset_id.clone(),
                recipients
                    .iter()
                    .zip(amounts.into_iter().zip(assignments))
                    .map(|(recipient, (amount, assignment))| {
                        blind_recipient(recipient, assignment(amount))
                    })
                    .collect(),
            )]);
            let result = party.send_begin_result(&recipient_map);
            if overflow {
                assert_matches!(result, Err(Error::InvalidRecipientData { details }) if details == "total recipient amount exceeds u64::MAX");
                let result = party.send_result(&recipient_map);
                assert_matches!(result, Err(Error::InvalidRecipientData { .. }));
            } else {
                // a representable total passes validation and reaches input selection
                assert_matches!(result, Err(Error::InsufficientAssignments { .. }));
            }
        }
    }
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn reject_list_insufficient_assignments_near_maximum() {
    initialize();
    let mut rcv_party = get_funded_party!();

    for (assignment, ty, list_name) in [
        (
            Assignment::Fungible as fn(u64) -> Assignment,
            OS_ASSET,
            "send_overflow_fungible.list",
        ),
        (
            Assignment::InflationRight,
            OS_INFLATION,
            "send_overflow_inflation.list",
        ),
    ] {
        let mut party = get_funded_party!();
        write_opouts_to_reject_list(list_name, &[]);
        let amounts = [10, u64::MAX - 11];
        let (fungible, inflation): (&[u64], &[u64]) = if ty == OS_ASSET {
            (&amounts, &[1])
        } else {
            (&[1], &amounts)
        };
        let asset = party.issue_asset_ifa(
            Some(fungible),
            Some(inflation),
            Some(format!("http://localhost:8140/lists/{list_name}")),
        );
        let rejected = party
            .extract_opouts_by_utxo(&asset.asset_id)
            .into_iter()
            .flat_map(|(_, opouts)| opouts)
            .find_map(|(opout, state)| {
                (opout.ty == ty
                    && matches!(state, AllocatedState::Amount(amt) if amt.as_u64() == 10))
                .then_some(opout)
            })
            .unwrap();
        write_opouts_to_reject_list(list_name, &[rejected.to_string()]);

        let receive_data = rcv_party.blind_receive();
        let mut recipient_map = HashMap::from([(
            asset.asset_id.clone(),
            vec![blind_recipient(&receive_data, assignment(u64::MAX - 5))],
        )]);
        let available = AssignmentsCollection {
            fungible: if ty == OS_ASSET { u64::MAX - 11 } else { 1 },
            inflation: if ty == OS_INFLATION { u64::MAX - 11 } else { 1 },
            ..Default::default()
        };
        // the rejected 10 would overflow the inflated need (MAX - 5 + 10)
        for result in [
            party.send_begin_result(&recipient_map).map(|_| ()),
            party.send_result(&recipient_map).map(|_| ()),
        ] {
            assert_matches!(result, Err(Error::InsufficientAssignments { asset_id, available: a })
                if asset_id == asset.asset_id && a == available);
        }

        // enough usable holdings still allow selection to retry past the rejected allocation
        recipient_map.get_mut(&asset.asset_id).unwrap()[0].assignment = assignment(u64::MAX - 11);
        party.send_begin_result(&recipient_map).unwrap();
    }
}
