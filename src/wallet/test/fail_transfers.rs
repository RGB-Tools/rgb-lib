use super::*;

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn success() {
    initialize();

    // let expired blind receives be failed as soon as their invoice expiration has passed
    MOCK_CLOCK_SKEW_MARGIN.replace(Some(0));

    let amount = 66;
    let expiration_secs: u64 = 3;

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // return false if no transfer has changed
    let bak_info_before = party.db_backup_info();
    assert!(!party.fail_transfers_all());
    let bak_info_after = party.db_backup_info();
    assert_eq!(
        bak_info_after.last_operation_timestamp,
        bak_info_before.last_operation_timestamp
    );

    // issue
    let asset = party.issue_asset_nia(None);

    // fail single transfer
    let receive_data = rcv_party.blind_receive();
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data.recipient_id,
        TransferStatus::WaitingCounterparty
    ));
    let bak_info_before = rcv_party.db_backup_info();
    assert!(rcv_party.fail_transfers_single(receive_data.batch_transfer_idx));
    let bak_info_after = rcv_party.db_backup_info();
    assert!(bak_info_after.last_operation_timestamp > bak_info_before.last_operation_timestamp);

    // fail all expired WaitingCounterparty transfers
    let receive_data_1 = rcv_party.blind_receive_asset_expiry(
        None,
        Some((now().unix_timestamp() + expiration_secs as i64) as u64),
    );
    let receive_data_2 = rcv_party.blind_receive();
    let receive_data_3 = rcv_party.blind_receive();
    // wait for expiration to be in the past
    std::thread::sleep(std::time::Duration::from_millis(
        expiration_secs * 1000 + 2000,
    ));
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            recipient_id: receive_data_3.recipient_id.clone(),
            public_key: Some(receive_data_3.public_key.clone()),
            expiration_timestamp: Some(receive_data_3.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            assignment: Assignment::Fungible(amount),
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid = party.send_retry(&recipient_map);
    assert!(!txid.is_empty());
    let _guard = stop_mining();
    rcv_party.wait_for_refresh(None);
    rcv_party.show_unspent_colorings("receiver run 1 after refresh 1");
    party.show_unspent_colorings("sender run 1 no refresh");
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data_1.recipient_id,
        TransferStatus::WaitingCounterparty
    ));
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data_2.recipient_id,
        TransferStatus::WaitingCounterparty
    ));
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data_3.recipient_id,
        TransferStatus::WaitingConfirmations
    ));
    assert!(rcv_party.fail_transfers_all());
    rcv_party.show_unspent_colorings("receiver run 1 after fail");
    party.show_unspent_colorings("sender run 1 after fail");
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data_1.recipient_id,
        TransferStatus::Failed
    ));
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data_2.recipient_id,
        TransferStatus::WaitingCounterparty
    ));
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data_3.recipient_id,
        TransferStatus::WaitingConfirmations
    ));

    // progress transfer to Settled
    party.wait_for_refresh(None);
    drop(_guard);
    mine(false);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(None);

    // fail all expired WaitingCounterparty transfers with no asset_id
    let receive_data_1 = rcv_party.blind_receive();
    let receive_data_2 = rcv_party.blind_receive_asset_expiry(
        Some(asset.asset_id.clone()),
        Some((now().unix_timestamp() + expiration_secs as i64) as u64),
    );
    let receive_data_3 = rcv_party.blind_receive();
    let receive_data_4 = rcv_party.blind_receive_asset_expiry(
        None,
        Some((now().unix_timestamp() + expiration_secs as i64) as u64),
    );
    // wait for expiration to be in the past
    std::thread::sleep(std::time::Duration::from_millis(
        expiration_secs * 1000 + 2000,
    ));
    // progress transfer 3 to WaitingConfirmations
    let recipient_map = HashMap::from([(
        asset.asset_id,
        vec![Recipient {
            recipient_id: receive_data_3.recipient_id.clone(),
            public_key: Some(receive_data_3.public_key.clone()),
            expiration_timestamp: Some(receive_data_3.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            assignment: Assignment::Fungible(amount),
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid = party.send_retry(&recipient_map);
    assert!(!txid.is_empty());
    rcv_party.wait_for_refresh(None);

    rcv_party.show_unspent_colorings("receiver run 2 after refresh 1");
    party.show_unspent_colorings("sender run 2 no refresh");
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data_1.recipient_id,
        TransferStatus::WaitingCounterparty
    ));
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data_2.recipient_id,
        TransferStatus::WaitingCounterparty
    ));
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data_3.recipient_id,
        TransferStatus::WaitingConfirmations
    ));
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data_4.recipient_id,
        TransferStatus::WaitingCounterparty
    ));
    rcv_party.fail_transfers(None, true, false).unwrap();
    rcv_party.show_unspent_colorings("receiver run 2 after fail");
    party.show_unspent_colorings("sender run 2 after fail");
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data_1.recipient_id,
        TransferStatus::WaitingCounterparty
    ));
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data_2.recipient_id,
        TransferStatus::WaitingCounterparty
    ));
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data_3.recipient_id,
        TransferStatus::WaitingConfirmations
    ));
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data_4.recipient_id,
        TransferStatus::Failed
    ));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn batch_success() {
    initialize();

    let amount = 66;

    let mut party = get_funded_party!();
    let mut rcv_party_1 = get_funded_party!();
    let mut rcv_party_2 = get_funded_party!();

    // issue
    let asset = party.issue_asset_nia(None);
    let asset_id = asset.asset_id;

    // transfer is in WaitingCounterparty status and can be failed
    let receive_data_1 = rcv_party_1.blind_receive();
    let receive_data_2 = rcv_party_2.blind_receive();
    let recipient_map = HashMap::from([(
        asset_id.clone(),
        vec![
            Recipient {
                recipient_id: receive_data_1.recipient_id.clone(),
                public_key: Some(receive_data_1.public_key.clone()),
                expiration_timestamp: Some(receive_data_1.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                assignment: Assignment::Fungible(amount),
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            },
            Recipient {
                recipient_id: receive_data_2.recipient_id.clone(),
                public_key: Some(receive_data_2.public_key.clone()),
                expiration_timestamp: Some(receive_data_2.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                assignment: Assignment::Fungible(amount),
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            },
        ],
    )]);
    let send_result = party.send_result(&recipient_map).unwrap();
    let txid = send_result.txid;
    assert!(!txid.is_empty());
    assert!(rcv_party_1.check_test_transfer_status_recipient(
        &receive_data_1.recipient_id,
        TransferStatus::WaitingCounterparty
    ));
    assert!(rcv_party_2.check_test_transfer_status_recipient(
        &receive_data_2.recipient_id,
        TransferStatus::WaitingCounterparty
    ));
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::WaitingCounterparty));
    party
        .fail_transfers(Some(send_result.batch_transfer_idx), false, false)
        .unwrap();

    // transfer is still in WaitingCounterparty status after some recipients (but not all) replied with an ACK
    let receive_data_1 = rcv_party_1.blind_receive();
    let receive_data_2 = rcv_party_2.blind_receive();
    let recipient_map = HashMap::from([(
        asset_id,
        vec![
            Recipient {
                recipient_id: receive_data_1.recipient_id.clone(),
                public_key: Some(receive_data_1.public_key.clone()),
                expiration_timestamp: Some(receive_data_1.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                assignment: Assignment::Fungible(amount),
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            },
            Recipient {
                recipient_id: receive_data_2.recipient_id.clone(),
                public_key: Some(receive_data_2.public_key.clone()),
                expiration_timestamp: Some(receive_data_2.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                assignment: Assignment::Fungible(amount),
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            },
        ],
    )]);
    let send_result = party.send_result(&recipient_map).unwrap();
    let txid = send_result.txid;
    assert!(!txid.is_empty());
    rcv_party_1.wait_for_refresh(None);
    // v1.0: in a batch, a recipient that ACKs before the last one waits in WaitingBroadcast until the
    // TX is released (which only happens once all recipients have ACKed)
    assert!(rcv_party_1.check_test_transfer_status_recipient(
        &receive_data_1.recipient_id,
        TransferStatus::WaitingBroadcast
    ));
    assert!(rcv_party_2.check_test_transfer_status_recipient(
        &receive_data_2.recipient_id,
        TransferStatus::WaitingCounterparty
    ));
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::WaitingCounterparty));
    // v1.0: the TX is released only once all recipients have ACKed, so after a partial response
    // the sender proxy still allows cleaning the operation and the sender can fail the batch
    assert!(
        party
            .fail_transfers(Some(send_result.batch_transfer_idx), false, false)
            .unwrap()
    );
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::Failed));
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
    let result = offline_party
        .wallet
        .fail_transfers(Online { id: 0 }, None, false, false);
    assert_matches!(result, Err(Error::Offline));

    // === online tests

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // issue
    let asset = party.issue_asset_nia(None);
    let asset_id = asset.asset_id.clone();

    // don't fail transfer with asset_id if no_asset_only is true
    let receive_data = party
        .wallet
        .blind_receive(
            Some(party.online),
            Some(asset.asset_id),
            Assignment::Any,
            ReceiveAmountPolicy::Whatever,
            default_rcv_expiration(),
            TRANSPORT_ENDPOINTS.clone(),
            MIN_CONFIRMATIONS,
            None,
            None,
        )
        .unwrap();
    let result = party.fail_transfers(Some(receive_data.batch_transfer_idx), true, false);
    assert!(matches!(result, Err(Error::CannotFailBatchTransfer)));
    assert!(party.check_test_transfer_status_recipient(
        &receive_data.recipient_id,
        TransferStatus::WaitingCounterparty
    ));

    // fail pending transfer
    let result = party.fail_transfers(Some(receive_data.batch_transfer_idx), false, false);
    assert!(result.is_ok());

    let receive_data = rcv_party.blind_receive();
    let recipient_id = receive_data.recipient_id;
    let batch_transfer_idx = receive_data.batch_transfer_idx;
    let recipient_map = HashMap::from([(
        asset_id.clone(),
        vec![Recipient {
            recipient_id: recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            assignment: Assignment::Fungible(66),
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let send_result = party.send_result(&recipient_map).unwrap();

    // check starting transfer status
    assert!(
        rcv_party.check_test_transfer_status_recipient(
            &recipient_id,
            TransferStatus::WaitingCounterparty
        )
    );
    assert!(
        party.check_test_transfer_status_recipient(
            &recipient_id,
            TransferStatus::WaitingCounterparty
        )
    );

    let _guard = stop_mining();

    // don't fail unknown idx
    let result = rcv_party.fail_transfers(Some(UNKNOWN_IDX), false, false);
    assert!(matches!(
        result,
        Err(Error::BatchTransferNotFound { idx }) if idx == UNKNOWN_IDX
    ));

    // don't fail incoming transfer: waiting counterparty -> confirmations (v1.0: a single recipient's
    // ACK releases the TX immediately, so it broadcasts rather than waiting for the sender)
    let result = rcv_party.fail_transfers(Some(batch_transfer_idx), false, false);
    assert!(matches!(result, Err(Error::CannotFailBatchTransfer)));
    assert!(
        rcv_party.check_test_transfer_status_recipient(
            &recipient_id,
            TransferStatus::WaitingConfirmations
        )
    );
    // don't fail outgoing transfer: waiting counterparty -> confirmations
    let result = party.fail_transfers(Some(send_result.batch_transfer_idx), false, false);
    assert!(matches!(result, Err(Error::CannotFailBatchTransfer)));
    assert!(
        party.check_test_transfer_status_recipient(
            &recipient_id,
            TransferStatus::WaitingConfirmations
        )
    );

    // don't fail incoming transfer: waiting confirmations
    let result = rcv_party.fail_transfers(Some(batch_transfer_idx), false, false);
    assert!(matches!(result, Err(Error::CannotFailBatchTransfer)));
    assert!(
        rcv_party.check_test_transfer_status_recipient(
            &recipient_id,
            TransferStatus::WaitingConfirmations
        )
    );
    // don't fail outgoing transfer: waiting confirmations
    let result = party.fail_transfers(Some(send_result.batch_transfer_idx), false, false);
    assert!(matches!(result, Err(Error::CannotFailBatchTransfer)));
    assert!(
        party.check_test_transfer_status_recipient(
            &recipient_id,
            TransferStatus::WaitingConfirmations
        )
    );

    // mine and refresh so transfers can settle
    drop(_guard);
    mine(false);
    party.wait_for_refresh(Some(&asset_id));
    rcv_party.wait_for_refresh(Some(&asset_id));

    // don't fail incoming transfer: settled
    let result = rcv_party.fail_transfers(Some(batch_transfer_idx), false, false);
    assert!(matches!(result, Err(Error::CannotFailBatchTransfer)));
    assert!(rcv_party.check_test_transfer_status_recipient(&recipient_id, TransferStatus::Settled));
    // don't fail outgoing transfer: settled
    let result = party.fail_transfers(Some(send_result.batch_transfer_idx), false, false);
    assert!(matches!(result, Err(Error::CannotFailBatchTransfer)));
    assert!(party.check_test_transfer_status_recipient(&recipient_id, TransferStatus::Settled));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn batch_fail() {
    initialize();

    let amount = 66;

    let mut party = get_funded_party!();
    let mut rcv_party_1 = get_funded_party!();
    let mut rcv_party_2 = get_funded_party!();

    // issue
    let asset = party.issue_asset_nia(Some(&[AMOUNT, AMOUNT * 2, AMOUNT * 3]));
    let asset_id = asset.asset_id;

    // batch send as donation (doesn't wait for recipient confirmations)
    let receive_data_1 = rcv_party_1.blind_receive();
    let receive_data_2 = rcv_party_2.blind_receive();
    let recipient_map = HashMap::from([(
        asset_id,
        vec![
            Recipient {
                recipient_id: receive_data_1.recipient_id.clone(),
                public_key: Some(receive_data_1.public_key.clone()),
                expiration_timestamp: Some(receive_data_1.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                assignment: Assignment::Fungible(amount),
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            },
            Recipient {
                recipient_id: receive_data_2.recipient_id.clone(),
                public_key: Some(receive_data_2.public_key.clone()),
                expiration_timestamp: Some(receive_data_2.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                assignment: Assignment::Fungible(amount),
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            },
        ],
    )]);
    party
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

    // transfer is in WaitingConfirmations status and cannot be failed
    assert!(party.check_test_transfer_status_recipient(
        &receive_data_2.recipient_id,
        TransferStatus::WaitingConfirmations
    ));
    let result = party.fail_transfers(Some(receive_data_2.batch_transfer_idx), false, false);
    assert!(matches!(result, Err(Error::CannotFailBatchTransfer)));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn skip_sync() {
    initialize();

    // let expired blind receives be failed as soon as their invoice expiration has passed
    MOCK_CLOCK_SKEW_MARGIN.replace(Some(0));

    let amount = 66;
    let expiration_secs: u64 = 3;

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // issue
    let asset = party.issue_asset_nia(None);

    // fail single transfer skipping sync
    let receive_data = rcv_party.blind_receive();
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data.recipient_id,
        TransferStatus::WaitingCounterparty
    ));
    assert!(
        rcv_party
            .fail_transfers(Some(receive_data.batch_transfer_idx), false, true)
            .unwrap()
    );

    // fail all expired WaitingCounterparty transfers
    let receive_data_1 = rcv_party.blind_receive_asset_expiry(
        None,
        Some((now().unix_timestamp() + expiration_secs as i64) as u64),
    );
    let receive_data_2 = rcv_party.blind_receive();
    let receive_data_3 = rcv_party.blind_receive();
    // wait for expiration to be in the past
    std::thread::sleep(std::time::Duration::from_millis(
        expiration_secs * 1000 + 2000,
    ));
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            recipient_id: receive_data_3.recipient_id.clone(),
            public_key: Some(receive_data_3.public_key.clone()),
            expiration_timestamp: Some(receive_data_3.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            assignment: Assignment::Fungible(amount),
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid = party.send_retry(&recipient_map);
    assert!(!txid.is_empty());
    let _guard = stop_mining();
    rcv_party.wait_for_refresh(None);
    rcv_party.show_unspent_colorings("receiver run 1 after refresh 1");
    party.show_unspent_colorings("sender run 1 no refresh");
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data_1.recipient_id,
        TransferStatus::WaitingCounterparty
    ));
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data_2.recipient_id,
        TransferStatus::WaitingCounterparty
    ));
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data_3.recipient_id,
        TransferStatus::WaitingConfirmations
    ));
    assert!(rcv_party.fail_transfers(None, false, true).unwrap());
    rcv_party.show_unspent_colorings("receiver run 1 after fail");
    party.show_unspent_colorings("sender run 1 after fail");
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data_1.recipient_id,
        TransferStatus::Failed
    ));
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data_2.recipient_id,
        TransferStatus::WaitingCounterparty
    ));
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data_3.recipient_id,
        TransferStatus::WaitingConfirmations
    ));

    // progress transfer to Settled
    party.wait_for_refresh(None);
    drop(_guard);
    mine(false);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(None);

    // fail all expired WaitingCounterparty transfers with no asset_id
    let receive_data_1 = rcv_party.blind_receive();
    let receive_data_2 = rcv_party.blind_receive_asset_expiry(
        Some(asset.asset_id.clone()),
        Some((now().unix_timestamp() + expiration_secs as i64) as u64),
    );
    let receive_data_3 = rcv_party.blind_receive();
    let receive_data_4 = rcv_party.blind_receive_asset_expiry(
        None,
        Some((now().unix_timestamp() + expiration_secs as i64) as u64),
    );
    // wait for expiration to be in the past
    std::thread::sleep(std::time::Duration::from_millis(
        expiration_secs * 1000 + 2000,
    ));
    // progress transfer 3 to WaitingConfirmations
    let recipient_map = HashMap::from([(
        asset.asset_id,
        vec![Recipient {
            recipient_id: receive_data_3.recipient_id.clone(),
            public_key: Some(receive_data_3.public_key.clone()),
            expiration_timestamp: Some(receive_data_3.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            assignment: Assignment::Fungible(amount),
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid = party.send_retry(&recipient_map);
    assert!(!txid.is_empty());
    rcv_party.wait_for_refresh(None);

    rcv_party.show_unspent_colorings("receiver run 2 after refresh 1");
    party.show_unspent_colorings("sender run 2 no refresh");
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data_1.recipient_id,
        TransferStatus::WaitingCounterparty
    ));
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data_2.recipient_id,
        TransferStatus::WaitingCounterparty
    ));
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data_3.recipient_id,
        TransferStatus::WaitingConfirmations
    ));
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data_4.recipient_id,
        TransferStatus::WaitingCounterparty
    ));
    rcv_party.fail_transfers(None, true, true).unwrap();
    rcv_party.show_unspent_colorings("receiver run 2 after fail");
    party.show_unspent_colorings("sender run 2 after fail");
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data_1.recipient_id,
        TransferStatus::WaitingCounterparty
    ));
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data_2.recipient_id,
        TransferStatus::WaitingCounterparty
    ));
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data_3.recipient_id,
        TransferStatus::WaitingConfirmations
    ));
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data_4.recipient_id,
        TransferStatus::Failed
    ));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn waiting_safe_height() {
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
    party_1.wait_for_refresh(Some(&asset.asset_id));

    // 2nd transfer: wallet 1 > wallet 2 with min_confirmations = 2
    // txid_1 has only one confirmation, so transfer parks in WaitingSafeHeight
    let receive_data_2 = party_2
        .wallet
        .blind_receive(
            Some(party_2.online),
            None,
            Assignment::Any,
            ReceiveAmountPolicy::Whatever,
            (now().unix_timestamp() + DURATION_RCV_TRANSFER as i64) as u64,
            TRANSPORT_ENDPOINTS.clone(),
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
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid_2 = party_1.send_retry(&recipient_map_2);
    assert!(!txid_2.is_empty());

    // transfer parks in WaitingSafeHeight because it contains unsafe history
    party_2.wait_for_refresh_raw(None, Some(&[receive_data_2.batch_transfer_idx]));
    assert!(party_2.check_test_transfer_status_recipient(
        &receive_data_2.recipient_id,
        TransferStatus::WaitingSafeHeight
    ));

    // fail the receive transfer in WaitingSafeHeight
    assert!(party_2.fail_transfers_single(receive_data_2.batch_transfer_idx));
    assert!(party_2.check_test_transfer_status_recipient(
        &receive_data_2.recipient_id,
        TransferStatus::Failed
    ));
}

/// failing a witness receive must not leave its pending witness state behind: a payment to its
/// address is then an ordinary (spendable) UTXO, instead of being stuck as pending witness
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn witness_receive_cleanup() {
    initialize();

    let fast_sync = SyncOptions {
        keychain: SyncKeychain::Colored,
        strategy: SyncStrategy::FastSync,
    };
    let full_sync = SyncOptions {
        keychain: SyncKeychain::Colored,
        strategy: SyncStrategy::FullSync,
    };
    // an RGB transfer to a witness receive, broadcast right away (as a donation) since the receive
    // is not going to ACK it
    let send_rgb_to = |party: &mut SinglesigParty, asset_id: &str, receive_data: &ReceiveData| {
        let recipient_map = HashMap::from([(
            asset_id.to_string(),
            vec![Recipient {
                assignment: Assignment::Fungible(66),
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
        party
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
            .txid
    };
    // the BTC part of a transfer to a failed witness receive is an ordinary UTXO, while its RGB part
    // is ignored
    let assert_only_btc_received =
        |rcv_party: &mut SinglesigParty, receive_data: &ReceiveData, txid: &str| {
            let txos = rcv_party.db_txos();
            assert_eq!(txos.len(), 1);
            assert_eq!(txos[0].txid, txid);
            assert!(txos[0].exists);
            assert!(!txos[0].pending_witness);
            let unspents = rcv_party.list_unspents(false);
            let unspent = unspents
                .iter()
                .find(|u| u.utxo.outpoint.txid == txid)
                .unwrap();
            assert!(unspent.rgb_allocations.is_empty());
            assert!(rcv_party.list_assets(&[]).nia.unwrap().is_empty());
            // a refresh doesn't bring the failed receive back
            rcv_party.refresh_result(None, &[]).unwrap();
            assert!(rcv_party.check_test_transfer_status_recipient(
                &receive_data.recipient_id,
                TransferStatus::Failed
            ));
        };

    let mut party = get_funded_party!();
    let asset = party.issue_asset_nia(None);

    //
    // payment after the fail, within the grace time: detected by fast sync as an ordinary UTXO
    //

    let mut rcv_party = get_empty_party!();

    // a witness receive registers its script as pending witness
    let receive_data = rcv_party.witness_receive();
    assert_eq!(rcv_party.db_pending_witness_scripts().len(), 1);

    // fail the receive: the script keeps being watched for a while, in case the counterparty
    // broadcasts anyway
    assert!(rcv_party.fail_transfers_single(receive_data.batch_transfer_idx));
    assert!(
        rcv_party.check_test_transfer_status_recipient(
            &receive_data.recipient_id,
            TransferStatus::Failed
        )
    );
    rcv_party.sync(fast_sync);
    assert_eq!(rcv_party.db_pending_witness_scripts().len(), 1);

    // an RGB transfer to the receive, broadcast anyway: fast sync detects its BTC part as an
    // ordinary UTXO, its RGB part is ignored
    let txid = send_rgb_to(&mut party, &asset.asset_id, &receive_data);
    mine(false);
    // settle the donation, so that its change can be sent again
    party.refresh_result(None, &[]).unwrap();
    rcv_party.sync(fast_sync);
    assert_only_btc_received(&mut rcv_party, &receive_data, &txid);
    assert!(rcv_party.db_pending_witness_scripts().is_empty());
    // the UTXO is usable (e.g. to allocate a blind receive)
    rcv_party.blind_receive();

    //
    // payment after the fail, past the grace time: only a full sync detects it
    //

    let mut rcv_party = get_empty_party!();
    let receive_data = rcv_party.witness_receive();
    assert!(rcv_party.fail_transfers_single(receive_data.batch_transfer_idx));

    // the script is dropped by the next sync once the grace time has elapsed
    rcv_party
        .wallet
        .go_online(OnlineOptions {
            failed_witness_receive_grace_secs: 0,
            ..test_go_online_options(None)
        })
        .unwrap();
    rcv_party.sync(fast_sync);
    assert!(rcv_party.db_pending_witness_scripts().is_empty());

    // an RGB transfer to the receive is not detected by fast sync anymore, a full sync is needed
    let txid = send_rgb_to(&mut party, &asset.asset_id, &receive_data);
    mine(false);
    party.refresh_result(None, &[]).unwrap();
    rcv_party.sync(fast_sync);
    assert!(rcv_party.db_txos().is_empty());
    rcv_party.sync(full_sync);
    assert_only_btc_received(&mut rcv_party, &receive_data, &txid);
    rcv_party.blind_receive();

    //
    // payment before the fail (donation broadcast, then consignment refused): the TXO has been
    // detected as pending witness and must be unflagged by the fail
    //

    let mut rcv_party = get_empty_party!();
    let _guard = stop_mining();
    // an out-of-band receive, so that the consignment can be provided (and refused) manually
    let receive_data = rcv_party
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
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(66),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: Some(WitnessData {
                amount_sat: 1000,
                blinding: None,
            }),
            transport_endpoints: vec![],
        }],
    )]);
    let OperationResult { txid, .. } = party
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
    rcv_party.sync(fast_sync);
    let txos = rcv_party.db_txos();
    assert_eq!(txos.len(), 1);
    assert_eq!(txos[0].txid, txid);
    assert!(txos[0].pending_witness);
    assert!(rcv_party.db_pending_witness_scripts().is_empty());
    let outpoint = txos[0].outpoint();
    // the UTXO is not usable while flagged as pending witness
    let result = rcv_party.wallet.blind_receive(
        Some(rcv_party.online),
        None,
        Assignment::Any,
        ReceiveAmountPolicy::Whatever,
        default_rcv_expiration(),
        TRANSPORT_ENDPOINTS.clone(),
        MIN_CONFIRMATIONS,
        None,
        None,
    );
    assert!(matches!(result, Err(Error::InsufficientAllocationSlots)));

    // refuse the consignment (invalid after tampering with a transition): the TXO becomes an
    // ordinary UTXO
    let consignment_path = party
        .wallet
        .get_send_consignment_path(&asset.asset_id, &txid)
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
    let invalid_file = tempfile::NamedTempFile::with_prefix("witness_receive_cleanup::").unwrap();
    consignment.save_file(invalid_file.path()).unwrap();
    let refreshed = rcv_party
        .wallet
        .provide_out_of_band_consignment(
            rcv_party.online,
            invalid_file.path().to_string_lossy().to_string(),
            vec![],
        )
        .unwrap();
    assert_eq!(
        refreshed.into_values().next().unwrap().updated_status,
        Some(TransferStatus::Failed)
    );
    assert!(!rcv_party.db_txo(&outpoint).unwrap().pending_witness);
    assert_only_btc_received(&mut rcv_party, &receive_data, &txid);
    rcv_party.blind_receive();
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn ack_failure() {
    initialize();

    let amount: u64 = 66;
    let expiration_secs: u64 = 20;
    let skew_margin: u32 = 5;
    MOCK_CLOCK_SKEW_MARGIN.replace(Some(skew_margin));
    // no proxy retention grace, so the receives (whose transfers stay pending on the proxy as their
    // ACKs fail) can be failed once their invoices have expired
    MOCK_RETENTION_GRACE.replace(Some(0));
    MOCK_MIN_RETENTION_GRACE.replace(Some(0));

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // issue
    let asset = party.issue_asset_nia(Some(&[AMOUNT]));

    let (server, _mock, _) = failing_ack_proxy(Arc::new(AtomicBool::new(true)));
    let failing_ack_endpoint = format!("rpc://{}/json-rpc", server.host_with_port());

    // send to 2 recipients, with transfers expiring soon (the invoices sufficiently after the
    // operation, see v1.0-changes-spec.md 6.1)
    let expiration = (now().unix_timestamp() + expiration_secs as i64) as u64;
    let invoice_expiration = expiration + 2 * skew_margin as u64;
    let receive_data_1 = rcv_party
        .blind_receive_with_endpoints(Some(invoice_expiration), vec![failing_ack_endpoint.clone()]);
    let receive_data_2 = rcv_party
        .blind_receive_with_endpoints(Some(invoice_expiration), vec![failing_ack_endpoint.clone()]);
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
                transport_endpoints: vec![failing_ack_endpoint.clone()],
            },
            Recipient {
                assignment: Assignment::Fungible(amount),
                recipient_id: receive_data_2.recipient_id.clone(),
                public_key: Some(receive_data_2.public_key.clone()),
                expiration_timestamp: Some(receive_data_2.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: vec![failing_ack_endpoint.clone()],
            },
        ],
    )]);
    // the ACKs are exchanged via the sender proxy
    let send_result = party
        .wallet
        .send(
            party.online,
            recipient_map,
            false,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            expiration,
            Some(failing_ack_endpoint),
        )
        .unwrap();
    assert!(!send_result.txid.is_empty());

    // refreshing the receives fails to post the ACK
    let refresh_res = rcv_party.refresh_result(None, &[]).unwrap();
    for batch_transfer_idx in [
        receive_data_1.batch_transfer_idx,
        receive_data_2.batch_transfer_idx,
    ] {
        let refreshed = refresh_res.get(&batch_transfer_idx).unwrap();
        assert!(refreshed.updated_status.is_none());
        assert_matches!(refreshed.failure, Some(Error::Proxy { .. }));
    }
    // refreshing the send fails to get the ACK
    let refresh_res = party.refresh_result(None, &[]).unwrap();
    let refreshed = refresh_res.get(&send_result.batch_transfer_idx).unwrap();
    assert!(refreshed.updated_status.is_none());
    assert_matches!(refreshed.failure, Some(Error::Proxy { .. }));

    // before expiration the error could be transient, so the transfers cannot be failed
    let result = rcv_party.fail_transfers(Some(receive_data_1.batch_transfer_idx), false, false);
    assert_matches!(result, Err(Error::Proxy { .. }));
    let result = party.fail_transfers(Some(send_result.batch_transfer_idx), false, false);
    assert_matches!(result, Err(Error::Proxy { .. }));
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data_1.recipient_id,
        TransferStatus::WaitingCounterparty
    ));
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data_2.recipient_id,
        TransferStatus::WaitingCounterparty
    ));
    assert!(
        party.check_test_transfer_status_sender(
            &send_result.txid,
            TransferStatus::WaitingCounterparty
        )
    );

    // wait for the transfers to expire, on the sender proxy's clock too, and for the invoices
    // (which expire later) to expire as well, on the recipient proxy's clock too
    let wait_until = (invoice_expiration + skew_margin as u64) as i64;
    let wait_secs = (wait_until - now().unix_timestamp()).clamp(0, i64::MAX) as u64 + 2;
    std::thread::sleep(std::time::Duration::from_secs(wait_secs));

    // once expired, the transfers can be failed both explicitly and as expired ones
    assert!(rcv_party.fail_transfers_single(receive_data_1.batch_transfer_idx));
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data_1.recipient_id,
        TransferStatus::Failed
    ));
    assert!(rcv_party.fail_transfers_all());
    assert!(rcv_party.check_test_transfer_status_recipient(
        &receive_data_2.recipient_id,
        TransferStatus::Failed
    ));
    assert!(party.fail_transfers_single(send_result.batch_transfer_idx));
    assert!(party.check_test_transfer_status_sender(&send_result.txid, TransferStatus::Failed));
}

/// An expired blind receive keeps its blinded UTXO reserved until the invoice expiration has
/// passed on the proxy's clock too and the proxy then confirms no transfer is pending
/// (`v1.0-changes-spec.md` 6.1).
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn blind_receive_waits_for_proxy() {
    initialize();

    let expiration_secs: i64 = 5;
    let skew_margin: u32 = 5;
    MOCK_CLOCK_SKEW_MARGIN.replace(Some(skew_margin));
    MOCK_RETENTION_GRACE.replace(Some(3600));

    let mut party = get_funded_party!();

    let fail_list = Arc::new(AtomicBool::new(false));
    let (server, _mock) = failing_list_proxy(fail_list.clone());
    let endpoint = format!("rpc://{}/json-rpc", server.host_with_port());

    let expiration = now().unix_timestamp() + expiration_secs;
    let receive_data = party.blind_receive_with_endpoints(Some(expiration as u64), vec![endpoint]);
    let batch_transfer_idx = receive_data.batch_transfer_idx;

    // past the invoice expiration, but not on the proxy's clock: the receive cannot be failed
    let wait_secs = (expiration - now().unix_timestamp()).clamp(0, i64::MAX) as u64 + 1;
    std::thread::sleep(std::time::Duration::from_secs(wait_secs));
    assert!(!party.fail_transfers_all());
    let result = party.fail_transfers(Some(batch_transfer_idx), false, false);
    assert_matches!(result, Err(Error::CannotFailBatchTransfer));

    // past it on the proxy's clock too, but the proxy cannot tell whether a transfer is pending
    let wait_secs = (expiration + i64::from(skew_margin) - now().unix_timestamp())
        .clamp(0, i64::MAX) as u64
        + 1;
    std::thread::sleep(std::time::Duration::from_secs(wait_secs));
    fail_list.store(true, Ordering::Relaxed);
    assert!(!party.fail_transfers_all());
    let result = party.fail_transfers(Some(batch_transfer_idx), false, false);
    assert_matches!(result, Err(Error::CannotFailBatchTransfer));
    assert!(party.check_test_transfer_status_recipient(
        &receive_data.recipient_id,
        TransferStatus::WaitingCounterparty
    ));

    // once the proxy reports no pending transfer the receive is failed
    fail_list.store(false, Ordering::Relaxed);
    assert!(party.fail_transfers_all());
    assert!(
        party.check_test_transfer_status_recipient(
            &receive_data.recipient_id,
            TransferStatus::Failed
        )
    );
}

/// An expired blind receive whose proxy cannot be asked keeps its blinded UTXO reserved until the
/// proxy retention grace has passed (`v1.0-changes-spec.md` 6.1).
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn blind_receive_waits_for_retention_grace() {
    initialize();

    let expiration_secs: i64 = 5;
    let skew_margin: u32 = 2;
    let retention_grace: u32 = 10;
    MOCK_CLOCK_SKEW_MARGIN.replace(Some(skew_margin));
    MOCK_RETENTION_GRACE.replace(Some(retention_grace));

    let mut party = get_funded_party!();

    let fail_list = Arc::new(AtomicBool::new(true));
    let (server, _mock) = failing_list_proxy(fail_list);
    let endpoint = format!("rpc://{}/json-rpc", server.host_with_port());

    let expiration = now().unix_timestamp() + expiration_secs;
    let receive_data = party.blind_receive_with_endpoints(Some(expiration as u64), vec![endpoint]);

    // past the invoice expiration on the proxy's clock, but within its retention grace
    let wait_secs = (expiration + i64::from(skew_margin) - now().unix_timestamp())
        .clamp(0, i64::MAX) as u64
        + 1;
    std::thread::sleep(std::time::Duration::from_secs(wait_secs));
    assert!(!party.fail_transfers_all());
    assert!(party.check_test_transfer_status_recipient(
        &receive_data.recipient_id,
        TransferStatus::WaitingCounterparty
    ));

    // past the retention grace, on the proxy's clock too, the receive is failed
    let retention_deadline = expiration + i64::from(retention_grace) + i64::from(skew_margin);
    let wait_secs = (retention_deadline - now().unix_timestamp()).clamp(0, i64::MAX) as u64 + 1;
    std::thread::sleep(std::time::Duration::from_secs(wait_secs));
    assert!(party.fail_transfers_all());
    assert!(
        party.check_test_transfer_status_recipient(
            &receive_data.recipient_id,
            TransferStatus::Failed
        )
    );
}

#[cfg(feature = "esplora")]
#[test]
#[parallel]
fn all_out_of_band_failure_checks_chain() {
    for explicit in [false, true] {
        for indexer_error in [false, true] {
            let mut batch = MockOutgoingBatch::new(&[], None);
            batch.indexer.reset();
            let chain_check = batch
                .indexer
                .mock("GET", format!("/tx/{}/status", batch.txid).as_str())
                // A non-retryable error keeps this assertion to one chain lookup.
                .with_status(if indexer_error { 502 } else { 200 })
                .with_body(r#"{"confirmed":false}"#)
                .expect(1)
                .create();
            let missing_tx = batch
                .indexer
                .mock("GET", format!("/tx/{}/raw", batch.txid).as_str())
                .with_status(404)
                .expect(if indexer_error { 0 } else { 1 })
                .create();
            let txn = batch.wallet.database().begin_transaction().unwrap();
            let outcome =
                batch
                    .wallet
                    .fail_transfers_impl(&txn, explicit.then_some(batch.idx), false, true);
            if indexer_error {
                assert!(outcome.is_err());
                assert_eq!(txn.iter_reserved_txos().unwrap().len(), 1);
                assert_eq!(
                    txn.iter_batch_transfers().unwrap()[0].status,
                    TransferStatus::WaitingCounterparty
                );
            } else {
                let outcome = outcome.unwrap();
                assert!(outcome.transfers_changed);
                assert!(!outcome.cannot_fail);
                assert!(txn.iter_reserved_txos().unwrap().is_empty());
                assert_eq!(
                    txn.iter_batch_transfers().unwrap()[0].status,
                    TransferStatus::Failed
                );
            }
            chain_check.assert();
            missing_tx.assert();
            txn.commit().unwrap();
        }
    }
}

#[cfg(feature = "esplora")]
#[test]
#[parallel]
fn partial_proxy_acks_and_signed_nack_do_not_establish_release() {
    for acks in [[Some(true), None], [Some(true), Some(false)]] {
        for deliberate in [true, false] {
            let mut batch = MockOutgoingBatch::new(&acks, None);
            let txn = batch.wallet.database().begin_transaction().unwrap();
            let data = txn.get_db_data(false).unwrap();
            let bt = &data.batch_transfers[0];
            assert!(matches!(
                batch
                    .wallet
                    .try_fail_batch_transfer(&txn, bt, &data, deliberate)
                    .unwrap(),
                TryFailBatchTransferOutcome::Failed
            ));
            assert!(txn.iter_reserved_txos().unwrap().is_empty());
            txn.commit().unwrap();
        }
    }
}

#[cfg(feature = "esplora")]
#[test]
#[parallel]
fn indexer_error_keeps_mixed_batch_reserved() {
    for acks in [[Some(true), Some(true)], [Some(true), None]] {
        let mut batch = MockOutgoingBatch::new(&acks, Some(true));
        batch.indexer.reset();
        batch
            .indexer
            .mock("GET", format!("/tx/{}/status", batch.txid).as_str())
            .with_status(503)
            .create();
        let txn = batch.wallet.database().begin_transaction().unwrap();
        let data = txn.get_db_data(false).unwrap();
        assert!(
            batch
                .wallet
                .try_fail_batch_transfer(&txn, &data.batch_transfers[0], &data, true)
                .is_err()
        );
        assert!(
            batch
                .wallet
                .fail_transfers_impl(&txn, None, false, true)
                .is_err()
        );
        assert_eq!(txn.iter_reserved_txos().unwrap().len(), 1);
        assert_eq!(
            txn.iter_batch_transfers().unwrap()[0].status,
            TransferStatus::WaitingCounterparty
        );
        txn.commit().unwrap();
    }
}

#[cfg(feature = "esplora")]
#[test]
#[parallel]
fn unavailable_or_untrusted_proxy_waits_for_broadcast_deadline() {
    for response in [
        s!("not JSON"),
        s!(r#"{"jsonrpc":"2.0","id":null,"error":{"code":-104,"message":"lost operation"}}"#),
        serde_json::json!({"jsonrpc":"2.0","id":null,"result":{
            "acks":{"proxy-0":true},"signatures":{"proxy-0":"00".repeat(64)}
        }})
        .to_string(),
    ] {
        let mut batch = MockOutgoingBatch::new(&[None], None);
        batch.proxy.reset();
        batch
            .proxy
            .mock("POST", "/json-rpc")
            .with_body(response)
            .create();
        let txn = batch.wallet.database().begin_transaction().unwrap();
        let bt = txn.iter_batch_transfers().unwrap().remove(0);
        let mut updated: DbBatchTransferActMod = bt.into();
        updated.broadcast_deadline = ActiveValue::Set(Some(now().unix_timestamp() + 3600));
        txn.update_batch_transfer(&mut updated).unwrap();
        txn.commit().unwrap();
        batch.assert_pending();
        let txn = batch.wallet.database().begin_transaction().unwrap();
        updated.broadcast_deadline = ActiveValue::Set(Some(now().unix_timestamp() - 1800));
        txn.update_batch_transfer(&mut updated).unwrap();
        assert!(
            batch
                .wallet
                .fail_transfers_impl(&txn, None, false, true)
                .unwrap()
                .transfers_changed
        );
        assert!(txn.iter_reserved_txos().unwrap().is_empty());
        txn.commit().unwrap();
    }
}
