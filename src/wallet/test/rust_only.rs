use super::*;

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn success() {
    initialize();

    let amt_sat = 500;
    let blinding = 777;

    // wallets
    let mut party_send = get_funded_noutxo_party!();
    let mut recv_party = get_empty_party!();

    // create 1 UTXO and send the rest
    party_send.create_utxos(false, Some(1), None, FEE_RATE, None);
    party_send.send_btc(&recv_party.get_address(), 99_998_200);

    // issue
    let asset = party_send.issue_asset_nia(Some(&[AMOUNT]));

    // prepare PSBT
    let address = BdkAddress::from_str(&recv_party.get_address()).unwrap();
    let mut tx_builder = party_send.wallet.bdk_wallet_mut().build_tx();
    tx_builder
        .add_recipient(
            address.assume_checked().script_pubkey(),
            BdkAmount::from_sat(amt_sat),
        )
        .fee_rate(FeeRate::from_sat_per_vb_u32(FEE_RATE as u32));
    let mut psbt = tx_builder.finish().unwrap();
    let mut psbt_copy = psbt.clone();
    assert!(
        !psbt
            .unsigned_tx
            .output
            .iter()
            .any(|o| o.script_pubkey.is_op_return())
    );
    assert!(psbt.proprietary.is_empty());

    // color PSBT
    assert_eq!(psbt.unsigned_tx.input.len(), 1);
    let mut output_map = HashMap::new();
    let output = psbt
        .unsigned_tx
        .output
        .iter()
        .enumerate()
        .find(|(_, o)| o.value.to_sat() == amt_sat)
        .unwrap();
    let vout = output.0 as u32;
    output_map.insert(vout, AMOUNT); // sending AMOUNT since color_psbt doesn't support change
    let asset_coloring_info = AssetColoringInfo {
        output_map,
        static_blinding: Some(blinding),
    };
    let asset_info_map: HashMap<ContractId, AssetColoringInfo> = HashMap::from_iter([(
        ContractId::from_str(&asset.asset_id).unwrap(),
        asset_coloring_info,
    )]);
    let coloring_info = ColoringInfo {
        asset_info_map,
        static_blinding: Some(blinding),
        nonce: None,
    };
    let (fascia, beneficiaries) = party_send
        .wallet
        .color_psbt(&mut psbt, coloring_info.clone())
        .unwrap();

    // check PSBT
    assert!(
        psbt.unsigned_tx
            .output
            .iter()
            .any(|o| o.script_pubkey.is_op_return())
    );
    // the RGB data are removed once committed
    assert!(psbt.proprietary.is_empty());
    assert!(psbt.inputs.iter().all(|i| i.proprietary.is_empty()));
    assert!(psbt.outputs.iter().all(|o| o.proprietary.is_empty()));
    let vout = vout + 1;

    // check fascia
    assert_eq!(fascia.bundles().len(), 1);
    let (_cid, bundle) = fascia.bundles().iter().next().unwrap();
    let im_keys = bundle.input_map.keys();
    assert_eq!(im_keys.len(), 1);
    let mut transitions = bundle.known_transitions.iter().map(|kt| &kt.transition);
    assert_eq!(transitions.len(), 1);
    let transition = transitions.next().unwrap();
    let assignments = &transition.assignments;
    assert_eq!(assignments.len(), 1);
    let (_, fungible) = assignments.iter().next().unwrap();
    let fungible = fungible.as_fungible();
    assert_eq!(fungible.len(), 1);
    let fungible = fungible.first().unwrap();
    let (seal, state) = fungible.as_revealed().unwrap();
    assert_eq!(seal.txid, TxPtr::WitnessTx);
    assert_eq!(seal.vout.into_u32(), vout);
    assert_eq!(seal.blinding, blinding);
    assert_eq!(state.as_u64(), AMOUNT);

    // check beneficiaries
    assert_eq!(beneficiaries.len(), 1);
    let (_cid, seals) = beneficiaries.first_key_value().unwrap();
    let seal = match seals.first().unwrap() {
        BuilderSeal::Revealed(r) => r,
        BuilderSeal::Concealed(_) => panic!("revealed expected"),
    };
    assert_eq!(seal.txid, TxPtr::WitnessTx);
    assert_eq!(seal.vout.into_u32(), vout);
    assert_eq!(seal.blinding, blinding);

    // color PSBT and consume
    let transfers = party_send
        .wallet
        .color_psbt_and_consume(&mut psbt_copy, coloring_info)
        .unwrap();

    // check that the two color_psbt* methods produce matching PSBTs (no additional changes)
    assert_eq!(psbt, psbt_copy);

    // save consignment to file
    let txid = psbt_copy.unsigned_tx.compute_txid().to_string();
    let transfers_dir = party_send.wallet.get_transfers_dir().join(&txid);
    let consignment_path = transfers_dir.join(CONSIGNMENT_FILE.as_str());
    std::fs::create_dir_all(&transfers_dir).unwrap();
    assert_eq!(transfers.len(), 1);
    transfers
        .first()
        .unwrap()
        .save_file(&consignment_path)
        .unwrap();

    // the invoice must be reserved on the proxy before a consignment can be posted
    let recipient_pk = hex::encode(gen_ed25519().verifying_key().to_bytes());
    let proxy_client = get_proxy_client(Some(PROXY_URL));
    proxy_client
        .prepare_invoice(
            &invoice_id(&txid, &recipient_pk),
            &(now().unix_timestamp() + 3600).to_string(),
            &recipient_pk,
            1,
            None,
        )
        .unwrap();
    post_test_consignment(
        &proxy_client,
        &txid,
        &recipient_pk,
        &consignment_path,
        FAKE_HASH,
    );

    // accept transfer
    let (consignment, assignments, _) = recv_party
        .wallet
        .accept_transfer_consignment(
            recv_party.online,
            consignment_path,
            txid.clone(),
            vout,
            blinding,
        )
        .unwrap();
    assert_eq!(consignment.contract_id().to_string(), asset.asset_id);
    assert_eq!(assignments, vec![Assignment::Fungible(AMOUNT)]);

    // consume fascia
    party_send.wallet.consume_fascia(fascia, None).unwrap();
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn list_unspents_vanilla_success() {
    initialize();

    // wallets
    let mut party = get_empty_party!();

    // no unspents
    let bak_info_before = party.db_backup_info_opt();
    assert!(bak_info_before.is_none());
    let unspent_list = party.list_unspents_vanilla(None);
    let bak_info_after = party.db_backup_info_opt();
    assert!(bak_info_after.is_none());
    assert_eq!(unspent_list.len(), 0);

    let _guard = stop_mining();

    send_to_address(party.get_address());

    // one unspent, no confirmations
    let unspent_list = party.list_unspents_vanilla(None);
    assert_eq!(unspent_list.len(), 0);
    let unspent_list = party.list_unspents_vanilla(Some(0));
    assert_eq!(unspent_list.len(), 1);

    drop(_guard);
    mine(false);

    // one unspent, 1 confirmation
    let unspent_list = party.list_unspents_vanilla(None);
    assert_eq!(unspent_list.len(), 1);
    let unspent_list = party.list_unspents_vanilla(Some(0));
    assert_eq!(unspent_list.len(), 1);

    party.create_utxos_default();

    // one unspent (change), colored unspents not listed
    mine(false);
    let unspent_list = party.list_unspents_vanilla(None);
    assert_eq!(unspent_list.len(), 1);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn list_unspents_vanilla_skip_sync() {
    initialize();

    let mut party = get_empty_party!();

    fund_wallet(party.get_address());

    // no unspents if skipping sync
    let unspents = party
        .wallet
        .list_unspents_vanilla(party.online, MIN_CONFIRMATIONS, true)
        .unwrap();
    assert_eq!(unspents.len(), 0);

    // 1 unspent after manually syncing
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
    let unspents = party
        .wallet
        .list_unspents_vanilla(party.online, MIN_CONFIRMATIONS, true)
        .unwrap();
    assert_eq!(unspents.len(), 1);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn save_new_asset_success() {
    initialize();
    let asset_amount: u64 = 66;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_empty_party!();

    // NIA
    let nia_asset = party.issue_asset_nia(None);
    party.check_save_new_asset(
        &mut rcv_party,
        &nia_asset.asset_id,
        Assignment::Fungible(asset_amount),
    );
    assert!(rcv_party.db_check_asset_exists(&nia_asset.asset_id).is_ok());
    let asset_model = rcv_party.db_asset(&nia_asset.asset_id);
    assert_eq!(asset_model.id, nia_asset.asset_id);
    assert_eq!(asset_model.initial_supply, AMOUNT.to_string());
    assert_eq!(asset_model.name, NAME);
    assert_eq!(asset_model.precision, PRECISION);
    assert_eq!(asset_model.ticker.unwrap(), TICKER);
    assert_eq!(asset_model.schema, AssetSchema::Nia);

    // CFA
    let cfa_asset = party.issue_asset_cfa(None, None);
    party.check_save_new_asset(
        &mut rcv_party,
        &cfa_asset.asset_id,
        Assignment::Fungible(asset_amount),
    );
    assert!(rcv_party.db_check_asset_exists(&cfa_asset.asset_id).is_ok());
    let asset_model = rcv_party.db_asset(&cfa_asset.asset_id);
    assert_eq!(asset_model.id, cfa_asset.asset_id);
    assert_eq!(asset_model.initial_supply, AMOUNT.to_string());
    assert_eq!(asset_model.name, NAME);
    assert_eq!(asset_model.precision, PRECISION);
    assert!(asset_model.ticker.is_none());
    assert_eq!(asset_model.schema, AssetSchema::Cfa);

    // UDA
    let image_str = ["tests", "qrcode.png"].join(MAIN_SEPARATOR_STR);
    let uda_asset =
        party.issue_asset_uda(Some(DETAILS), Some(FILE_STR), vec![&image_str, FILE_STR]);
    party.create_utxos(false, None, None, FEE_RATE, None);
    party.check_save_new_asset(&mut rcv_party, &uda_asset.asset_id, Assignment::NonFungible);
    assert!(rcv_party.db_check_asset_exists(&uda_asset.asset_id).is_ok());
    let asset_model = rcv_party.db_asset(&uda_asset.asset_id);
    assert_eq!(asset_model.id, uda_asset.asset_id);
    assert_eq!(asset_model.initial_supply, 1.to_string());
    assert_eq!(asset_model.name, NAME);
    assert_eq!(asset_model.precision, PRECISION);
    assert_eq!(asset_model.ticker.unwrap(), TICKER);
    assert_eq!(asset_model.schema, AssetSchema::Uda);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn color_psbt_uda() {
    initialize();

    let nonce = 42u64;

    // wallets
    let mut party_send = get_funded_noutxo_party!();

    // create 1 UTXO and send the rest
    party_send.create_utxos(false, Some(1), None, FEE_RATE, None);
    let mut recv_party = get_empty_party!();
    party_send.send_btc(&recv_party.get_address(), 99_998_200);

    // issue
    let asset = party_send.issue_asset_uda(None, None, vec![]);

    // create a custom BDK wallet with p2wpkh descriptor to avoid p2tr outputs,
    // so that the OP_RETURN is appended at the end
    let mnemonic = Mnemonic::parse_in(
        Language::English,
        "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about",
    )
    .unwrap();
    let xprv = Xpriv::new_master(BdkNetwork::Regtest, &mnemonic.to_seed("")).unwrap();
    let custom_bdk_wallet =
        BdkWallet::create(format!("wpkh({xprv}/0/*)"), format!("wpkh({xprv}/1/*)"))
            .network(BdkNetwork::Regtest)
            .create_wallet_no_persist()
            .unwrap();
    let p2wpkh_addr = custom_bdk_wallet
        .peek_address(KeychainKind::External, 0)
        .address;

    // prepare PSBT: drain all wallet UTXOs to the p2wpkh address (no p2tr outputs, no change)
    let mut tx_builder = party_send.wallet.bdk_wallet_mut().build_tx();
    tx_builder
        .drain_wallet()
        .drain_to(p2wpkh_addr.script_pubkey())
        .fee_rate(FeeRate::from_sat_per_vb_u32(FEE_RATE as u32));
    let mut psbt = tx_builder.finish().unwrap();
    assert!(
        !psbt
            .unsigned_tx
            .output
            .iter()
            .any(|o| o.script_pubkey.is_op_return())
    );
    assert!(psbt.proprietary.is_empty());

    // color PSBT
    assert_eq!(psbt.unsigned_tx.input.len(), 1);
    let mut output_map = HashMap::new();
    output_map.insert(0u32, 1u64); // UDA: assign to vout 0, amount 1
    let asset_coloring_info = AssetColoringInfo {
        output_map,
        static_blinding: None,
    };
    let asset_info_map: HashMap<ContractId, AssetColoringInfo> = HashMap::from_iter([(
        ContractId::from_str(&asset.asset_id).unwrap(),
        asset_coloring_info,
    )]);
    let coloring_info = ColoringInfo {
        asset_info_map,
        static_blinding: None,
        nonce: Some(nonce),
    };
    let (fascia, beneficiaries) = party_send
        .wallet
        .color_psbt(&mut psbt, coloring_info)
        .unwrap();

    // check PSBT: OP_RETURN is appended at the end
    assert!(
        psbt.unsigned_tx
            .output
            .iter()
            .any(|o| o.script_pubkey.is_op_return())
    );
    // the RGB data are removed once committed
    assert!(psbt.proprietary.is_empty());
    assert!(psbt.inputs.iter().all(|i| i.proprietary.is_empty()));
    assert!(psbt.outputs.iter().all(|o| o.proprietary.is_empty()));
    assert!(
        psbt.unsigned_tx
            .output
            .last()
            .unwrap()
            .script_pubkey
            .is_op_return()
    );

    // check fascia
    assert_eq!(fascia.bundles().len(), 1);
    let (_cid, bundle) = fascia.bundles().iter().next().unwrap();
    let im_keys = bundle.input_map.keys();
    assert_eq!(im_keys.len(), 1);
    let mut transitions = bundle.known_transitions.iter().map(|kt| &kt.transition);
    assert_eq!(transitions.len(), 1);
    let transition = transitions.next().unwrap();
    let assignments = &transition.assignments;
    assert_eq!(assignments.len(), 1);
    let (_, structured) = assignments.iter().next().unwrap();
    let structured = structured.as_structured();
    assert_eq!(structured.len(), 1);
    let seal = structured.first().unwrap().revealed_seal().unwrap();
    assert_eq!(seal.txid, TxPtr::WitnessTx);
    assert_eq!(seal.vout.into_u32(), 0);

    // check beneficiaries
    assert_eq!(beneficiaries.len(), 1);
    let (_cid, seals) = beneficiaries.first_key_value().unwrap();
    let seal = match seals.first().unwrap() {
        BuilderSeal::Revealed(r) => r,
        BuilderSeal::Concealed(_) => panic!("revealed expected"),
    };
    assert_eq!(seal.txid, TxPtr::WitnessTx);
    assert_eq!(seal.vout.into_u32(), 0);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn color_psbt_vouts() {
    initialize();

    let mut party_send = get_funded_noutxo_party!();
    let mut recv_party = get_empty_party!();
    party_send.create_utxos(false, Some(1), None, FEE_RATE, None);
    party_send.send_btc(&recv_party.get_address(), 99_998_200);
    let asset = party_send.issue_asset_nia(Some(&[AMOUNT]));
    let contract_id = ContractId::from_str(&asset.asset_id).unwrap();

    let address = BdkAddress::from_str(&recv_party.get_address()).unwrap();
    let mut tx_builder = party_send.wallet.bdk_wallet_mut().build_tx();
    tx_builder
        .add_recipient(
            address.assume_checked().script_pubkey(),
            BdkAmount::from_sat(500),
        )
        .fee_rate(FeeRate::from_sat_per_vb_u32(FEE_RATE as u32));
    let mut transaction = tx_builder.finish().unwrap().unsigned_tx;
    // Split the recipient output to cover both ends of the original vout range.
    let mut output = transaction.output[0].clone();
    output.value = BdkAmount::from_sat(output.value.to_sat() / 2);
    transaction.output[0].value -= output.value;
    transaction.output.push(output);
    assert_eq!(transaction.output.len(), 2);

    for taproot in [false, true] {
        // An existing OP_RETURN at any position must leave the vouts unchanged.
        for opreturn_index in [None, Some(0), Some(1), Some(2)] {
            let mut transaction = transaction.clone();
            if !taproot {
                for output in &mut transaction.output {
                    output.script_pubkey = ScriptBuf::new_p2wsh(&ScriptBuf::new().wscript_hash());
                }
            }
            if let Some(index) = opreturn_index {
                transaction.output.insert(
                    index,
                    TxOut {
                        value: BdkAmount::ZERO,
                        script_pubkey: ScriptBuf::new_op_return([]),
                    },
                );
            }
            let output_count = transaction.output.len() as u32;
            for vout in 0..=output_count + 1 {
                if transaction
                    .output
                    .get(vout as usize)
                    .is_some_and(|o| o.script_pubkey.is_op_return())
                {
                    continue;
                }
                let mut psbt = Psbt::from_unsigned_tx(transaction.clone()).unwrap();
                let coloring_info = ColoringInfo {
                    asset_info_map: HashMap::from_iter([(
                        contract_id,
                        AssetColoringInfo {
                            output_map: HashMap::from_iter([(vout, AMOUNT)]),
                            static_blinding: Some(777),
                        },
                    )]),
                    static_blinding: Some(777),
                    nonce: None,
                };
                let result = party_send.wallet.color_psbt(&mut psbt, coloring_info);
                if vout >= output_count {
                    let msg = "invalid vout in output_map, does not exist in the given PSBT";
                    assert!(
                        matches!(&result, Err(Error::InvalidColoringInfo { details }) if details == msg),
                        "taproot={taproot}, opreturn_index={opreturn_index:?}, vout={vout}: {result:?}"
                    );
                    continue;
                }

                let (fascia, beneficiaries) = result.unwrap();
                let expected_vout = vout + u32::from(taproot && opreturn_index.is_none());
                assert_eq!(
                    psbt.unsigned_tx.output[expected_vout as usize],
                    transaction.output[vout as usize]
                );
                assert_eq!(
                    psbt.unsigned_tx.output.len(),
                    output_count as usize + usize::from(opreturn_index.is_none())
                );
                let seal = match beneficiaries[&contract_id].first().unwrap() {
                    BuilderSeal::Revealed(seal) => seal,
                    BuilderSeal::Concealed(_) => panic!("revealed expected"),
                };
                assert_eq!(seal.vout.into_u32(), expected_vout);

                let bundle = fascia.bundles().get(&contract_id).unwrap();
                let transition = &bundle.known_transitions.iter().next().unwrap().transition;
                let (_, assignments) = transition.assignments.iter().next().unwrap();
                let seal = assignments
                    .as_fungible()
                    .first()
                    .unwrap()
                    .revealed_seal()
                    .unwrap();
                assert_eq!(seal.vout.into_u32(), expected_vout);
            }
        }
    }
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn color_psbt_fail() {
    initialize();

    let amt_sat = 500;
    let blinding = 777;

    // wallets
    let mut party_send = get_funded_noutxo_party!();
    let mut recv_party = get_empty_party!();

    // create 1 UTXO and send the rest
    party_send.create_utxos(false, Some(1), None, FEE_RATE, None);
    party_send.send_btc(&recv_party.get_address(), 99_998_200);

    // issue
    let asset = party_send.issue_asset_nia(Some(&[AMOUNT]));

    // prepare PSBT
    let address = BdkAddress::from_str(&recv_party.get_address()).unwrap();
    let mut tx_builder = party_send.wallet.bdk_wallet_mut().build_tx();
    tx_builder
        .add_recipient(
            address.assume_checked().script_pubkey(),
            BdkAmount::from_sat(amt_sat),
        )
        .fee_rate(FeeRate::from_sat_per_vb_u32(FEE_RATE as u32));
    let mut psbt = tx_builder.finish().unwrap();

    // prepare coloring data
    assert_eq!(psbt.unsigned_tx.input.len(), 1);
    let mut output_map = HashMap::new();
    let output = psbt
        .unsigned_tx
        .output
        .iter()
        .enumerate()
        .find(|(_, o)| o.value.to_sat() == amt_sat)
        .unwrap();
    output_map.insert(output.0 as u32, AMOUNT);

    // wrong contract ID
    let fake_cid = "rgb:Ar4ouaLv-b7f7Dc_-z5EMvtu-FA5KNh1-nlae~jk-8xMBo7E";
    let asset_coloring_info = AssetColoringInfo {
        output_map: output_map.clone(),
        static_blinding: Some(blinding),
    };
    let asset_info_map: HashMap<ContractId, AssetColoringInfo> =
        HashMap::from_iter([(ContractId::from_str(fake_cid).unwrap(), asset_coloring_info)]);
    let coloring_info = ColoringInfo {
        asset_info_map,
        static_blinding: Some(blinding),
        nonce: None,
    };
    let result = party_send.wallet.color_psbt(&mut psbt, coloring_info);
    assert!(matches!(result, Err(Error::AssetNotFound { asset_id }) if asset_id == fake_cid));

    // wrong output map vout
    let fake_o_map: HashMap<u32, u64> = HashMap::from_iter([(666, AMOUNT)]);
    let asset_coloring_info = AssetColoringInfo {
        output_map: fake_o_map,
        static_blinding: Some(blinding),
    };
    let asset_info_map: HashMap<ContractId, AssetColoringInfo> = HashMap::from_iter([(
        ContractId::from_str(&asset.asset_id).unwrap(),
        asset_coloring_info,
    )]);
    let coloring_info = ColoringInfo {
        asset_info_map,
        static_blinding: Some(blinding),
        nonce: None,
    };
    let result = party_send.wallet.color_psbt(&mut psbt, coloring_info);
    let msg = "invalid vout in output_map, does not exist in the given PSBT";
    assert!(matches!(result, Err(Error::InvalidColoringInfo { details: m }) if m == msg));

    // wrong output map amount
    let fake_o_map = output_map.keys().map(|k| (*k, 999u64)).collect();
    let asset_coloring_info = AssetColoringInfo {
        output_map: fake_o_map,
        static_blinding: Some(blinding),
    };
    let asset_info_map: HashMap<ContractId, AssetColoringInfo> = HashMap::from_iter([(
        ContractId::from_str(&asset.asset_id).unwrap(),
        asset_coloring_info,
    )]);
    let coloring_info = ColoringInfo {
        asset_info_map,
        static_blinding: Some(blinding),
        nonce: None,
    };
    let result = party_send
        .wallet
        .color_psbt(&mut psbt, coloring_info.clone());
    let msg = "total amount in output_map (999) greater than available (666)";
    assert!(matches!(result, Err(Error::InvalidColoringInfo { details: m }) if m == msg));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn color_psbt_overflow_fail() {
    initialize();

    let amt_sat = 500;
    let blinding = 777;

    // wallets
    let mut party_send = get_funded_noutxo_party!();
    let mut recv_party = get_empty_party!();

    // create 1 UTXO and send the rest
    party_send.create_utxos(false, Some(1), None, FEE_RATE, None);
    party_send.send_btc(&recv_party.get_address(), 99_998_200);

    // issue
    let asset = party_send.issue_asset_nia(Some(&[AMOUNT]));

    // total amount in output_map overflows u64: two valid vouts whose amounts sum to
    // more than u64::MAX (the checked sum must error before reaching the available check)
    let address = BdkAddress::from_str(&recv_party.get_address()).unwrap();
    let mut tx_builder = party_send.wallet.bdk_wallet_mut().build_tx();
    tx_builder
        .add_recipient(
            address.assume_checked().script_pubkey(),
            BdkAmount::from_sat(amt_sat),
        )
        .fee_rate(FeeRate::from_sat_per_vb_u32(FEE_RATE as u32));
    let mut transaction = tx_builder.finish().unwrap().unsigned_tx;
    let mut output = transaction.output[0].clone();
    output.value = BdkAmount::from_sat(output.value.to_sat() / 2);
    transaction.output[0].value -= output.value;
    transaction.output.push(output);
    let mut psbt = Psbt::from_unsigned_tx(transaction).unwrap();
    let output_map: HashMap<u32, u64> = HashMap::from_iter([(0, u64::MAX), (1, 1)]);
    let asset_coloring_info = AssetColoringInfo {
        output_map,
        static_blinding: Some(blinding),
    };
    let asset_info_map: HashMap<ContractId, AssetColoringInfo> = HashMap::from_iter([(
        ContractId::from_str(&asset.asset_id).unwrap(),
        asset_coloring_info,
    )]);
    let coloring_info = ColoringInfo {
        asset_info_map,
        static_blinding: Some(blinding),
        nonce: None,
    };
    let result = party_send.wallet.color_psbt(&mut psbt, coloring_info);
    let msg = "total amount in output_map exceeds u64::MAX";
    assert!(matches!(result, Err(Error::InvalidColoringInfo { details: m }) if m == msg));

    // The largest vout is rejected before shifting for the OP_RETURN output.
    let address = BdkAddress::from_str(&recv_party.get_address()).unwrap();
    let mut tx_builder = party_send.wallet.bdk_wallet_mut().build_tx();
    tx_builder
        .add_recipient(
            address.assume_checked().script_pubkey(),
            BdkAmount::from_sat(amt_sat),
        )
        .fee_rate(FeeRate::from_sat_per_vb_u32(FEE_RATE as u32));
    let mut psbt = tx_builder.finish().unwrap();
    let output_map: HashMap<u32, u64> = HashMap::from_iter([(u32::MAX, AMOUNT)]);
    let asset_coloring_info = AssetColoringInfo {
        output_map,
        static_blinding: Some(blinding),
    };
    let asset_info_map: HashMap<ContractId, AssetColoringInfo> = HashMap::from_iter([(
        ContractId::from_str(&asset.asset_id).unwrap(),
        asset_coloring_info,
    )]);
    let coloring_info = ColoringInfo {
        asset_info_map,
        static_blinding: Some(blinding),
        nonce: None,
    };
    let result = party_send.wallet.color_psbt(&mut psbt, coloring_info);
    let msg = "invalid vout in output_map, does not exist in the given PSBT";
    assert!(matches!(result, Err(Error::InvalidColoringInfo { details: m }) if m == msg));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn check_proxy_url_success() {
    initialize();

    assert!(check_proxy_url(PROXY_URL).is_ok());
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn check_proxy_url_fail() {
    initialize();

    let result = check_proxy_url(PROXY_URL_MOD_PROTO);
    assert_matches!(result, Err(Error::InvalidProxyProtocol { version: _ }));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn accept_transfer_consignment_fail() {
    initialize();

    // === offline tests

    let mut offline_party = {
        let wallet = get_test_wallet(true, None);
        party!(wallet, Online { id: 0 })
    };
    let result = offline_party.wallet.accept_transfer_consignment(
        Online { id: 0 },
        PathBuf::from(s!("anyConsignmentPath")),
        FAKE_TXID.to_string(),
        0,
        0,
    );
    assert_matches!(result, Err(Error::Offline));

    // === online tests

    let mut party = get_empty_party!();

    // invalid txid
    let consignment_path = party
        .wallet
        .get_transfers_dir()
        .join(CONSIGNMENT_FILE.as_str());
    let result = party.wallet.accept_transfer_consignment(
        party.online,
        consignment_path,
        s!("invalidTxid"),
        0,
        0,
    );
    assert_matches!(result, Err(Error::InvalidTxid));

    // invalid consignment path
    let result = party.wallet.accept_transfer_consignment(
        party.online,
        PathBuf::from(s!("invalidConsignmentPath")),
        FAKE_TXID.to_string(),
        0,
        0,
    );
    assert_matches!(result, Err(Error::InvalidFilePath { file_path: m }) if m == "invalidConsignmentPath");
}

/// Send the whole `amount` of the asset with ID `asset_id` held by `party_send` (on its only UTXO)
/// to an output of `recv_party`, paid with `color_psbt_and_consume` at a seal with the given
/// `blinding`. Returns the path of the saved consignment, the TXID and the vout of the colored TX
/// paying `recv_party`, as `accept_transfer_consignment` takes them.
#[cfg(feature = "electrum")]
fn color_psbt_and_save_consignment(
    party_send: &mut SinglesigParty,
    recv_party: &mut SinglesigParty,
    asset_id: &str,
    amount: u64,
    blinding: u64,
) -> (PathBuf, String, u32) {
    let amt_sat = 500;
    let address = BdkAddress::from_str(&recv_party.get_address()).unwrap();
    let mut tx_builder = party_send.wallet.bdk_wallet_mut().build_tx();
    tx_builder
        .add_recipient(
            address.assume_checked().script_pubkey(),
            BdkAmount::from_sat(amt_sat),
        )
        .fee_rate(FeeRate::from_sat_per_vb_u32(FEE_RATE as u32));
    let mut psbt = tx_builder.finish().unwrap();
    let vout = psbt
        .unsigned_tx
        .output
        .iter()
        .position(|o| o.value.to_sat() == amt_sat)
        .unwrap() as u32;
    let coloring_info = ColoringInfo {
        asset_info_map: HashMap::from([(
            ContractId::from_str(asset_id).unwrap(),
            AssetColoringInfo {
                output_map: HashMap::from([(vout, amount)]),
                static_blinding: Some(blinding),
            },
        )]),
        static_blinding: Some(blinding),
        nonce: None,
    };
    let transfers = party_send
        .wallet
        .color_psbt_and_consume(&mut psbt, coloring_info)
        .unwrap();
    assert_eq!(transfers.len(), 1);
    // the OP_RETURN commitment is added as the first output
    let vout = vout + 1;
    let txid = psbt.unsigned_tx.compute_txid().to_string();
    let transfers_dir = party_send.wallet.get_transfers_dir().join(&txid);
    std::fs::create_dir_all(&transfers_dir).unwrap();
    let consignment_path = transfers_dir.join(CONSIGNMENT_FILE.as_str());
    transfers[0].save_file(&consignment_path).unwrap();
    (consignment_path, txid, vout)
}

/// Accepting a transfer consignment checks the assignments it receives against the reject list of
/// the asset, as a refresh does: an allowed assignment shields its history, even when the inputs
/// of the operation paying it are rejected (which the standalone validation refuses, see
/// `validate_consignment::reject_list`).
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn accept_transfer_consignment_reject_list() {
    initialize();

    let blinding = 777;
    let list_name = "accept_transfer_consignment.list";
    write_opouts_to_reject_list(list_name, &[]);

    // wallets
    let mut party_send = get_funded_noutxo_party!();
    let mut recv_party = get_empty_party!();

    // a single UTXO, holding the issued asset (with no inflation right)
    party_send.create_utxos(false, Some(1), None, FEE_RATE, None);
    party_send.send_btc(&recv_party.get_address(), 99_998_200);
    let asset = party_send.issue_asset_ifa(
        Some(&[AMOUNT]),
        Some(&[]),
        Some(format!("http://localhost:8140/lists/{list_name}")),
    );

    let (consignment_path, txid, vout) = color_psbt_and_save_consignment(
        &mut party_send,
        &mut recv_party,
        &asset.asset_id,
        AMOUNT,
        blinding,
    );
    let consignment = RgbTransfer::load_file(&consignment_path).unwrap();
    let transfer = consignment
        .bundles
        .iter()
        .flat_map(|wb| wb.bundle.known_transitions.iter())
        .next()
        .unwrap();
    let issuance = transfer.transition.inputs().into_iter().next().unwrap();
    let received = Opout::new(transfer.opid, OS_ASSET, 0);

    let mut accept = || {
        recv_party.wallet.accept_transfer_consignment(
            recv_party.online,
            consignment_path.clone(),
            txid.clone(),
            vout,
            blinding,
        )
    };

    // the received assignment rejected
    write_opouts_to_reject_list(list_name, &[received.to_string()]);
    let result = accept();
    assert_matches!(result, Err(Error::ConsignmentRejected { opouts }) if opouts == vec![received.to_string()]);

    // a rejected ancestor taints the received assignment
    write_opouts_to_reject_list(list_name, &[issuance.to_string()]);
    let result = accept();
    assert_matches!(result, Err(Error::ConsignmentRejected { opouts }) if opouts == vec![received.to_string()]);

    // an allowed received assignment shields its rejected ancestor
    write_opouts_to_reject_list(list_name, &[issuance.to_string(), format!("!{received}")]);
    let (_, assignments, _) = accept().unwrap();
    assert_eq!(assignments, vec![Assignment::Fungible(AMOUNT)]);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn get_tx_height_success() {
    initialize();

    let mut party = get_funded_party!();
    let mut rcv_party = get_empty_party!();

    let _guard = stop_mining();
    let txid = party.send_btc(&rcv_party.get_address(), 1000);

    // unconfirmed TX
    let result = party.wallet.get_tx_height(party.online, txid.clone());
    assert_matches!(result, Ok(None));

    drop(_guard);
    mine(false);

    // confirmed TX
    let result = party.wallet.get_tx_height(party.online, txid);
    assert_matches!(result, Ok(Some(height)) if height > 0);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn get_tx_height_fail() {
    initialize();

    // === offline tests

    let offline_party = {
        let wallet = get_test_wallet(true, None);
        party!(wallet, Online { id: 0 })
    };
    let result = offline_party
        .wallet
        .get_tx_height(Online { id: 0 }, FAKE_TXID.to_string());
    assert_matches!(result, Err(Error::Offline));

    // === online tests

    let party = get_empty_party!();

    // invalid txid
    let result = party.wallet.get_tx_height(party.online, s!("invalidTxid"));
    assert_matches!(result, Err(Error::InvalidTxid));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn update_witnesses_fail() {
    initialize();

    let offline_party = {
        let wallet = get_test_wallet(true, None);
        party!(wallet, Online { id: 0 })
    };
    let result = offline_party
        .wallet
        .update_witnesses(Online { id: 0 }, 0, vec![]);
    assert_matches!(result, Err(Error::Offline));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn update_witnesses_success() {
    initialize();

    let party = get_empty_party!();

    let result = party.wallet.update_witnesses(party.online, 0, vec![]);
    assert!(result.is_ok());
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn save_new_asset_fail() {
    initialize();

    let offline_party = {
        let wallet = get_test_wallet(true, None);
        party!(wallet, Online { id: 0 })
    };

    let mut party = get_funded_party!();
    let mut rcv_party = get_empty_party!();
    let asset = party.issue_asset_nia(None);
    let receive_data = rcv_party.witness_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(10),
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
    let consignment_path = party
        .wallet
        .get_send_consignment_path(&asset.asset_id, &txid);
    let consignment = RgbTransfer::load_file(consignment_path).unwrap();

    let result = offline_party
        .wallet
        .save_new_asset(Online { id: 0 }, consignment, txid);
    assert_matches!(result, Err(Error::Offline));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn send_end_db_update_only_fail() {
    initialize();

    let mut offline_party = {
        let wallet = get_test_wallet(true, None);
        party!(wallet, Online { id: 0 })
    };
    let result = offline_party
        .wallet
        .send_end_db_update_only(Online { id: 0 }, s!(""));
    assert_matches!(result, Err(Error::Offline));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn send_end_db_update_only_success() {
    initialize();

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let asset = party.issue_asset_nia(None);
    let receive_data = rcv_party.blind_receive_asset_expiry(None, None);
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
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
    let signed_psbt = party.wallet.sign_psbt(begin.psbt.clone(), None).unwrap();
    party.wallet.create_consignments(begin.psbt).unwrap();

    let result = party
        .wallet
        .send_end_db_update_only(party.online, signed_psbt.clone())
        .unwrap();

    assert!(!result.txid.is_empty());
    assert_eq!(result.batch_transfer_idx, begin.batch_transfer_idx.unwrap());
    assert_eq!(result.entropy, begin.details.entropy);
    assert!(
        party
            .check_test_transfer_status_sender(&result.txid, TransferStatus::WaitingConfirmations,)
    );

    // a donation that has already been ended cannot be ended again
    let result_again = party
        .wallet
        .send_end_db_update_only(party.online, signed_psbt);
    assert_matches!(result_again, Err(Error::CannotEndTransfer { txid }) if txid == result.txid);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn send_end_db_update_only_wrong_operation() {
    initialize();

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // a non-donation send
    let asset = party.issue_asset_ifa(None, None, None);
    let receive_data = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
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
    let begin = party.send_begin_result(&recipient_map).unwrap();
    let signed_psbt = party.wallet.sign_psbt(begin.psbt, None).unwrap();
    let txid = Psbt::from_str(&signed_psbt)
        .unwrap()
        .unsigned_tx
        .compute_txid()
        .to_string();
    let result = party
        .wallet
        .send_end_db_update_only(party.online, signed_psbt);
    assert_matches!(result, Err(Error::WrongOperation { txid: t }) if t == txid);

    // another operation
    let asset = party.issue_asset_ifa(None, None, None);
    let unsigned_psbt = party.burn_begin(&asset.asset_id, 1, None);
    let signed_psbt = party.wallet.sign_psbt(unsigned_psbt, None).unwrap();
    let txid = Psbt::from_str(&signed_psbt)
        .unwrap()
        .unsigned_tx
        .compute_txid()
        .to_string();
    let result = party
        .wallet
        .send_end_db_update_only(party.online, signed_psbt);
    assert_matches!(result, Err(Error::WrongOperation { txid: t }) if t == txid);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn send_end_db_update_only_unknown_transfer() {
    initialize();

    let amount: u64 = 10;
    let mut party_1 = get_funded_party!();
    let mut party_2 = get_funded_party!();

    let asset = party_1.issue_asset_nia(None);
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

    let result = party_2
        .wallet
        .send_end_db_update_only(party_2.online, signed_psbt);
    assert_matches!(result, Err(Error::UnknownTransfer { txid }) if txid == psbt_txid);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn upsert_witness_success() {
    initialize();

    let party = get_empty_party!();

    let result = party
        .wallet
        .upsert_witness(RgbTxid::from_str(FAKE_TXID).unwrap(), WitnessOrd::Tentative);
    assert!(result.is_ok());
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn create_consignments_success() {
    initialize();

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let asset = party.issue_asset_nia(None);
    let receive_data = rcv_party.blind_receive_asset_expiry(None, None);
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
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
    let psbt = party.send_begin_result(&recipient_map).unwrap().psbt;
    let result = party.wallet.create_consignments(psbt.clone());
    assert!(result.is_ok());
    let psbt = Psbt::from_str(&psbt).unwrap();
    let txid = psbt.extract_tx().unwrap().compute_txid().to_string();
    let consignment_path = party
        .wallet
        .get_asset_transfer_dir(party.wallet.get_transfers_dir().join(txid), &asset.asset_id)
        .join(CONSIGNMENT_FILE.as_str());
    assert!(consignment_path.is_file());
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn offline() {
    initialize();

    let mut wallet = get_test_wallet(true, None);
    let result = wallet.list_unspents_vanilla(Online { id: 0 }, MIN_CONFIRMATIONS, false);
    assert_matches!(result, Err(Error::Offline));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn is_asset_known_success() {
    initialize();

    let mut party = get_funded_party!();
    let asset = party.issue_asset_nia(None);
    let contract_id = ContractId::from_str(&asset.asset_id).unwrap();

    assert!(party.wallet.is_asset_known(contract_id).unwrap());

    let unknown_cid =
        ContractId::from_str("rgb:Ar4ouaLv-b7f7Dc_-z5EMvtu-FA5KNh1-nlae~jk-8xMBo7E").unwrap();
    assert!(!party.wallet.is_asset_known(unknown_cid).unwrap());
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn list_asset_media_success() {
    initialize();

    let mut party = get_funded_party!();

    let nia_asset = party.issue_asset_nia(None);
    let nia_medias = party
        .wallet
        .list_asset_media(nia_asset.asset_id.clone())
        .unwrap();
    assert!(nia_medias.is_empty());

    let cfa_asset = party
        .wallet
        .issue_asset_cfa(
            NAME.to_string(),
            None,
            PRECISION,
            vec![AMOUNT],
            Some(FILE_STR.to_string()),
        )
        .unwrap();
    let cfa_medias = party
        .wallet
        .list_asset_media(cfa_asset.asset_id.clone())
        .unwrap();
    assert_eq!(cfa_medias.len(), 1);
    assert_eq!(cfa_medias.iter().next().unwrap().mime, "text/plain");

    let image_str = ["tests", "qrcode.png"].join(MAIN_SEPARATOR_STR);
    let uda_asset =
        party.issue_asset_uda(Some(DETAILS), Some(FILE_STR), vec![&image_str, FILE_STR]);
    let uda_medias = party
        .wallet
        .list_asset_media(uda_asset.asset_id.clone())
        .unwrap();
    // the token media and the 2nd attachment are the same file, so they are returned once
    assert_eq!(uda_medias.len(), 2);
    let mimes: Vec<_> = uda_medias.iter().map(|m| m.mime.as_str()).collect();
    assert!(mimes.contains(&"text/plain"));
    assert!(mimes.contains(&"image/png"));
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn list_asset_media_fail() {
    initialize();

    let party = get_empty_party!();
    let unknown_asset_id = "rgb:Ar4ouaLv-b7f7Dc_-z5EMvtu-FA5KNh1-nlae~jk-8xMBo7E".to_string();
    let result = party.wallet.list_asset_media(unknown_asset_id);
    assert!(matches!(result, Err(Error::AssetNotFound { asset_id: _ })));
}
