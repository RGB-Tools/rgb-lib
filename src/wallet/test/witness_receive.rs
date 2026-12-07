use super::*;

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn success() {
    initialize();

    let amount = 69;
    let expiration_secs = 60i64;
    let mut party = get_funded_party!();

    // only mandatory fields
    let bak_info_before = party.db_backup_info();
    let expiration_timestamp = default_rcv_expiration();
    let receive_data = party
        .wallet
        .witness_receive(
            Some(party.online),
            None,
            Assignment::Any,
            ReceiveAmountPolicy::Whatever,
            expiration_timestamp,
            TRANSPORT_ENDPOINTS.clone(),
            MIN_CONFIRMATIONS,
            None,
            None,
            None,
        )
        .unwrap();
    let bak_info_after = party.db_backup_info();
    assert!(bak_info_after.last_operation_timestamp > bak_info_before.last_operation_timestamp);
    assert_eq!(receive_data.expiration_timestamp, expiration_timestamp);
    let decoded_invoice = Invoice::new(receive_data.invoice).unwrap();
    assert_eq!(
        decoded_invoice.invoice_data.network,
        party.get_wallet_data().bitcoin_network
    );
    let transfer = party.get_test_transfer_recipient(&receive_data.recipient_id);
    let (_, batch_transfer) = party.get_test_transfer_related(&transfer);
    assert_eq!(batch_transfer.min_confirmations, MIN_CONFIRMATIONS);

    // asset ID + expiration + 0 min confirmations
    let asset = party.issue_asset_cfa(None, None);
    let asset_id = asset.asset_id;
    let expiration_timestamp = (now().unix_timestamp() + expiration_secs) as u64;
    let min_confirmations = 0;
    let receive_data = party
        .wallet
        .witness_receive(
            Some(party.online),
            Some(asset_id.clone()),
            Assignment::Fungible(amount),
            ReceiveAmountPolicy::Whatever,
            expiration_timestamp,
            TRANSPORT_ENDPOINTS.clone(),
            min_confirmations,
            None,
            None,
            None,
        )
        .unwrap();
    assert_eq!(receive_data.expiration_timestamp, expiration_timestamp);
    let transfer = party.get_test_transfer_recipient(&receive_data.recipient_id);
    let (_, batch_transfer) = party.get_test_transfer_related(&transfer);
    assert_eq!(batch_transfer.min_confirmations, min_confirmations);
    let invoice = Invoice::new(receive_data.invoice.clone()).unwrap();
    let invoice_data = invoice.invoice_data();
    assert_eq!(invoice_data.asset_schema, Some(AssetSchema::Cfa));

    // Invoice checks
    let invoice = Invoice::new(receive_data.invoice).unwrap();
    let invoice_data = invoice.invoice_data();
    assert_eq!(invoice_data.recipient_id, receive_data.recipient_id);
    assert_eq!(invoice_data.asset_schema, Some(AssetSchema::Cfa));
    assert_eq!(invoice_data.asset_id, Some(asset_id));
    assert_eq!(invoice_data.assignment, Assignment::Fungible(amount));
    assert_eq!(invoice_data.network, BitcoinNetwork::Regtest);
    assert_eq!(
        invoice_data.expiration_timestamp,
        Some(expiration_timestamp)
    );
    assert_eq!(
        invoice_data.transport_endpoints,
        TRANSPORT_ENDPOINTS.clone()
    );

    // check recipient ID
    let result = RecipientInfo::new(receive_data.recipient_id);
    assert!(result.is_ok());

    // transport endpoints: multiple endpoints, allowing more than the limit
    MOCK_MAX_TRANSPORT_ENDPOINTS.replace(Some(3));
    let transport_endpoints = vec![
        format!("rpc://{}", "127.0.0.1:3000/json-rpc"),
        format!("rpc://{}", "127.0.0.1:3001/json-rpc"),
        format!("rpc://{}", "127.0.0.1:3002/json-rpc"),
    ];
    let result = party.wallet.witness_receive(
        Some(party.online),
        None,
        Assignment::Any,
        ReceiveAmountPolicy::Whatever,
        default_rcv_expiration(),
        transport_endpoints.clone(),
        MIN_CONFIRMATIONS,
        None,
        None,
        None,
    );
    MOCK_MAX_TRANSPORT_ENDPOINTS.replace(None);
    assert!(result.is_ok());
    let transfer = party.get_test_transfer_recipient(&result.unwrap().recipient_id);
    let tte_data = party.db_transfer_transport_endpoints_data(transfer.idx);
    assert_eq!(tte_data.len(), transport_endpoints.len());
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn schema_assignment_combinations() {
    initialize();

    let mut party = get_funded_party!();
    // more UTXOs to have free allocation slots for the issuances
    party.create_utxos_default();

    check_receive_schema_assignment_combinations(
        &mut party,
        |w,
         online,
         asset_id,
         assignment,
         receive_amount_policy,
         expiration,
         endpoints,
         min_confirmations,
         encryption| {
            w.witness_receive(
                online,
                asset_id,
                assignment,
                receive_amount_policy,
                expiration,
                endpoints,
                min_confirmations,
                encryption,
                None,
                None,
            )
        },
    );
}

#[test]
#[parallel]
fn fail() {
    let data_dir = PrivateDataDir::new();
    let mut wallet = data_dir.wallet(true, None);

    // online needed when transport endpoints are provided
    let result = wallet
        .witness_receive(
            None,
            None,
            Assignment::Any,
            ReceiveAmountPolicy::Whatever,
            (now().unix_timestamp() + 60) as u64,
            TRANSPORT_ENDPOINTS.clone(),
            MIN_CONFIRMATIONS,
            None,
            None,
            None,
        )
        .unwrap_err();
    #[cfg(feature = "_online")]
    assert_matches!(result, Error::OnlineNeeded);
    #[cfg(not(feature = "_online"))]
    assert_matches!(result, Error::Offline);

    // 0 expiration (out-of-band exchange, no online needed)
    let result = wallet
        .witness_receive(
            None,
            None,
            Assignment::Any,
            ReceiveAmountPolicy::Whatever,
            (now().unix_timestamp() - 1) as u64,
            vec![],
            MIN_CONFIRMATIONS,
            None,
            None,
            None,
        )
        .unwrap_err();
    assert_matches!(result, Error::InvalidExpiration);

    // expiration too far in the future
    let result = wallet
        .witness_receive(
            None,
            None,
            Assignment::Any,
            ReceiveAmountPolicy::Whatever,
            (now().unix_timestamp() + i64::from(MAX_EXPIRATION_SECS) + 1) as u64,
            vec![],
            MIN_CONFIRMATIONS,
            None,
            None,
            None,
        )
        .unwrap_err();
    assert_matches!(result, Error::InvalidExpiration);

    // receive amount policy requiring an amount, without an amount, refused before an address is
    // revealed
    let last_revealed = wallet
        .bdk_wallet()
        .spk_index()
        .last_revealed_index(KeychainKind::External);
    for (assignment, receive_amount_policy) in [
        (Assignment::Any, ReceiveAmountPolicy::Exact),
        (Assignment::Any, ReceiveAmountPolicy::AtLeast),
        (Assignment::Fungible(0), ReceiveAmountPolicy::Exact),
    ] {
        let result = wallet
            .witness_receive(
                None,
                None,
                assignment,
                receive_amount_policy,
                (now().unix_timestamp() + 60) as u64,
                vec![],
                MIN_CONFIRMATIONS,
                None,
                None,
                None,
            )
            .unwrap_err();
        assert_matches!(result, Error::NoReceiveAmount);
    }
    assert_eq!(
        wallet
            .bdk_wallet()
            .spk_index()
            .last_revealed_index(KeychainKind::External),
        last_revealed
    );

    // transport endpoints: more than 1 (checked once online)
    #[cfg(feature = "electrum")]
    {
        initialize();
        let mut party = get_funded_party!();
        let transport_endpoints = vec![format!("rpc://{PROXY_HOST}"), PROXY_ENDPOINT_AUTH.clone()];
        let result = party.witness_receive_result(transport_endpoints, None);
        let msg = s!("library supports at max 1 transport endpoints");
        assert!(matches!(
            result,
            Err(Error::InvalidTransportEndpoints { details: m }) if m == msg
        ));
    }
}

#[cfg(feature = "_online")]
#[test]
#[parallel]
fn incoming_consignment_prepares_receive_directory() {
    let data_dir = PrivateDataDir::new();
    let wallet = data_dir.wallet(true, None);
    let receive_dir = wallet.get_transfer_dir("receive");
    let path = Wallet::receive_consignment_path_in(&receive_dir);
    let payload = b"received payload";
    let encoded = general_purpose::STANDARD.encode(payload);
    let sender = ed25519_from_seed(&[2; 32]);
    let data = ProxyReceiveData {
        proxy_url: String::new(),
        transfer_id: String::new(),
        sender_proxy: String::new(),
        sender_pubkey: hex::encode(sender.verifying_key().as_bytes()),
        consignment_hash: hex::encode(sha256_digest(payload)),
        recipient_encryption: Encryption::Unsupported,
        batch: false,
    };
    assert!(!path.parent().unwrap().exists());
    for _ in 0..2 {
        assert!(
            wallet
                .decrypt_received_consignment(&encoded, &data, &[1; 32], &receive_dir)
                .unwrap()
        );
        assert_eq!(fs::read(&path).unwrap(), payload);
    }
}
