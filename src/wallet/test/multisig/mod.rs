#[macro_use]
mod utils;

use super::*;
use utils::*;

#[cfg(feature = "electrum")]
#[test]
#[parallel]
#[serial(hub)]
fn threshold_one() {
    initialize();
    for (threshold_colored, threshold_vanilla) in [(1, 1), (1, 2), (2, 1)] {
        run_threshold_one(threshold_colored, threshold_vanilla);
    }
}

#[cfg(feature = "electrum")]
fn approve_threshold_operation<'a, H>(
    operation_idx: i32,
    threshold: u8,
    initiator: &mut MultisigParty<'a>,
    other: &mut MultisigParty<'a>,
) where
    H: OperationHandler,
    H::Details: Sanitizable,
{
    assert_eq!(initiator.get_op(operation_idx).threshold, Some(threshold));
    // At threshold 1, the other cosigner only syncs the completed operation.
    let (mut ackers, mut others) = if threshold == 1 {
        (vec![initiator], vec![other])
    } else {
        (vec![initiator, other], vec![])
    };
    operation_complete::<H>(operation_idx, &mut ackers, &mut [], &mut others, true);
}

#[cfg(feature = "electrum")]
fn run_threshold_one(threshold_colored: u8, threshold_vanilla: u8) {
    println!("threshold_colored={threshold_colored}, threshold_vanilla={threshold_vanilla}");
    op_counter_reset();

    let bitcoin_network = BitcoinNetwork::Regtest;
    let random_str: String = rand::rng()
        .sample_iter(&Alphanumeric)
        .take(6)
        .map(char::from)
        .collect();
    let wlt_1_keys = generate_keys(bitcoin_network, WitnessVersion::Taproot);
    let wlt_2_keys = generate_keys(bitcoin_network, WitnessVersion::Taproot);
    let cosigners = vec![
        Cosigner::from_keys(&wlt_1_keys, None),
        Cosigner::from_keys(&wlt_2_keys, None),
    ];
    let cosigner_xpubs: Vec<String> = cosigners
        .iter()
        .map(|c| c.account_xpub_colored.clone())
        .collect();
    let root_keypair = KeyPair::new();
    let cosigner_tokens: Vec<String> = cosigner_xpubs
        .iter()
        .map(|xpub| create_token(&root_keypair, Role::Cosigner(xpub.clone()), None))
        .collect();
    write_hub_config(
        &cosigner_xpubs,
        threshold_colored,
        threshold_vanilla,
        root_keypair.public().to_bytes_hex(),
        None,
    );
    restart_multisig_hub();

    let multisig_wlt_keys = MultisigKeys::new(cosigners, threshold_colored, threshold_vanilla);
    let mut wlt_1_multisig = get_test_ms_wallet(&multisig_wlt_keys, format!("{random_str}_1"));
    let wlt_1_multisig_online = ms_go_online(&mut wlt_1_multisig, &cosigner_tokens[0]);
    let mut wlt_2_multisig = get_test_ms_wallet(&multisig_wlt_keys, format!("{random_str}_2"));
    let wlt_2_multisig_online = ms_go_online(&mut wlt_2_multisig, &cosigner_tokens[1]);
    let wlt_1_singlesig = get_test_wallet_with_keys(&wlt_1_keys);
    let wlt_2_singlesig = get_test_wallet_with_keys(&wlt_2_keys);
    let mut wlt_1 = ms_party!(
        &wlt_1_singlesig,
        &mut wlt_1_multisig,
        wlt_1_multisig_online,
        &cosigner_xpubs[0]
    );
    let mut wlt_2 = ms_party!(
        &wlt_2_singlesig,
        &mut wlt_2_multisig,
        wlt_2_multisig_online,
        &cosigner_xpubs[1]
    );

    send_sats_to_address(wlt_1.get_address(), Some(30_000));
    mine(false);

    // UTXO creation requires the vanilla threshold, independently of the colored one.
    let op_init = wlt_1.create_utxos_init(false, None, None, FEE_RATE);
    approve_threshold_operation::<CreateUtxosHandler>(
        op_init.operation_idx,
        threshold_vanilla,
        &mut wlt_1,
        &mut wlt_2,
    );
    check_last_transaction(
        &mut [&mut wlt_1, &mut wlt_2],
        &op_init.psbt,
        &TransactionType::CreateUtxos,
    );
    mine(false);

    let IssuedAsset::Ifa(asset) = issue_asset(
        &mut wlt_1,
        &mut [&mut wlt_2],
        AssetSchema::Ifa,
        Some(&[AMOUNT_SMALL]),
        Some(&[AMOUNT_INFLATION]),
    ) else {
        unreachable!()
    };
    // Burning requires the colored threshold, independently of the vanilla one.
    let op_init = wlt_2.burn_init(&asset.asset_id, 1, None);
    approve_threshold_operation::<BurnHandler>(
        op_init.operation_idx,
        threshold_colored,
        &mut wlt_2,
        &mut wlt_1,
    );
    settle_transfer(
        &mut [&mut wlt_1, &mut wlt_2],
        &mut [] as &mut [&mut MultisigParty],
        Some(&asset.asset_id),
        None,
        Some(&op_init.psbt),
        false,
    );
    let remaining = AMOUNT_SMALL - 1;
    check_asset_balance(
        &[&wlt_1, &wlt_2],
        &asset.asset_id,
        (remaining, remaining, remaining),
    );

    let mut receiver = get_funded_party!();

    // Sending BTC uses the vanilla threshold.
    let amount_sat = 1000;
    let op_init = wlt_1.send_btc_init(&receiver.get_address(), amount_sat);
    approve_threshold_operation::<SendBtcHandler>(
        op_init.operation_idx,
        threshold_vanilla,
        &mut wlt_1,
        &mut wlt_2,
    );
    check_last_transaction(
        &mut [&mut wlt_1, &mut wlt_2],
        &op_init.psbt,
        &TransactionType::SendBtc,
    );
    let txid = Psbt::from_str(&op_init.psbt)
        .unwrap()
        .get_txid()
        .to_string();
    mine_tx(&txid);
    let transactions = receiver.list_transactions_with_sync();
    let received = transactions.iter().find(|tx| tx.txid == txid).unwrap();
    assert_eq!(received.received, amount_sat);
    assert!(received.confirmation_time.is_some());

    // Sending RGB uses the colored threshold, including consignment posting at threshold 1.
    let receive_data = receiver.blind_receive();
    let amount = 2;
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount),
            recipient_id: receive_data.recipient_id,
            public_key: Some(receive_data.public_key),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let op_init = wlt_2.send_init(recipient_map);
    approve_threshold_operation::<SendRgbHandler>(
        op_init.operation_idx,
        threshold_colored,
        &mut wlt_2,
        &mut wlt_1,
    );
    settle_transfer(
        &mut [&mut wlt_1, &mut wlt_2],
        &mut [&mut receiver],
        Some(&asset.asset_id),
        None,
        Some(&op_init.psbt),
        true,
    );
    check_last_transaction(
        &mut [&mut wlt_1, &mut wlt_2],
        &op_init.psbt,
        &TransactionType::RgbSend,
    );
    check_transfer_status(
        &[&wlt_1, &wlt_2],
        &[Some(&asset.asset_id)],
        None,
        None,
        TransferStatus::Settled,
    );
    check_transfer_status(
        &[&receiver],
        &[Some(&asset.asset_id)],
        None,
        None,
        TransferStatus::Settled,
    );
    let remaining = remaining - amount;
    check_asset_balance(
        &[&wlt_1, &wlt_2],
        &asset.asset_id,
        (remaining, remaining, remaining),
    );
    check_asset_balance(&[&receiver], &asset.asset_id, (amount, amount, amount));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
#[serial(hub)]
fn success() {
    initialize();
    op_counter_reset();

    let bitcoin_network = BitcoinNetwork::Regtest;
    let threshold_colored = 3;
    let threshold_vanilla = 3;
    let random_str: String = rand::rng()
        .sample_iter(&Alphanumeric)
        .take(6)
        .map(char::from)
        .collect();

    // multisig wallet keys
    let wlt_1_keys = generate_keys(bitcoin_network, WitnessVersion::Taproot);
    let wlt_2_keys = generate_keys(bitcoin_network, WitnessVersion::Taproot);
    let wlt_3_keys = generate_keys(bitcoin_network, WitnessVersion::Taproot);
    let wlt_4_keys = generate_keys(bitcoin_network, WitnessVersion::Taproot);

    // cosigners
    let cosigners = vec![
        Cosigner::from_keys(&wlt_1_keys, None),
        Cosigner::from_keys(&wlt_2_keys, None),
        Cosigner::from_keys(&wlt_3_keys, None),
        Cosigner::from_keys(&wlt_4_keys, None),
    ];
    let cosigner_xpubs: Vec<String> = cosigners
        .iter()
        .map(|c| c.account_xpub_colored.clone())
        .collect();

    // biscuit token setup
    // - roots
    let root_keypair = KeyPair::new();
    let root_public_key = root_keypair.public();
    // - cosigners
    let mut cosigner_tokens = vec![];
    for cosigner_xpub in &cosigner_xpubs {
        cosigner_tokens.push(create_token(
            &root_keypair,
            Role::Cosigner(cosigner_xpub.clone()),
            None,
        ));
    }
    // - watch-only
    let wo_token = create_token(&root_keypair, Role::WatchOnly, None);

    // hub setup
    write_hub_config(
        &cosigner_xpubs,
        threshold_colored,
        threshold_vanilla,
        root_public_key.to_bytes_hex(),
        None,
    );
    restart_multisig_hub();

    // multisig wallets
    let multisig_wlt_keys =
        MultisigKeys::new(cosigners.clone(), threshold_colored, threshold_vanilla);
    let mut wlt_1_multisig = get_test_ms_wallet(&multisig_wlt_keys, format!("{random_str}_1"));
    let wlt_1_multisig_online = ms_go_online(&mut wlt_1_multisig, &cosigner_tokens[0]);
    let mut wlt_2_multisig = get_test_ms_wallet(&multisig_wlt_keys, format!("{random_str}_2"));
    let wlt_2_multisig_online = ms_go_online(&mut wlt_2_multisig, &cosigner_tokens[1]);
    let mut wlt_3_multisig = get_test_ms_wallet(&multisig_wlt_keys, format!("{random_str}_3"));
    let wlt_3_multisig_online = ms_go_online(&mut wlt_3_multisig, &cosigner_tokens[2]);
    let mut wlt_4_multisig = get_test_ms_wallet(&multisig_wlt_keys, format!("{random_str}_4"));
    let wlt_4_multisig_online = ms_go_online(&mut wlt_4_multisig, &cosigner_tokens[3]);

    // singlesig wallets (for signing)
    let wlt_1_singlesig = get_test_wallet_with_keys(&wlt_1_keys);
    let wlt_2_singlesig = get_test_wallet_with_keys(&wlt_2_keys);
    let wlt_3_singlesig = get_test_wallet_with_keys(&wlt_3_keys);
    let wlt_4_singlesig = get_test_wallet_with_keys(&wlt_4_keys);

    // watch-only wallet
    let mut wlt_wo_multisig = get_test_ms_wallet(&multisig_wlt_keys, format!("{random_str}_wo"));
    let wlt_wo_multisig_online = ms_go_online(&mut wlt_wo_multisig, &wo_token);

    // multisig parties
    let mut wlt_1 = ms_party!(
        &wlt_1_singlesig,
        &mut wlt_1_multisig,
        wlt_1_multisig_online,
        &cosigner_xpubs[0]
    );
    let mut wlt_2 = ms_party!(
        &wlt_2_singlesig,
        &mut wlt_2_multisig,
        wlt_2_multisig_online,
        &cosigner_xpubs[1]
    );
    let mut wlt_3 = ms_party!(
        &wlt_3_singlesig,
        &mut wlt_3_multisig,
        wlt_3_multisig_online,
        &cosigner_xpubs[2]
    );
    let mut wlt_4 = ms_party!(
        &wlt_4_singlesig,
        &mut wlt_4_multisig,
        wlt_4_multisig_online,
        &cosigner_xpubs[3]
    );

    // watch-only party
    let mut wlt_wo = ms_party!(&mut wlt_wo_multisig, wlt_wo_multisig_online);

    // check descriptors
    let descriptors = multisig_wlt_keys
        .build_descriptors(bitcoin_network)
        .unwrap();
    for wlt in [&wlt_1, &wlt_2, &wlt_3, &wlt_4] {
        let wlt_keys = wlt.multisig.get_keys();
        assert_eq!(wlt_keys, multisig_wlt_keys);
        let wlt_descriptors = wlt.multisig.get_descriptors();
        assert_eq!(wlt_descriptors, descriptors);
    }
    let wlt_keys = wlt_wo.multisig.get_keys();
    assert_eq!(wlt_keys, multisig_wlt_keys);
    let wlt_descriptors = wlt_wo.multisig.get_descriptors();
    assert_eq!(wlt_descriptors, descriptors);

    // fund wallet 1
    let sats = 30_000;
    send_sats_to_address(wlt_1.get_address(), Some(sats));
    mine(false);

    check_hub_info(&mut [&mut wlt_1, &mut wlt_2, &mut wlt_3]);

    println!("\n=== create UTXOs discarded (wlt_1) ===");
    check_wallets_up_to_date(&mut [&mut wlt_1, &mut wlt_2, &mut wlt_3]);
    let op_init = wlt_1.create_utxos_init(false, None, None, FEE_RATE);
    operation_complete::<CreateUtxosHandler>(
        op_init.operation_idx,
        &mut [&mut wlt_1],
        &mut [&mut wlt_2, &mut wlt_3],
        &mut [],
        false,
    );

    // check PSBT signature inspection
    inspect_create_utxos(
        &mut wlt_1,
        &op_init.psbt,
        None,
        &HashMap::from_iter([(0, sats)]),
        None,
        None,
        0,
    );
    let signed_1 = wlt_1.sign(&op_init.psbt);
    inspect_create_utxos(
        &mut wlt_1,
        &signed_1,
        None,
        &HashMap::from_iter([(0, sats)]),
        None,
        None,
        1,
    );
    let signed_2 = wlt_2.sign(&signed_1);
    inspect_create_utxos(
        &mut wlt_1,
        &signed_2,
        None,
        &HashMap::from_iter([(0, sats)]),
        None,
        None,
        2,
    );
    let signed_3 = wlt_3.sign(&signed_2);
    inspect_create_utxos(
        &mut wlt_1,
        &signed_3,
        None,
        &HashMap::from_iter([(0, sats)]),
        None,
        None,
        3,
    );
    let signed_4 = wlt_4.sign(&signed_3);
    inspect_create_utxos(
        &mut wlt_1,
        &signed_4,
        None,
        &HashMap::from_iter([(0, sats)]),
        None,
        None,
        4,
    );

    println!("\n=== create UTXOs (wlt_1) ===");
    sync_wallets_full(&mut [&mut wlt_4]);
    check_wallets_up_to_date(&mut [&mut wlt_1, &mut wlt_2, &mut wlt_3, &mut wlt_4]);
    let utxo_num = 20;
    let utxo_size = 1000;
    let op_init = wlt_1.create_utxos_init(false, Some(utxo_num), Some(utxo_size), FEE_RATE);
    inspect_create_utxos(
        &mut wlt_1,
        &op_init.psbt,
        None,
        &HashMap::from_iter([(0, sats)]),
        Some(utxo_num),
        Some(utxo_size),
        0,
    );
    operation_complete::<CreateUtxosHandler>(
        op_init.operation_idx,
        &mut [&mut wlt_1, &mut wlt_2, &mut wlt_3],
        &mut [&mut wlt_4],
        &mut [],
        true,
    );
    check_last_transaction(
        &mut [&mut wlt_1, &mut wlt_2, &mut wlt_3],
        &op_init.psbt,
        &TransactionType::CreateUtxos,
    );

    println!("\n=== issue CFA ===");
    let IssuedAsset::Cfa(cfa_asset) = issue_asset(
        &mut wlt_2,
        &mut [&mut wlt_1, &mut wlt_3],
        AssetSchema::Cfa,
        Some(&[200, AMOUNT_SMALL]),
        None,
    ) else {
        unreachable!()
    };

    println!("\n=== send BTC discarded (wlt_3 → wlt_1) ===");
    check_wallets_up_to_date(&mut [&mut wlt_1, &mut wlt_2, &mut wlt_3]);
    let addr = wlt_1.get_address();
    let op_init = wlt_3.send_btc_init(&addr, 999);
    operation_complete::<SendBtcHandler>(
        op_init.operation_idx,
        &mut [],
        &mut [&mut wlt_3, &mut wlt_2],
        &mut [&mut wlt_1],
        false,
    );

    println!("\n=== issue NIA ===");
    let IssuedAsset::Nia(nia_asset_1) = issue_asset(
        &mut wlt_2,
        &mut [&mut wlt_1, &mut wlt_3],
        AssetSchema::Nia,
        Some(&[50, 70, 30]),
        None,
    ) else {
        unreachable!()
    };

    println!("\n=== issue UDA ===");
    let IssuedAsset::Uda(uda_asset) = issue_asset(
        &mut wlt_3,
        &mut [&mut wlt_1, &mut wlt_2],
        AssetSchema::Uda,
        None,
        None,
    ) else {
        unreachable!()
    };

    println!("\n=== export NIA contract (wlt_1) and import it (singlesig) ===");
    let destination_dir = TempDir::new().unwrap();
    let contract_path = wlt_1
        .multisig_ref()
        .export_contract(
            nia_asset_1.asset_id.clone(),
            destination_dir.path().to_string_lossy().to_string(),
        )
        .unwrap();
    let importer = get_test_wallet(true, None);
    importer.import_contract(contract_path, vec![]).unwrap();
    assert_eq!(
        importer
            .get_asset_metadata(nia_asset_1.asset_id.clone())
            .unwrap(),
        wlt_1
            .multisig_ref()
            .get_asset_metadata(nia_asset_1.asset_id.clone())
            .unwrap()
    );

    let mut singlesig_wlt = get_funded_party!();

    println!("\n=== send UDA (wlt_1 → singlesig) ===");
    sync_wallets_full(&mut [&mut wlt_4]);
    check_wallets_up_to_date(&mut [&mut wlt_1, &mut wlt_2, &mut wlt_3, &mut wlt_4]);
    let rcv_data = singlesig_wlt.blind_receive();
    // the out-of-band exchange is unsupported for multisig send
    let out_of_band_recipient_map = HashMap::from([(
        uda_asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::NonFungible,
            recipient_id: rcv_data.recipient_id.clone(),
            public_key: Some(rcv_data.public_key.clone()),
            expiration_timestamp: Some(rcv_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: vec![],
        }],
    )]);
    let err = wlt_1.send_init_res(out_of_band_recipient_map).unwrap_err();
    assert_eq!(err, Error::UnsupportedTransportType);
    let recipient_map = HashMap::from([(
        uda_asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::NonFungible,
            recipient_id: rcv_data.recipient_id.clone(),
            public_key: Some(rcv_data.public_key.clone()),
            expiration_timestamp: Some(rcv_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let op_init = wlt_1.send_init(recipient_map);
    let bt_before = wlt_2.bak_ts();
    operation_complete::<SendRgbHandler>(
        op_init.operation_idx,
        &mut [&mut wlt_1, &mut wlt_2, &mut wlt_3],
        &mut [],
        &mut [&mut wlt_4],
        true,
    );
    assert!(wlt_2.bak_ts() > bt_before);
    check_wallets_up_to_date(&mut [&mut wlt_1, &mut wlt_2, &mut wlt_3]);
    settle_transfer(
        &mut [&mut wlt_1, &mut wlt_2, &mut wlt_3],
        &mut [&mut singlesig_wlt],
        Some(&uda_asset.asset_id),
        None,
        Some(&op_init.psbt),
        true,
    );
    check_transfer_status(
        &[&wlt_1, &wlt_2, &wlt_3],
        &[Some(&uda_asset.asset_id)],
        None,
        None,
        TransferStatus::Settled,
    );
    check_transfer_status(
        &[&singlesig_wlt],
        &[Some(&uda_asset.asset_id)],
        None,
        None,
        TransferStatus::Settled,
    );
    check_asset_balance(&[&singlesig_wlt], &uda_asset.asset_id, (1, 1, 1));
    check_asset_balance(&[&wlt_1, &wlt_2, &wlt_3], &uda_asset.asset_id, (0, 0, 0));

    let last_wlt_4_op = op_init.operation_idx;

    println!("\n=== witness receive UDA (singlesig → wlt_3) ===");
    let receive_data = wlt_3.witness_receive();
    sync_wallets_full(&mut [&mut wlt_1, &mut wlt_2]);
    let recipient_map = HashMap::from([(
        uda_asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::NonFungible,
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
    let txid = singlesig_wlt.send_retry(&recipient_map);
    settle_transfer(
        &mut [&mut singlesig_wlt],
        &mut [&mut wlt_1, &mut wlt_2, &mut wlt_3],
        Some(&uda_asset.asset_id),
        Some(&txid),
        None,
        true,
    );
    check_transfer_status(
        &[&wlt_1, &wlt_2, &wlt_3],
        &[Some(&uda_asset.asset_id)],
        None,
        None,
        TransferStatus::Settled,
    );
    check_transfer_status(
        &[&singlesig_wlt],
        &[Some(&uda_asset.asset_id)],
        None,
        None,
        TransferStatus::Settled,
    );
    check_asset_balance(&[&wlt_1, &wlt_2, &wlt_3], &uda_asset.asset_id, (1, 1, 1));
    check_asset_balance(&[&singlesig_wlt], &uda_asset.asset_id, (0, 0, 0));

    println!("\n=== send RGB discarded (wlt_1 → singlesig) ===");
    let rcv_data_1 = singlesig_wlt.witness_receive();
    let rcv_data_2 = singlesig_wlt.blind_receive();
    let rcv_data_3 = singlesig_wlt.blind_receive();
    let cfa_amount_witness = AMOUNT_SMALL;
    let cfa_amount_blind = 20;
    let recipient_map = HashMap::from([
        (
            cfa_asset.asset_id.clone(),
            vec![
                Recipient {
                    assignment: Assignment::Fungible(cfa_amount_witness),
                    recipient_id: rcv_data_1.recipient_id.clone(),
                    public_key: Some(rcv_data_1.public_key.clone()),
                    expiration_timestamp: Some(rcv_data_1.expiration_timestamp),
                    encryption: Encryption::Optional,
                    witness_data: Some(WitnessData {
                        amount_sat: 1000,
                        blinding: None,
                    }),
                    transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
                },
                Recipient {
                    assignment: Assignment::Fungible(cfa_amount_blind),
                    recipient_id: rcv_data_3.recipient_id.clone(),
                    public_key: Some(rcv_data_3.public_key.clone()),
                    expiration_timestamp: Some(rcv_data_3.expiration_timestamp),
                    encryption: Encryption::Optional,
                    witness_data: None,
                    transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
                },
            ],
        ),
        (
            nia_asset_1.asset_id.clone(),
            vec![Recipient {
                assignment: Assignment::Fungible(AMOUNT_SMALL),
                recipient_id: rcv_data_2.recipient_id.clone(),
                public_key: Some(rcv_data_2.public_key.clone()),
                expiration_timestamp: Some(rcv_data_2.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            }],
        ),
    ]);
    let op_init = wlt_1.send_init(recipient_map);
    operation_complete::<SendRgbHandler>(
        op_init.operation_idx,
        &mut [],
        &mut [&mut wlt_1, &mut wlt_2],
        &mut [&mut wlt_3],
        false,
    );

    println!("\n=== blind receive new asset (singlesig → wlt_1) ===");
    let nia_asset_2 = singlesig_wlt.issue_asset_nia(None);
    let receive_data = wlt_1.blind_receive_with_policy(
        Assignment::Fungible(AMOUNT_SMALL),
        ReceiveAmountPolicy::Exact,
    );
    sync_wallets_full(&mut [&mut wlt_2, &mut wlt_3]);
    // the receive amount policy is propagated to the other cosigners
    for wlt in [&wlt_1, &wlt_2, &wlt_3] {
        let transfer = wlt.get_test_transfer_recipient(&receive_data.recipient_id);
        assert_eq!(
            transfer.receive_amount_policy,
            Some(ReceiveAmountPolicy::Exact)
        );
    }
    let recipient_map = HashMap::from([(
        nia_asset_2.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(AMOUNT_SMALL),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let txid = singlesig_wlt.send_retry(&recipient_map);
    settle_transfer(
        &mut [&mut singlesig_wlt],
        &mut [&mut wlt_1, &mut wlt_2, &mut wlt_3],
        Some(&nia_asset_2.asset_id),
        Some(&txid),
        None,
        true,
    );
    check_transfer_status(
        &[&wlt_1, &wlt_2, &wlt_3],
        &[Some(&uda_asset.asset_id)],
        None,
        None,
        TransferStatus::Settled,
    );
    check_transfer_status(
        &[&singlesig_wlt],
        &[Some(&uda_asset.asset_id)],
        None,
        None,
        TransferStatus::Settled,
    );
    check_asset_balance(
        &[&wlt_1, &wlt_2, &wlt_3],
        &nia_asset_2.asset_id,
        (AMOUNT_SMALL, AMOUNT_SMALL, AMOUNT_SMALL),
    );
    let change = AMOUNT - AMOUNT_SMALL;
    check_asset_balance(
        &[&singlesig_wlt],
        &nia_asset_2.asset_id,
        (change, change, change),
    );

    println!("\n=== send RGB (wlt_1 → singlesig) ===");
    let rcv_data_1 = singlesig_wlt.witness_receive();
    let rcv_data_2 = singlesig_wlt.blind_receive();
    let rcv_data_3 = singlesig_wlt.blind_receive();
    let rcv_data_4 = singlesig_wlt.blind_receive();
    let cfa_amount_witness = AMOUNT_SMALL;
    let cfa_amount_blind = 20;
    let nia_2_amount = 30;
    let recipient_map = HashMap::from([
        (
            cfa_asset.asset_id.clone(),
            vec![
                Recipient {
                    assignment: Assignment::Fungible(cfa_amount_witness),
                    recipient_id: rcv_data_1.recipient_id.clone(),
                    public_key: Some(rcv_data_1.public_key.clone()),
                    expiration_timestamp: Some(rcv_data_1.expiration_timestamp),
                    encryption: Encryption::Optional,
                    witness_data: Some(WitnessData {
                        amount_sat: 1000,
                        blinding: None,
                    }),
                    transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
                },
                Recipient {
                    assignment: Assignment::Fungible(cfa_amount_blind),
                    recipient_id: rcv_data_3.recipient_id.clone(),
                    public_key: Some(rcv_data_3.public_key.clone()),
                    expiration_timestamp: Some(rcv_data_3.expiration_timestamp),
                    encryption: Encryption::Optional,
                    witness_data: None,
                    transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
                },
            ],
        ),
        (
            nia_asset_1.asset_id.clone(),
            vec![Recipient {
                assignment: Assignment::Fungible(AMOUNT_SMALL),
                recipient_id: rcv_data_2.recipient_id.clone(),
                public_key: Some(rcv_data_2.public_key.clone()),
                expiration_timestamp: Some(rcv_data_2.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            }],
        ),
        (
            nia_asset_2.asset_id.clone(),
            vec![Recipient {
                assignment: Assignment::Fungible(nia_2_amount),
                recipient_id: rcv_data_4.recipient_id.clone(),
                public_key: Some(rcv_data_4.public_key.clone()),
                expiration_timestamp: Some(rcv_data_4.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            }],
        ),
    ]);
    let op_init = wlt_1.send_init(recipient_map);
    inspect_send(
        &wlt_2,
        &op_init,
        &cfa_asset,
        &nia_asset_1,
        &nia_asset_2,
        cfa_amount_blind,
        cfa_amount_witness,
        nia_2_amount,
    );
    operation_complete::<SendRgbHandler>(
        op_init.operation_idx,
        &mut [&mut wlt_1, &mut wlt_2, &mut wlt_3],
        &mut [],
        &mut [],
        true,
    );
    settle_transfer(
        &mut [&mut wlt_1, &mut wlt_2, &mut wlt_3],
        &mut [&mut singlesig_wlt],
        None,
        None,
        Some(&op_init.psbt),
        true,
    );
    check_transfer_status(
        &[&wlt_1, &wlt_2, &wlt_3],
        &[
            Some(&cfa_asset.asset_id),
            Some(&nia_asset_1.asset_id),
            Some(&nia_asset_2.asset_id),
        ],
        None,
        None,
        TransferStatus::Settled,
    );
    check_transfer_status(
        &[&singlesig_wlt],
        &[
            Some(&cfa_asset.asset_id),
            Some(&nia_asset_1.asset_id),
            Some(&nia_asset_2.asset_id),
        ],
        None,
        None,
        TransferStatus::Settled,
    );
    check_asset_balance(&[&singlesig_wlt], &cfa_asset.asset_id, (86, 86, 66)); // pending receive (20)
    check_asset_balance(
        &[&wlt_1, &wlt_2, &wlt_3],
        &cfa_asset.asset_id,
        (180, 180, 180),
    );
    check_asset_balance(&[&singlesig_wlt], &nia_asset_1.asset_id, (66, 66, 66));
    check_asset_balance(
        &[&wlt_1, &wlt_2, &wlt_3],
        &nia_asset_1.asset_id,
        (84, 84, 84),
    );
    check_asset_balance(&[&singlesig_wlt], &nia_asset_2.asset_id, (630, 630, 600)); // pending receive (30)
    check_asset_balance(
        &[&wlt_1, &wlt_2, &wlt_3],
        &nia_asset_2.asset_id,
        (36, 36, 36),
    );

    println!("\n=== backup (wlt_1) ===");
    // pre-backup state expectations + check
    let op_init_last_before_backup = op_init;
    let btc_pre_backup_vanilla = (7904, 7904, 7904);
    let btc_pre_backup_colored = (15538, 17914, 17914);
    let tx_type_pre_backup = TransactionType::RgbSend;
    #[rustfmt::skip]
    let assets_pre_backup = HashMap::from([
        (cfa_asset.asset_id.as_str(), (180, 180, 180, 3, TransferStatus::Settled)),
        (nia_asset_1.asset_id.as_str(), (84, 84, 84, 2, TransferStatus::Settled)),
        (nia_asset_2.asset_id.as_str(), (36, 36, 36, 2, TransferStatus::Settled)),
        (uda_asset.asset_id.as_str(), (1, 1, 1, 3, TransferStatus::Settled)),
    ]);
    check_wallet_state(
        &mut wlt_1,
        &op_init_last_before_backup,
        &op_init_last_before_backup,
        btc_pre_backup_vanilla,
        btc_pre_backup_colored,
        &tx_type_pre_backup,
        &assets_pre_backup,
    );
    // actual backup
    let backup_file = backup(&wlt_1, &format!("{random_str}_1"));

    println!("\n=== send with extra (wlt_1 → singlesig) ===");
    // make sure there are allocations for other assets on the same UTXO that will be spent
    let unspents = wlt_1.list_unspents(false);
    let mut unspents_nia_asset_2 = unspents.iter().filter(|u| {
        u.rgb_allocations
            .iter()
            .any(|a| a.asset_id == Some(nia_asset_2.asset_id.clone()))
    });
    assert!(
        unspents_nia_asset_2
            .next()
            .unwrap()
            .rgb_allocations
            .iter()
            .any(|a| a.asset_id != Some(nia_asset_2.asset_id.clone()))
    );
    assert!(unspents_nia_asset_2.next().is_none());
    // send the assets
    let rcv_data = singlesig_wlt.blind_receive();
    let recipient_map = HashMap::from([(
        nia_asset_2.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(10),
            recipient_id: rcv_data.recipient_id.clone(),
            public_key: Some(rcv_data.public_key.clone()),
            expiration_timestamp: Some(rcv_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let op_init = wlt_1.send_init(recipient_map);
    operation_complete::<SendRgbHandler>(
        op_init.operation_idx,
        &mut [&mut wlt_1, &mut wlt_2, &mut wlt_3],
        &mut [],
        &mut [],
        true,
    );
    settle_transfer(
        &mut [&mut wlt_1, &mut wlt_2, &mut wlt_3],
        &mut [&mut singlesig_wlt],
        Some(&nia_asset_2.asset_id),
        None,
        Some(&op_init.psbt),
        true,
    );
    check_transfer_status(
        &[&wlt_1, &wlt_2, &wlt_3],
        &[Some(&nia_asset_2.asset_id)],
        None,
        None,
        TransferStatus::Settled,
    );
    check_transfer_status(
        &[&singlesig_wlt],
        &[Some(&nia_asset_2.asset_id)],
        None,
        None,
        TransferStatus::Settled,
    );
    check_asset_balance(
        &[&wlt_1, &wlt_2, &wlt_3],
        &cfa_asset.asset_id,
        (180, 180, 180),
    );
    check_asset_balance(
        &[&wlt_1, &wlt_2, &wlt_3],
        &nia_asset_1.asset_id,
        (84, 84, 84),
    );
    check_asset_balance(&[&singlesig_wlt], &nia_asset_2.asset_id, (640, 640, 610)); // pending receive (30)
    check_asset_balance(
        &[&wlt_1, &wlt_2, &wlt_3],
        &nia_asset_2.asset_id,
        (26, 26, 26),
    );

    let ifa_amounts = vec![100, 50];
    let IssuedAsset::Ifa(ifa_asset) = issue_asset(
        &mut wlt_1,
        &mut [&mut wlt_2, &mut wlt_3],
        AssetSchema::Ifa,
        Some(&ifa_amounts),
        Some(&[AMOUNT_INFLATION]),
    ) else {
        unreachable!()
    };
    let initial_supply = ifa_amounts.iter().sum::<u64>();
    check_asset_balance(
        &[&wlt_1, &wlt_2, &wlt_3],
        &ifa_asset.asset_id,
        (initial_supply, initial_supply, initial_supply),
    );

    println!("\n=== inflate (wlt_2) ===");
    check_wallets_up_to_date(&mut [&mut wlt_1, &mut wlt_2, &mut wlt_3]);
    let inflation_amounts = [25, 26];
    let op_init = wlt_2.inflate_init(&ifa_asset.asset_id, &inflation_amounts);
    inspect_inflate(&wlt_3, &op_init, &ifa_asset, &inflation_amounts);
    operation_complete::<InflateHandler>(
        op_init.operation_idx,
        &mut [&mut wlt_1, &mut wlt_2, &mut wlt_3],
        &mut [],
        &mut [],
        true,
    );
    settle_transfer(
        &mut [&mut wlt_1, &mut wlt_2, &mut wlt_3],
        &mut [] as &mut [&mut MultisigParty],
        Some(&ifa_asset.asset_id),
        None,
        Some(&op_init.psbt),
        false,
    );
    let new_supply = initial_supply + inflation_amounts.iter().sum::<u64>();
    check_asset_balance(
        &[&wlt_1, &wlt_2, &wlt_3],
        &ifa_asset.asset_id,
        (new_supply, new_supply, new_supply),
    );

    println!("\n=== inflate discarded (wlt_3) ===");
    let op_init = wlt_3.inflate_init(&ifa_asset.asset_id, &[1]);
    operation_complete::<InflateHandler>(
        op_init.operation_idx,
        &mut [],
        &mut [&mut wlt_1, &mut wlt_2],
        &mut [&mut wlt_3],
        false,
    );

    println!("\n=== burn (wlt_1) ===");
    check_wallets_up_to_date(&mut [&mut wlt_1, &mut wlt_2, &mut wlt_3]);
    let burn_amount = 50;
    let op_init = wlt_1.burn_init(&ifa_asset.asset_id, burn_amount, Some(BURN_REASON));
    inspect_burn(
        &wlt_3,
        &op_init,
        &ifa_asset.asset_id,
        burn_amount,
        Some(BURN_REASON),
    );
    operation_complete::<BurnHandler>(
        op_init.operation_idx,
        &mut [&mut wlt_1, &mut wlt_2, &mut wlt_3],
        &mut [],
        &mut [],
        true,
    );
    settle_transfer(
        &mut [&mut wlt_1, &mut wlt_2, &mut wlt_3],
        &mut [] as &mut [&mut MultisigParty],
        Some(&ifa_asset.asset_id),
        None,
        Some(&op_init.psbt),
        false,
    );
    let post_burn_supply = new_supply - burn_amount;
    check_asset_balance(
        &[&wlt_1, &wlt_2, &wlt_3],
        &ifa_asset.asset_id,
        (post_burn_supply, post_burn_supply, post_burn_supply),
    );

    println!("\n=== burn discarded (wlt_3) ===");
    let op_init = wlt_3.burn_init(&ifa_asset.asset_id, 1, None);
    inspect_burn(&wlt_1, &op_init, &ifa_asset.asset_id, 1, None);
    operation_complete::<BurnHandler>(
        op_init.operation_idx,
        &mut [],
        &mut [&mut wlt_1, &mut wlt_2],
        &mut [&mut wlt_3],
        false,
    );

    println!("\n=== send BTC (wlt_1 → singlesig) ===");
    check_wallets_up_to_date(&mut [&mut wlt_1, &mut wlt_2, &mut wlt_3]);
    let amount = 1000;
    let addr = singlesig_wlt.get_address();
    let op_init = wlt_1.send_btc_init(&addr, amount);
    // the balance check below expects the TX to be unconfirmed
    let _guard = stop_mining();
    operation_complete::<SendBtcHandler>(
        op_init.operation_idx,
        &mut [&mut wlt_1, &mut wlt_2, &mut wlt_3],
        &mut [],
        &mut [],
        true,
    );
    check_last_transaction(
        &mut [&mut wlt_1, &mut wlt_2, &mut wlt_3],
        &op_init.psbt,
        &TransactionType::SendBtc,
    );
    check_btc_balance(
        &mut [&mut wlt_1, &mut wlt_2, &mut wlt_3],
        (0, 6442, 6442),
        (15452, 15452, 15452),
    );
    drop(_guard);
    // confirm the TX, so the final state checks below don't depend on other tests mining
    let send_btc_txid = Psbt::from_str(&op_init.psbt)
        .unwrap()
        .get_txid()
        .to_string();
    mine_tx(&send_btc_txid);
    let op_init_last_successful = op_init;

    println!("\n=== receive failed (wlt_1) ===");
    let receive_data = wlt_1.blind_receive();
    wlt_1
        .multisig
        .fail_transfers(
            wlt_1.online(),
            Some(receive_data.batch_transfer_idx),
            false,
            false,
        )
        .unwrap();
    sync_wallets_full(&mut [&mut wlt_2, &mut wlt_3]);
    check_transfer_status(
        &[&wlt_1, &wlt_2, &wlt_3],
        &[None],
        None,
        Some(receive_data.batch_transfer_idx),
        TransferStatus::Failed,
    );

    println!("\n=== send failed (wlt_1) ===");
    let receive_data = singlesig_wlt.blind_receive();
    let recipient_map = HashMap::from([(
        nia_asset_2.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(10),
            recipient_id: receive_data.recipient_id.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        }],
    )]);
    let op_init = wlt_1.send_init(recipient_map);
    operation_complete::<SendRgbHandler>(
        op_init.operation_idx,
        &mut [&mut wlt_1, &mut wlt_2, &mut wlt_3],
        &mut [],
        &mut [],
        true,
    );
    check_transfer_status(
        &[&wlt_1, &wlt_2, &wlt_3],
        &[Some(&nia_asset_2.asset_id)],
        None,
        None,
        TransferStatus::WaitingCounterparty,
    );
    let transfers = wlt_1.list_transfers(Some(&nia_asset_2.asset_id));
    let transfer = transfers.last().unwrap();
    wlt_1
        .multisig
        .fail_transfers(
            wlt_1.online(),
            Some(transfer.batch_transfer_idx),
            false,
            false,
        )
        .unwrap();
    for wallet in [&mut wlt_2, &mut wlt_3] {
        wallet.wait_for_refresh(Some(&nia_asset_2.asset_id));
    }
    check_transfer_status(
        &[&wlt_1, &wlt_2, &wlt_3],
        &[Some(&nia_asset_2.asset_id)],
        None,
        None,
        TransferStatus::Failed,
    );
    check_asset_balance(
        &[&wlt_1, &wlt_2, &wlt_3],
        &nia_asset_2.asset_id,
        (26, 26, 26),
    );

    // final state expectations
    let btc_final_vanilla = (6442, 6442, 6442);
    let btc_final_colored = (15452, 15452, 15452);
    let tx_type_final = TransactionType::SendBtc;
    #[rustfmt::skip]
    let assets_final = HashMap::from([
        (cfa_asset.asset_id.as_str(), (180, 180, 180, 3, TransferStatus::Settled)),
        (ifa_asset.asset_id.as_str(), (151, 151, 151, 4, TransferStatus::Settled)),
        (nia_asset_1.asset_id.as_str(), (84, 84, 84, 2, TransferStatus::Settled)),
        (nia_asset_2.asset_id.as_str(), (26, 26, 26, 4, TransferStatus::Failed)),
        (uda_asset.asset_id.as_str(), (1, 1, 1, 3, TransferStatus::Settled)),
    ]);

    println!("\n=== sync wallet 4 (from scratch) ===");
    let last_processed_op = wlt_4
        .multisig
        .get_local_last_processed_operation_idx()
        .unwrap();
    assert_eq!(last_processed_op, last_wlt_4_op);
    sync_wallets_full(&mut [&mut wlt_4]);
    check_wallets_up_to_date(&mut [&mut wlt_4]);
    check_wallet_state(
        &mut wlt_4,
        &op_init_last_successful,
        &op_init,
        btc_final_vanilla,
        btc_final_colored,
        &tx_type_final,
        &assets_final,
    );
    check_change_consistency(&mut wlt_1, &mut wlt_4);

    println!("\n=== watch-only sync ===");
    watch_only_wallet_sync(&mut wlt_wo);
    check_wallet_state(
        &mut wlt_wo,
        &op_init_last_successful,
        &op_init,
        btc_final_vanilla,
        btc_final_colored,
        &tx_type_final,
        &assets_final,
    );

    println!("\n=== restore backup ===");
    let mut wlt_restored_multisig = backup_restore(&backup_file, &random_str, multisig_wlt_keys);
    let wlt_restored_multisig_online =
        ms_go_online(&mut wlt_restored_multisig, &cosigner_tokens[0]);
    let mut wlt_restored = ms_party!(
        &wlt_1_singlesig,
        &mut wlt_restored_multisig,
        wlt_restored_multisig_online,
        &cosigner_xpubs[0]
    );
    // post-restore checks
    check_wallet_state(
        &mut wlt_restored,
        &op_init_last_before_backup,
        &op_init_last_before_backup,
        btc_pre_backup_vanilla,
        btc_pre_backup_colored,
        &tx_type_pre_backup,
        &assets_pre_backup,
    );
    // sync and check it aligns with other cosigners
    wlt_restored.sync_to_head();
    check_wallet_state(
        &mut wlt_restored,
        &op_init_last_successful,
        &op_init,
        btc_final_vanilla,
        btc_final_colored,
        &tx_type_final,
        &assets_final,
    );
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
#[serial(hub)]
fn fail() {
    initialize();
    op_counter_reset();

    let bitcoin_network = BitcoinNetwork::Regtest;
    let threshold_colored = 2;
    let threshold_vanilla = 2;
    let random_str: String = rand::rng()
        .sample_iter(&Alphanumeric)
        .take(6)
        .map(char::from)
        .collect();
    let data_dir = get_test_data_dir_path()
        .join(format!("{random_str}_1"))
        .to_string_lossy()
        .to_string();
    let _ = fs::create_dir_all(&data_dir);

    // multisig wallet keys
    let wlt_1_keys = generate_keys(bitcoin_network, WitnessVersion::Taproot);
    let wlt_2_keys = generate_keys(bitcoin_network, WitnessVersion::Taproot);
    let wlt_3_keys = generate_keys(bitcoin_network, WitnessVersion::Taproot);

    // cosigners
    let cosigners = vec![
        Cosigner::from_keys(&wlt_1_keys, None),
        Cosigner::from_keys(&wlt_2_keys, None),
        Cosigner::from_keys(&wlt_3_keys, None),
    ];
    let num_cosigners = cosigners.len() as u8;
    let cosigner_xpubs: Vec<String> = cosigners
        .iter()
        .map(|c| c.account_xpub_colored.clone())
        .collect();

    // biscuit token setup
    // - roots
    let root_keypair = KeyPair::new();
    let root_public_key = root_keypair.public();
    // - cosigners
    let mut cosigner_tokens = vec![];
    for cosigner_xpub in &cosigner_xpubs {
        cosigner_tokens.push(create_token(
            &root_keypair,
            Role::Cosigner(cosigner_xpub.clone()),
            None,
        ));
    }
    // - watch-only
    let wo_token = create_token(&root_keypair, Role::WatchOnly, None);

    // hub setup
    write_hub_config(
        &cosigner_xpubs,
        threshold_colored,
        threshold_vanilla,
        root_public_key.to_bytes_hex(),
        None,
    );
    restart_multisig_hub();

    // multisig wallets
    let multisig_wlt_keys =
        MultisigKeys::new(cosigners.clone(), threshold_colored, threshold_vanilla);
    let mut wlt_1_multisig = get_test_ms_wallet(&multisig_wlt_keys, format!("{random_str}_1"));
    let wlt_1_multisig_online = ms_go_online(&mut wlt_1_multisig, &cosigner_tokens[0]);
    let mut wlt_2_multisig = get_test_ms_wallet(&multisig_wlt_keys, format!("{random_str}_2"));
    let wlt_2_multisig_online = ms_go_online(&mut wlt_2_multisig, &cosigner_tokens[1]);
    let mut wlt_3_multisig = get_test_ms_wallet(&multisig_wlt_keys, format!("{random_str}_3"));
    let wlt_3_multisig_online = ms_go_online(&mut wlt_3_multisig, &cosigner_tokens[2]);

    // singlesig wallets (for signing)
    let wlt_1_singlesig = get_test_wallet_with_keys(&wlt_1_keys);
    let wlt_2_singlesig = get_test_wallet_with_keys(&wlt_2_keys);
    let wlt_3_singlesig = get_test_wallet_with_keys(&wlt_3_keys);

    // watch-only wallet
    let mut wlt_wo_multisig = get_test_ms_wallet(&multisig_wlt_keys, format!("{random_str}_wo"));
    let wlt_wo_multisig_online = ms_go_online(&mut wlt_wo_multisig, &wo_token);

    // multisig parties
    let mut wlt_1 = ms_party!(
        &wlt_1_singlesig,
        &mut wlt_1_multisig,
        wlt_1_multisig_online,
        &cosigner_xpubs[0]
    );
    let mut wlt_2 = ms_party!(
        &wlt_2_singlesig,
        &mut wlt_2_multisig,
        wlt_2_multisig_online,
        &cosigner_xpubs[1]
    );
    let mut wlt_3 = ms_party!(
        &wlt_3_singlesig,
        &mut wlt_3_multisig,
        wlt_3_multisig_online,
        &cosigner_xpubs[2]
    );

    // watch-only party
    let mut wlt_wo = ms_party!(&mut wlt_wo_multisig, wlt_wo_multisig_online);

    // the out-of-band exchange (requested with an empty endpoint list) is unsupported for multisig
    // receive
    let err = wlt_1
        .multisig
        .blind_receive(
            wlt_1.online,
            None,
            Assignment::Any,
            ReceiveAmountPolicy::Whatever,
            default_rcv_expiration(),
            vec![],
            MIN_CONFIRMATIONS,
            None,
        )
        .unwrap_err();
    assert_eq!(err, Error::UnsupportedTransportType);
    let err = wlt_1
        .multisig
        .witness_receive(
            wlt_1.online,
            None,
            Assignment::Any,
            ReceiveAmountPolicy::Whatever,
            default_rcv_expiration(),
            vec![],
            MIN_CONFIRMATIONS,
            None,
        )
        .unwrap_err();
    assert_eq!(err, Error::UnsupportedTransportType);

    // no cosigners supplied
    let invalid_multisig_wlt_keys = MultisigKeys::new(vec![], threshold_colored, threshold_vanilla);
    let res = MultisigWallet::new(get_test_wallet_data(&data_dir), invalid_multisig_wlt_keys);
    assert_eq!(res.err().unwrap(), Error::NoCosignersSupplied);

    // address reuse is not supported
    for (vanilla, colored) in [(true, false), (false, true)] {
        let mut wallet_data = get_test_wallet_data(&data_dir);
        wallet_data.address_reuse_vanilla = vanilla;
        wallet_data.address_reuse_colored_auto = colored;
        let multisig_keys =
            MultisigKeys::new(cosigners.clone(), threshold_colored, threshold_vanilla);
        let err = MultisigWallet::new(wallet_data, multisig_keys)
            .err()
            .unwrap();
        assert_matches!(
            err,
            Error::UnsupportedAddressReuse { details } if details == "multisig wallets don't support it"
        );
    }

    // invalid thresholds: higher than total cosigners
    let invalid_threshold = num_cosigners + 1;
    // - colored threshold
    let invalid_multisig_wlt_keys =
        MultisigKeys::new(cosigners.clone(), invalid_threshold, threshold_vanilla);
    let res = MultisigWallet::new(get_test_wallet_data(&data_dir), invalid_multisig_wlt_keys);
    assert_matches!(res.as_ref().err().unwrap(), Error::InvalidMultisigThreshold { required, total } if *required == invalid_threshold && *total == num_cosigners);
    // - vanilla threshold
    let invalid_multisig_wlt_keys =
        MultisigKeys::new(cosigners.clone(), threshold_colored, invalid_threshold);
    let res = MultisigWallet::new(get_test_wallet_data(&data_dir), invalid_multisig_wlt_keys);
    assert_matches!(res.as_ref().err().unwrap(), Error::InvalidMultisigThreshold { required, total } if *required == invalid_threshold && *total == num_cosigners);

    // invalid thresholds: k=0
    let invalid_threshold = 0;
    // - colored threshold
    let invalid_multisig_wlt_keys =
        MultisigKeys::new(cosigners.clone(), invalid_threshold, threshold_vanilla);
    let res = MultisigWallet::new(get_test_wallet_data(&data_dir), invalid_multisig_wlt_keys);
    assert_matches!(res.as_ref().err().unwrap(), Error::InvalidMultisigThreshold { required, total } if *required == invalid_threshold && *total == num_cosigners);
    // - vanilla threshold
    let invalid_multisig_wlt_keys =
        MultisigKeys::new(cosigners.clone(), threshold_colored, invalid_threshold);
    let res = MultisigWallet::new(get_test_wallet_data(&data_dir), invalid_multisig_wlt_keys);
    assert_matches!(res.as_ref().err().unwrap(), Error::InvalidMultisigThreshold { required, total } if *required == invalid_threshold && *total == num_cosigners);

    // invalid fingerprint
    let mut invalid_cosigners = cosigners.clone();
    let invalid_fingerprint = s!("invalid");
    invalid_cosigners[1].master_fingerprint = invalid_fingerprint.clone();
    let invalid_multisig_wlt_keys = MultisigKeys::new(
        invalid_cosigners.clone(),
        threshold_colored,
        threshold_vanilla,
    );
    let res = MultisigWallet::new(get_test_wallet_data(&data_dir), invalid_multisig_wlt_keys);
    assert_matches!(res.as_ref().err().unwrap(), Error::InvalidCosigner { details: d } if *d == format!("invalid master_fingerprint '{invalid_fingerprint}'"));

    // invalid xpub content
    let invalid_xpub = s!("invalid");
    // - colored xpub
    let mut invalid_cosigners = cosigners.clone();
    invalid_cosigners[1].account_xpub_colored = invalid_xpub.clone();
    let invalid_multisig_wlt_keys = MultisigKeys::new(
        invalid_cosigners.clone(),
        threshold_colored,
        threshold_vanilla,
    );
    let res = MultisigWallet::new(get_test_wallet_data(&data_dir), invalid_multisig_wlt_keys);
    assert_matches!(res.as_ref().err().unwrap(), Error::InvalidCosigner { details: d } if *d == format!("invalid colored xpub '{invalid_xpub}'"));
    // - vanilla xpub
    let mut invalid_cosigners = cosigners.clone();
    invalid_cosigners[1].account_xpub_vanilla = invalid_xpub.clone();
    let invalid_multisig_wlt_keys = MultisigKeys::new(
        invalid_cosigners.clone(),
        threshold_colored,
        threshold_vanilla,
    );
    let res = MultisigWallet::new(get_test_wallet_data(&data_dir), invalid_multisig_wlt_keys);
    assert_matches!(res.as_ref().err().unwrap(), Error::InvalidCosigner { details: d } if *d == format!("invalid vanilla xpub '{invalid_xpub}'"));

    // invalid xpub network
    let invalid_keys = generate_keys(BitcoinNetwork::Mainnet, WitnessVersion::Taproot);
    let invalid_cosigner = Cosigner::from_keys(&invalid_keys, None);
    // - colored xpub
    let mut invalid_cosigners = cosigners.clone();
    invalid_cosigners[1].account_xpub_colored = invalid_cosigner.account_xpub_colored.clone();
    let invalid_multisig_wlt_keys = MultisigKeys::new(
        invalid_cosigners.clone(),
        threshold_colored,
        threshold_vanilla,
    );
    let res = MultisigWallet::new(get_test_wallet_data(&data_dir), invalid_multisig_wlt_keys);
    assert_matches!(res.as_ref().err().unwrap(), Error::InvalidCosigner { details: d } if *d == format!("colored xpub '{}' is for the wrong network", invalid_cosigner.account_xpub_colored));
    // - vanilla xpub
    let mut invalid_cosigners = cosigners.clone();
    invalid_cosigners[1].account_xpub_vanilla = invalid_cosigner.account_xpub_vanilla.clone();
    let invalid_multisig_wlt_keys = MultisigKeys::new(
        invalid_cosigners.clone(),
        threshold_colored,
        threshold_vanilla,
    );
    let res = MultisigWallet::new(get_test_wallet_data(&data_dir), invalid_multisig_wlt_keys);
    assert_matches!(res.as_ref().err().unwrap(), Error::InvalidCosigner { details: d } if *d == format!("vanilla xpub '{}' is for the wrong network", invalid_cosigner.account_xpub_vanilla));

    // invalid rgb-lib version
    println!("setting MOCK_LOCAL_VERSION");
    MOCK_LOCAL_VERSION.replace(Some(s!("0.2")));
    let mut wlt_badversion_multisig =
        get_test_ms_wallet(&multisig_wlt_keys, format!("{random_str}_badversion"));
    let err = ms_go_online_res(&mut wlt_badversion_multisig, &cosigner_tokens[0]).unwrap_err();
    assert_matches!(err, Error::MultisigHubService { details: d } if d == "rgb-lib version mismatch: local version is 0.2 but hub requires 0.3");

    // expired token
    let mut wlt_badtoken_multisig =
        get_test_ms_wallet(&multisig_wlt_keys, format!("{random_str}_badtoken"));
    let expired_token = create_token(
        &root_keypair,
        Role::Cosigner(cosigner_xpubs[0].clone()),
        Some(SystemTime::now() - Duration::from_secs(1)),
    );
    let err = ms_go_online_res(&mut wlt_badtoken_multisig, &expired_token).unwrap_err();
    assert_matches!(err, Error::MultisigHubService { details: d } if d == "Missing or invalid credentials");

    // invalid token
    let invalid_token = s!("invalid");
    let err = ms_go_online_res(&mut wlt_badtoken_multisig, &invalid_token).unwrap_err();
    assert_matches!(err, Error::MultisigHubService { details: d } if d == "Missing or invalid credentials");

    // token for cosigner not in hub config
    let wlt_badtoken_keys = generate_keys(bitcoin_network, WitnessVersion::Taproot);
    let invalid_cosigner_token = create_token(
        &root_keypair,
        Role::Cosigner(wlt_badtoken_keys.account_xpub_colored),
        None,
    );
    let err = ms_go_online_res(&mut wlt_badtoken_multisig, &invalid_cosigner_token).unwrap_err();
    assert_matches!(err, Error::MultisigHubService { details: d } if d == "Missing or invalid credentials");

    // token with no xpub nor role
    let invalid_token = biscuit!("")
        .build(&root_keypair)
        .unwrap()
        .to_base64()
        .unwrap();
    let err = ms_go_online_res(&mut wlt_badtoken_multisig, &invalid_token).unwrap_err();
    assert_matches!(err, Error::MultisigHubService { details: d } if d == "Missing or invalid credentials");

    // invalid hub URL
    let err = wlt_badtoken_multisig
        .go_online(
            test_go_online_options(None),
            MultisigOnlineOptions {
                hub_url: s!("invalid"),
                hub_token: cosigner_tokens[0].to_string(),
            },
        )
        .unwrap_err();
    assert_matches!(err, Error::MultisigHubService { details: d } if d == "URL must be valid and start with http:// or https://");

    // respond with PSBT that has no signatures
    send_sats_to_address(wlt_1.get_address(), Some(10_000));
    mine(false);
    let op_init = wlt_1.create_utxos_init(false, None, None, FEE_RATE);
    let op_idx_1 = op_init.operation_idx;
    let unsigned_psbt = op_init.psbt.clone();
    let err = wlt_1
        .respond_to_operation_res(op_idx_1, RespondToOperation::Ack(unsigned_psbt.clone()))
        .unwrap_err();
    assert_matches!(
        err,
        Error::InvalidPsbt { details: d } if d == "PSBT has no signatures"
    );

    // cannot initiate a new operation if another is pending
    let err = wlt_1
        .create_utxos_init_res(false, None, None, FEE_RATE)
        .unwrap_err();
    assert_matches!(err, Error::MultisigOperationInProgress);

    // respond to a non-pending operation
    let signed_psbt = wlt_1_singlesig
        .sign_psbt(unsigned_psbt.clone(), None)
        .unwrap();
    wlt_1.respond_to_operation(op_idx_1, RespondToOperation::Ack(signed_psbt));
    let signed_psbt = wlt_2_singlesig
        .sign_psbt(unsigned_psbt.clone(), None)
        .unwrap();
    wlt_2.sync(SyncOptions {
        keychain: SyncKeychain::Colored,
        strategy: SyncStrategy::FastSync,
    });
    wlt_2.respond_to_operation(op_idx_1, RespondToOperation::Ack(signed_psbt.clone()));
    let err = wlt_3
        .respond_to_operation_res(op_idx_1, RespondToOperation::Nack)
        .unwrap_err();
    assert_matches!(
        err,
        Error::MultisigCannotRespondToOperation { details: d } if d == "not pending"
    );

    // respond with PSBT for the wrong operation (wrong TXID)
    wlt_1.sync_with_hub();
    wlt_2.assert_up_to_date();
    let op_init = wlt_1.create_utxos_init(false, Some(5), None, FEE_RATE);
    let op_idx_2 = op_init.operation_idx;
    let err = wlt_1
        .respond_to_operation_res(op_idx_2, RespondToOperation::Ack(signed_psbt.to_string()))
        .unwrap_err();
    assert_matches!(
        err,
        Error::InvalidPsbt { details: d } if d == "PSBT unrelated to operation"
    );

    // respond to already responded
    wlt_1.respond_to_operation(op_idx_2, RespondToOperation::Nack);
    let err = wlt_1
        .respond_to_operation_res(op_idx_2, RespondToOperation::Nack)
        .unwrap_err();
    assert_matches!(
        err,
        Error::MultisigCannotRespondToOperation { details: d } if d == "already responded"
    );

    // respond to an operation that's not the next one
    wlt_2.respond_to_operation(op_idx_2, RespondToOperation::Nack);
    wlt_1.sync_with_hub();
    wlt_2.assert_up_to_date();
    let op_init = wlt_1.create_utxos_init(false, Some(3), None, FEE_RATE);
    let op_idx_3 = op_init.operation_idx;
    let err = wlt_3
        .respond_to_operation_res(op_idx_3, RespondToOperation::Nack)
        .unwrap_err();
    assert_matches!(
        err,
        Error::MultisigCannotRespondToOperation { details: d } if d == "Cannot respond to operation: operation is not the next one to be processed"
    );

    // watch-only forbidden
    let err = wlt_wo
        .multisig_mut()
        .get_address(wlt_wo_multisig_online)
        .unwrap_err();
    assert_eq!(err, Error::MultisigUserNotCosigner);
    let err = wlt_wo.issue_asset_cfa_res(None, None).unwrap_err();
    assert_eq!(err, Error::MultisigUserNotCosigner);
    let err = wlt_wo.issue_asset_nia_res(None).unwrap_err();
    assert_eq!(err, Error::MultisigUserNotCosigner);
    let err = wlt_wo.issue_asset_ifa_res(None, None, None).unwrap_err();
    assert_eq!(err, Error::MultisigUserNotCosigner);
    let err = wlt_wo.issue_asset_uda_res(None, None, vec![]).unwrap_err();
    assert_eq!(err, Error::MultisigUserNotCosigner);
    let err = wlt_wo.blind_receive_res().unwrap_err();
    assert_eq!(err, Error::MultisigUserNotCosigner);
    let err = wlt_wo.witness_receive_res().unwrap_err();
    assert_eq!(err, Error::MultisigUserNotCosigner);
    let err = wlt_wo.nack_res(0).unwrap_err();
    assert_eq!(err, Error::MultisigUserNotCosigner);
    let err = wlt_wo
        .create_utxos_init_res(false, None, None, FEE_RATE)
        .unwrap_err();
    assert_eq!(err, Error::MultisigUserNotCosigner);
    let err = wlt_wo.send_btc_init_res("address", AMOUNT).unwrap_err();
    assert_eq!(err, Error::MultisigUserNotCosigner);
    let err = wlt_wo.send_init_res(HashMap::new()).unwrap_err();
    assert_eq!(err, Error::MultisigUserNotCosigner);
    let err = wlt_wo.inflate_init_res("asset_id", &[]).unwrap_err();
    assert_eq!(err, Error::MultisigUserNotCosigner);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
#[serial(hub)]
fn offline() {
    initialize();

    let bitcoin_network = BitcoinNetwork::Regtest;
    let random_str: String = rand::rng()
        .sample_iter(&Alphanumeric)
        .take(6)
        .map(char::from)
        .collect();

    // multisig wallet keys
    let wlt_1_keys = generate_keys(bitcoin_network, WitnessVersion::Taproot);
    let wlt_2_keys = generate_keys(bitcoin_network, WitnessVersion::Taproot);

    // cosigners
    let cosigners = vec![
        Cosigner::from_keys(&wlt_1_keys, None),
        Cosigner::from_keys(&wlt_2_keys, None),
    ];
    let multisig_wlt_keys = MultisigKeys::new(cosigners, 2, 2);

    // create wallet without going online
    let data_dir = get_test_data_dir_path()
        .join(format!("{random_str}_offline"))
        .to_string_lossy()
        .to_string();
    let _ = fs::create_dir_all(&data_dir);
    let mut wallet =
        MultisigWallet::new(get_test_wallet_data(&data_dir), multisig_wlt_keys).unwrap();

    // === perform online operations with a fake Online object

    let fake_online = Online { id: 0 };

    // hub operations
    let result = wallet.hub_info(fake_online);
    assert_matches!(result, Err(Error::Offline));

    let result = wallet.sync_with_hub(fake_online);
    assert_matches!(result, Err(Error::Offline));

    let result = wallet.respond_to_operation(fake_online, 0, RespondToOperation::Nack);
    assert_matches!(result, Err(Error::Offline));

    // wallet APIs
    let result = wallet.blind_receive(
        fake_online,
        None,
        Assignment::Any,
        ReceiveAmountPolicy::Whatever,
        default_rcv_expiration(),
        vec![],
        0,
        None,
    );
    assert_matches!(result, Err(Error::Offline));

    let result = wallet.burn_init(fake_online, "aid".into(), 0, None, 0, 0);
    assert_matches!(result, Err(Error::Offline));

    let result = wallet.create_utxos_init(fake_online, false, None, None, 0, false);
    assert_matches!(result, Err(Error::Offline));

    let result = wallet.fail_transfers(fake_online, None, false, false);
    assert_matches!(result, Err(Error::Offline));

    let result = wallet.get_address(fake_online);
    assert_matches!(result, Err(Error::Offline));

    let result = wallet.get_fee_estimation(fake_online, 1);
    assert_matches!(result, Err(Error::Offline));

    let result = wallet.inflate_init(fake_online, "aid".into(), vec![1], 0, 0);
    assert_matches!(result, Err(Error::Offline));

    let result = wallet.issue_asset_cfa(fake_online, "n".into(), None, 0, vec![1], None);
    assert_matches!(result, Err(Error::Offline));

    let result = wallet.issue_asset_ifa(
        fake_online,
        Some("T".into()),
        "n".into(),
        0,
        vec![1],
        vec![1],
        None,
    );
    assert_matches!(result, Err(Error::Offline));

    let result = wallet.issue_asset_nia(fake_online, "T".into(), "n".into(), 0, vec![1]);
    assert_matches!(result, Err(Error::Offline));

    let result = wallet.issue_asset_uda(fake_online, "T".into(), "n".into(), None, 0, None, vec![]);
    assert_matches!(result, Err(Error::Offline));

    let result = wallet.refresh(fake_online, None, vec![], false);
    assert_matches!(result, Err(Error::Offline));

    let result = wallet.send_btc_init(fake_online, "addr".into(), 0, 0, false);
    assert_matches!(result, Err(Error::Offline));

    let result = wallet.send_init(
        fake_online,
        HashMap::new(),
        false,
        0,
        0,
        default_send_expiration(),
        PROXY_ENDPOINT.clone(),
    );
    assert_matches!(result, Err(Error::Offline));

    let result = wallet.sync(
        fake_online,
        SyncOptions {
            keychain: SyncKeychain::Colored,
            strategy: SyncStrategy::FastSync,
        },
    );
    assert_matches!(result, Err(Error::Offline));

    let result = wallet.witness_receive(
        fake_online,
        None,
        Assignment::Any,
        ReceiveAmountPolicy::Whatever,
        default_rcv_expiration(),
        vec![],
        0,
        None,
    );
    assert_matches!(result, Err(Error::Offline));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
#[serial(hub)]
fn send_to_oneself() {
    initialize();
    op_counter_reset();

    let bitcoin_network = BitcoinNetwork::Regtest;
    let threshold_colored = 2;
    let threshold_vanilla = 2;
    let random_str: String = rand::rng()
        .sample_iter(&Alphanumeric)
        .take(6)
        .map(char::from)
        .collect();

    // multisig wallet keys
    let wlt_1_keys = generate_keys(bitcoin_network, WitnessVersion::Taproot);
    let wlt_2_keys = generate_keys(bitcoin_network, WitnessVersion::Taproot);
    let wlt_3_keys = generate_keys(bitcoin_network, WitnessVersion::Taproot);

    // cosigners
    let cosigners = vec![
        Cosigner::from_keys(&wlt_1_keys, None),
        Cosigner::from_keys(&wlt_2_keys, None),
        Cosigner::from_keys(&wlt_3_keys, None),
    ];
    let cosigner_xpubs: Vec<String> = cosigners
        .iter()
        .map(|c| c.account_xpub_colored.clone())
        .collect();

    // biscuit token setup
    let root_keypair = KeyPair::new();
    let root_public_key = root_keypair.public();
    let mut cosigner_tokens = vec![];
    for cosigner_xpub in &cosigner_xpubs {
        cosigner_tokens.push(create_token(
            &root_keypair,
            Role::Cosigner(cosigner_xpub.clone()),
            None,
        ));
    }

    // hub setup
    write_hub_config(
        &cosigner_xpubs,
        threshold_colored,
        threshold_vanilla,
        root_public_key.to_bytes_hex(),
        None,
    );
    restart_multisig_hub();

    // multisig wallets
    let multisig_wlt_keys =
        MultisigKeys::new(cosigners.clone(), threshold_colored, threshold_vanilla);
    let mut wlt_1_multisig = get_test_ms_wallet(&multisig_wlt_keys, format!("{random_str}_1"));
    let wlt_1_multisig_online = ms_go_online(&mut wlt_1_multisig, &cosigner_tokens[0]);
    let mut wlt_2_multisig = get_test_ms_wallet(&multisig_wlt_keys, format!("{random_str}_2"));
    let wlt_2_multisig_online = ms_go_online(&mut wlt_2_multisig, &cosigner_tokens[1]);
    let mut wlt_3_multisig = get_test_ms_wallet(&multisig_wlt_keys, format!("{random_str}_3"));
    let wlt_3_multisig_online = ms_go_online(&mut wlt_3_multisig, &cosigner_tokens[2]);

    // singlesig wallets (for signing)
    let wlt_1_singlesig = get_test_wallet_with_keys(&wlt_1_keys);
    let wlt_2_singlesig = get_test_wallet_with_keys(&wlt_2_keys);
    let wlt_3_singlesig = get_test_wallet_with_keys(&wlt_3_keys);

    // multisig parties
    let mut wlt_1 = ms_party!(
        &wlt_1_singlesig,
        &mut wlt_1_multisig,
        wlt_1_multisig_online,
        &cosigner_xpubs[0]
    );
    let mut wlt_2 = ms_party!(
        &wlt_2_singlesig,
        &mut wlt_2_multisig,
        wlt_2_multisig_online,
        &cosigner_xpubs[1]
    );
    let mut wlt_3 = ms_party!(
        &wlt_3_singlesig,
        &mut wlt_3_multisig,
        wlt_3_multisig_online,
        &cosigner_xpubs[2]
    );

    // fund wallet 1
    let sats = 30_000;
    send_sats_to_address(wlt_1.get_address(), Some(sats));
    mine(false);

    check_hub_info(&mut [&mut wlt_1, &mut wlt_2, &mut wlt_3]);

    // create UTXOs
    println!("\n=== create UTXOs ===");
    check_wallets_up_to_date(&mut [&mut wlt_1, &mut wlt_2, &mut wlt_3]);
    let op_init = wlt_1.create_utxos_init(false, None, None, FEE_RATE);
    operation_complete::<CreateUtxosHandler>(
        op_init.operation_idx,
        &mut [&mut wlt_1, &mut wlt_2],
        &mut [],
        &mut [&mut wlt_3],
        true,
    );
    mine(false);

    // issue NIA
    println!("\n=== issue NIA ===");
    let IssuedAsset::Nia(nia_asset) = issue_asset(
        &mut wlt_1,
        &mut [&mut wlt_2, &mut wlt_3],
        AssetSchema::Nia,
        Some(&[AMOUNT_SMALL]),
        None,
    ) else {
        unreachable!()
    };

    // send BTC to oneself (wlt_1+2 send, wlt_3 receives via get_address)
    let expected_btc_balance = BtcBalance {
        vanilla: Balance {
            settled: 24244,
            future: 24244,
            spendable: 24244,
        },
        colored: Balance {
            settled: 5000,
            future: 5000,
            spendable: 5000,
        },
    };
    wlt_1.wait_for_btc_balance(&expected_btc_balance);
    wlt_2.wait_for_btc_balance(&expected_btc_balance);
    wlt_3.wait_for_btc_balance(&expected_btc_balance);
    println!("\n=== send BTC to oneself ===");
    check_wallets_up_to_date(&mut [&mut wlt_1, &mut wlt_2, &mut wlt_3]);
    let addr = wlt_3.get_address();
    let op_init_btc = wlt_1.send_btc_init(&addr, 1000);
    operation_complete::<SendBtcHandler>(
        op_init_btc.operation_idx,
        &mut [&mut wlt_1, &mut wlt_2],
        &mut [],
        &mut [&mut wlt_3],
        true,
    );
    mine(false);
    // check that only the vanilla balance changed and only by the fee amount
    let expected_btc_balance = BtcBalance {
        vanilla: Balance {
            settled: 23832,
            future: 23832,
            spendable: 23832,
        },
        colored: Balance {
            settled: 5000,
            future: 5000,
            spendable: 5000,
        },
    };
    wlt_1.wait_for_btc_balance(&expected_btc_balance);
    wlt_2.wait_for_btc_balance(&expected_btc_balance);
    wlt_3.wait_for_btc_balance(&expected_btc_balance);

    println!("\n=== send RGB to oneself ===");
    let rcv_data_1 = wlt_3.blind_receive();
    let rcv_data_2 = wlt_3.witness_receive();
    // sync wlt_1 and wlt_2 so they process wlt_3's blind_receive operation
    sync_wallets_full(&mut [&mut wlt_1, &mut wlt_2]);
    // check all parties see the receive transfers in the WaitingCounterparty status
    check_wallets_up_to_date(&mut [&mut wlt_1, &mut wlt_2, &mut wlt_3]);
    check_transfer_status(
        &[&wlt_1, &wlt_2, &wlt_3],
        &[None],
        Some(2), // blind receive
        None,
        TransferStatus::WaitingCounterparty,
    );
    check_transfer_status(
        &[&wlt_1, &wlt_2, &wlt_3],
        &[None],
        Some(3), // witness receive
        None,
        TransferStatus::WaitingCounterparty,
    );
    // send the assets
    let recipient_map = HashMap::from([(
        nia_asset.asset_id.clone(),
        vec![
            Recipient {
                assignment: Assignment::Fungible(20),
                recipient_id: rcv_data_1.recipient_id.clone(),
                public_key: Some(rcv_data_1.public_key.clone()),
                expiration_timestamp: Some(rcv_data_1.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: None,
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            },
            Recipient {
                assignment: Assignment::Fungible(30),
                recipient_id: rcv_data_2.recipient_id.clone(),
                public_key: Some(rcv_data_2.public_key.clone()),
                expiration_timestamp: Some(rcv_data_2.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: Some(WitnessData {
                    amount_sat: 1000,
                    blinding: None,
                }),
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            },
        ],
    )]);
    // no blocks until the receive transfers have been checked in status WaitingConfirmations
    let guard = stop_mining();
    let op_init_rgb = wlt_1.send_init(recipient_map);
    let send_txid = psbt_txid(&op_init_rgb.psbt);
    // send_init calls send_begin with dry_run=true, which saves no send transfers: each party
    // saves them when it executes the approved operation
    operation_complete_with_hook::<SendRgbHandler>(
        op_init_rgb.operation_idx,
        &mut [&mut wlt_1, &mut wlt_2],
        &mut [],
        &mut [&mut wlt_3],
        true,
        |ackers, _, others| {
            // the last acker has executed the operation, posting the consignment: the parties
            // that are still to execute it accept the consignment when refreshing, which sets
            // the send txid on their receive transfers before their send transfers are saved
            let check_receive_only = |party: &mut MultisigParty| {
                party.refresh_result(None, &[]).unwrap();
                let batch_transfers = party.db_batch_transfers_filtered(&send_txid);
                assert_eq!(batch_transfers.len(), 2);
                assert!(batch_transfers.iter().all(|bt| bt.incoming));
            };
            check_receive_only(ackers[0]);
            check_receive_only(others[0]);
        },
    );
    // each party has saved the send transfers, alongside the receive ones with the same txid
    for party in [&wlt_1, &wlt_2, &wlt_3] {
        let batch_transfers = party.db_batch_transfers_filtered(&send_txid);
        assert_eq!(batch_transfers.iter().filter(|bt| bt.incoming).count(), 2);
        assert_eq!(batch_transfers.iter().filter(|bt| !bt.incoming).count(), 1);
    }
    // operation_complete calls refresh for all parties (via sync_with_hub),
    // so the receive transfers are now in WaitingConfirmations status
    check_transfer_status(
        &[&wlt_1, &wlt_2, &wlt_3],
        &[Some(&nia_asset.asset_id)],
        Some(2), // blind receive
        None,
        TransferStatus::WaitingConfirmations,
    );
    check_transfer_status(
        &[&wlt_1, &wlt_2, &wlt_3],
        &[Some(&nia_asset.asset_id)],
        Some(3), // witness receive
        None,
        TransferStatus::WaitingConfirmations,
    );
    drop(guard);
    settle_transfer(
        &mut [&mut wlt_1, &mut wlt_2],
        &mut [&mut wlt_3],
        Some(&nia_asset.asset_id),
        None,
        Some(&op_init_rgb.psbt),
        false, // operation_complete already refreshed once
    );
    check_wallets_up_to_date(&mut [&mut wlt_1, &mut wlt_2, &mut wlt_3]);

    // final transfer state: all 3 parties see 4 Settled transfers
    check_transfer_status(
        &[&wlt_1, &wlt_2, &wlt_3],
        &[Some(&nia_asset.asset_id)],
        Some(2), // blind receive
        None,
        TransferStatus::Settled,
    );
    check_transfer_status(
        &[&wlt_1, &wlt_2, &wlt_3],
        &[Some(&nia_asset.asset_id)],
        Some(3), // witness receive
        None,
        TransferStatus::Settled,
    );
    check_transfer_status(
        &[&wlt_1, &wlt_2, &wlt_3],
        &[Some(&nia_asset.asset_id)],
        Some(4), // send to blinded
        None,
        TransferStatus::Settled,
    );
    check_transfer_status(
        &[&wlt_1, &wlt_2, &wlt_3],
        &[Some(&nia_asset.asset_id)],
        Some(5), // send to witness
        None,
        TransferStatus::Settled,
    );
    // final balance check: all parties see the issuance balance
    check_asset_balance(
        &[&wlt_1, &wlt_2, &wlt_3],
        &nia_asset.asset_id,
        (AMOUNT_SMALL, AMOUNT_SMALL, AMOUNT_SMALL),
    );
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
#[serial(hub)]
fn send_post_error() {
    initialize();
    op_counter_reset();

    let bitcoin_network = BitcoinNetwork::Regtest;
    let threshold_colored = 2;
    let threshold_vanilla = 2;
    let random_str: String = rand::rng()
        .sample_iter(&Alphanumeric)
        .take(6)
        .map(char::from)
        .collect();

    // multisig wallet keys
    let wlt_1_keys = generate_keys(bitcoin_network, WitnessVersion::Taproot);
    let wlt_2_keys = generate_keys(bitcoin_network, WitnessVersion::Taproot);
    let wlt_3_keys = generate_keys(bitcoin_network, WitnessVersion::Taproot);

    // cosigners
    let cosigners = vec![
        Cosigner::from_keys(&wlt_1_keys, None),
        Cosigner::from_keys(&wlt_2_keys, None),
        Cosigner::from_keys(&wlt_3_keys, None),
    ];
    let cosigner_xpubs: Vec<String> = cosigners
        .iter()
        .map(|c| c.account_xpub_colored.clone())
        .collect();

    // biscuit token setup
    let root_keypair = KeyPair::new();
    let root_public_key = root_keypair.public();
    let mut cosigner_tokens = vec![];
    for cosigner_xpub in &cosigner_xpubs {
        cosigner_tokens.push(create_token(
            &root_keypair,
            Role::Cosigner(cosigner_xpub.clone()),
            None,
        ));
    }

    // hub setup
    write_hub_config(
        &cosigner_xpubs,
        threshold_colored,
        threshold_vanilla,
        root_public_key.to_bytes_hex(),
        None,
    );
    restart_multisig_hub();

    // multisig wallets
    let multisig_wlt_keys =
        MultisigKeys::new(cosigners.clone(), threshold_colored, threshold_vanilla);
    let mut wlt_1_multisig = get_test_ms_wallet(&multisig_wlt_keys, format!("{random_str}_1"));
    let wlt_1_multisig_online = ms_go_online(&mut wlt_1_multisig, &cosigner_tokens[0]);
    let mut wlt_2_multisig = get_test_ms_wallet(&multisig_wlt_keys, format!("{random_str}_2"));
    let wlt_2_multisig_online = ms_go_online(&mut wlt_2_multisig, &cosigner_tokens[1]);
    let mut wlt_3_multisig = get_test_ms_wallet(&multisig_wlt_keys, format!("{random_str}_3"));
    let wlt_3_multisig_online = ms_go_online(&mut wlt_3_multisig, &cosigner_tokens[2]);

    // singlesig wallets (for signing)
    let wlt_1_singlesig = get_test_wallet_with_keys(&wlt_1_keys);
    let wlt_2_singlesig = get_test_wallet_with_keys(&wlt_2_keys);
    let wlt_3_singlesig = get_test_wallet_with_keys(&wlt_3_keys);

    // multisig parties
    let mut wlt_1 = ms_party!(
        &wlt_1_singlesig,
        &mut wlt_1_multisig,
        wlt_1_multisig_online,
        &cosigner_xpubs[0]
    );
    let mut wlt_2 = ms_party!(
        &wlt_2_singlesig,
        &mut wlt_2_multisig,
        wlt_2_multisig_online,
        &cosigner_xpubs[1]
    );
    let mut wlt_3 = ms_party!(
        &wlt_3_singlesig,
        &mut wlt_3_multisig,
        wlt_3_multisig_online,
        &cosigner_xpubs[2]
    );

    // fund wallet 1
    let sats = 30_000;
    send_sats_to_address(wlt_1.get_address(), Some(sats));
    mine(false);

    check_hub_info(&mut [&mut wlt_1, &mut wlt_2, &mut wlt_3]);

    // create UTXOs
    println!("\n=== create UTXOs ===");
    check_wallets_up_to_date(&mut [&mut wlt_1, &mut wlt_2, &mut wlt_3]);
    let op_init = wlt_1.create_utxos_init(false, None, None, FEE_RATE);
    operation_complete::<CreateUtxosHandler>(
        op_init.operation_idx,
        &mut [&mut wlt_1, &mut wlt_2],
        &mut [],
        &mut [&mut wlt_3],
        true,
    );
    mine(false);

    // issue NIA
    println!("\n=== issue NIA ===");
    let IssuedAsset::Nia(nia_asset) = issue_asset(
        &mut wlt_1,
        &mut [&mut wlt_2, &mut wlt_3],
        AssetSchema::Nia,
        Some(&[AMOUNT_SMALL]),
        None,
    ) else {
        unreachable!()
    };

    // send to a singlesig wallet, whose proxy the cosigners reach through a relay
    println!("\n=== send with a post error ===");
    let mut singlesig_wlt = get_funded_party!();
    let relay = ProxyRelay::start();
    let rcv_data = singlesig_wlt.blind_receive();
    let recipient_map = HashMap::from([(
        nia_asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(1),
            recipient_id: rcv_data.recipient_id.clone(),
            public_key: Some(rcv_data.public_key.clone()),
            expiration_timestamp: Some(rcv_data.expiration_timestamp),
            encryption: Encryption::Optional,
            witness_data: None,
            transport_endpoints: vec![relay.endpoint.clone()],
        }],
    )]);
    let op_init = wlt_1.send_init(recipient_map);
    wlt_1.sync_with_hub();
    let signed_psbt = wlt_1.sign(&op_init.psbt);
    wlt_1.respond_to_operation(op_init.operation_idx, RespondToOperation::Ack(signed_psbt));

    // wlt_2 approves the send as well, then ends it as that reaches the threshold, but it cannot
    // reach the recipient proxy: the send is left for the cosigners to end
    wlt_2.sync_with_hub();
    let relay_addr = relay.stop();
    let signed_psbt = wlt_2.sign(&op_init.psbt);
    let result =
        wlt_2.respond_to_operation_res(op_init.operation_idx, RespondToOperation::Ack(signed_psbt));
    assert_matches!(result, Err(Error::Proxy { .. }));

    // once the recipient proxy can be reached again every cosigner ends the send, wlt_2 included
    let _relay = ProxyRelay::start_at(relay_addr);
    wlt_2.sync_with_hub();
    wlt_1.sync_with_hub();
    wlt_3.sync_with_hub();
    check_wallets_up_to_date(&mut [&mut wlt_1, &mut wlt_2, &mut wlt_3]);

    // the recipient gets the consignment, ACKs and obtains the signed TX, which the failure of
    // wlt_2 didn't revoke, so it broadcasts it without waiting for a cosigner to do that
    singlesig_wlt.wait_for_refresh(None);
    check_transfer_status(
        &[&singlesig_wlt],
        &[Some(&nia_asset.asset_id)],
        None,
        None,
        TransferStatus::WaitingConfirmations,
    );

    // the transfer settles
    for wlt in [&mut wlt_1, &mut wlt_2, &mut wlt_3] {
        wlt.wait_for_refresh(Some(&nia_asset.asset_id));
    }
    settle_transfer(
        &mut [&mut wlt_1, &mut wlt_2, &mut wlt_3],
        &mut [&mut singlesig_wlt],
        Some(&nia_asset.asset_id),
        None,
        Some(&op_init.psbt),
        false,
    );
    check_transfer_status(
        &[&wlt_1, &wlt_2, &wlt_3],
        &[Some(&nia_asset.asset_id)],
        None,
        None,
        TransferStatus::Settled,
    );
    check_transfer_status(
        &[&singlesig_wlt],
        &[Some(&nia_asset.asset_id)],
        None,
        None,
        TransferStatus::Settled,
    );
    check_asset_balance(&[&singlesig_wlt], &nia_asset.asset_id, (1, 1, 1));
}

#[test]
#[parallel]
#[serial(hub)]
#[serial(evm)]
fn mint_refused() {
    initialize();
    op_counter_reset();

    let bitcoin_network = BitcoinNetwork::Regtest;
    let threshold_colored = 2;
    let threshold_vanilla = 2;
    let random_str: String = rand::rng()
        .sample_iter(&Alphanumeric)
        .take(6)
        .map(char::from)
        .collect();

    // multisig wallet keys
    let wlt_1_keys = generate_keys(bitcoin_network, WitnessVersion::Taproot);
    let wlt_2_keys = generate_keys(bitcoin_network, WitnessVersion::Taproot);

    // cosigners
    let cosigners = vec![
        Cosigner::from_keys(&wlt_1_keys, None),
        Cosigner::from_keys(&wlt_2_keys, None),
    ];
    let cosigner_xpubs: Vec<String> = cosigners
        .iter()
        .map(|c| c.account_xpub_colored.clone())
        .collect();

    // biscuit token setup
    let root_keypair = KeyPair::new();
    let root_public_key = root_keypair.public();
    let mut cosigner_tokens = vec![];
    for cosigner_xpub in &cosigner_xpubs {
        cosigner_tokens.push(create_token(
            &root_keypair,
            Role::Cosigner(cosigner_xpub.clone()),
            None,
        ));
    }
    let wo_token = create_token(&root_keypair, Role::WatchOnly, None);

    // hub setup
    write_hub_config(
        &cosigner_xpubs,
        threshold_colored,
        threshold_vanilla,
        root_public_key.to_bytes_hex(),
        None,
    );
    restart_multisig_hub();

    // multisig wallets
    let multisig_wlt_keys =
        MultisigKeys::new(cosigners.clone(), threshold_colored, threshold_vanilla);
    let mut wlt_1_multisig = get_test_ms_wallet(&multisig_wlt_keys, format!("{random_str}_1"));
    let wlt_1_multisig_online = ms_go_online(&mut wlt_1_multisig, &cosigner_tokens[0]);
    let mut wlt_2_multisig = get_test_ms_wallet(&multisig_wlt_keys, format!("{random_str}_2"));
    let wlt_2_multisig_online = ms_go_online(&mut wlt_2_multisig, &cosigner_tokens[1]);
    let wlt_1_singlesig = get_test_wallet_with_keys(&wlt_1_keys);
    let wlt_2_singlesig = get_test_wallet_with_keys(&wlt_2_keys);
    let mut wlt_wo_multisig = get_test_ms_wallet(&multisig_wlt_keys, format!("{random_str}_wo"));
    let wlt_wo_multisig_online = ms_go_online(&mut wlt_wo_multisig, &wo_token);
    let mut wlt_1 = ms_party!(
        &wlt_1_singlesig,
        &mut wlt_1_multisig,
        wlt_1_multisig_online,
        &cosigner_xpubs[0]
    );
    let mut wlt_2 = ms_party!(
        &wlt_2_singlesig,
        &mut wlt_2_multisig,
        wlt_2_multisig_online,
        &cosigner_xpubs[1]
    );
    let mut wlt_wo = ms_party!(&mut wlt_wo_multisig, wlt_wo_multisig_online);

    // a singlesig wallet mints a bridged asset to a multisig invoice
    let token_contract = deploy_test_erc20("Bridged Token", "BRG", 18, 1_000_000);
    let bridge_contract = deploy_bridge(&token_contract.address);
    let mut minter = get_funded_party!();
    let asset = minter.issue_asset_bfa(2, bridge_contract.address.clone(), None);
    // (the wallet has no backup info yet, which the witness_receive helper checks)
    let receive_data = wlt_1.witness_receive_res().unwrap();
    op_counter_bump();
    sync_wallets_full(&mut [&mut wlt_2]);
    let recipient = Recipient {
        assignment: Assignment::Fungible(AMOUNT),
        recipient_id: receive_data.recipient_id.clone(),
        witness_data: Some(WitnessData {
            amount_sat: 1000,
            blinding: None,
        }),
        transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        public_key: Some(receive_data.public_key.clone()),
        expiration_timestamp: None,
        encryption: Encryption::Optional,
    };
    minter.mint_begin(minter.online, &asset.asset_id, recipient);

    // every cosigner refuses it, without checking it, so no lock is made for it (temporary, see
    // MultisigWallet)
    for wlt in [&mut wlt_1, &mut wlt_2] {
        wlt.wait_for_refresh(None);
        assert!(
            wlt.multisig
                .get_received_mint(receive_data.recipient_id.clone())
                .unwrap()
                .is_empty()
        );
    }
    check_transfer_status(
        &[&wlt_1, &wlt_2],
        &[None],
        None,
        Some(receive_data.batch_transfer_idx),
        TransferStatus::Failed,
    );

    // so does the watch-only
    watch_only_wallet_sync(&mut wlt_wo);
    let wo_online = wlt_wo.online();
    wlt_wo
        .multisig_mut()
        .refresh(wo_online, None, vec![], false)
        .unwrap();
    let transfer = wlt_wo
        .list_transfers(None)
        .into_iter()
        .find(|t| t.batch_transfer_idx == receive_data.batch_transfer_idx)
        .unwrap();
    assert_eq!(transfer.status, TransferStatus::Failed);
    assert!(
        wlt_wo
            .multisig
            .get_received_mint(receive_data.recipient_id.clone())
            .unwrap()
            .is_empty()
    );
}
