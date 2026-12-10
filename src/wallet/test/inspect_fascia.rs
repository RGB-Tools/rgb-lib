use super::*;

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn fail() {
    initialize();

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let asset = party.issue_asset_nia(None);
    let asset_2 = party.issue_asset_nia(None);
    let receive_data = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(AMOUNT_SMALL),
            recipient_id: receive_data.recipient_id.clone(),
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
        }],
    )]);
    let res = party.send_begin_result(&recipient_map).unwrap();
    let details = res.details;
    party
        .wallet
        .inspect_fascia(
            res.psbt.clone(),
            details.fascia_path.clone(),
            Some(details.entropy),
            MAX_FASCIA_SIZE,
            MAX_FASCIA_BUNDLES,
        )
        .unwrap();

    // an entropy that isn't the one the fascia carries
    let result = party.wallet.inspect_fascia(
        res.psbt.clone(),
        details.fascia_path.clone(),
        Some(details.entropy.wrapping_add(1)),
        MAX_FASCIA_SIZE,
        MAX_FASCIA_BUNDLES,
    );
    assert_matches!(result, Err(Error::RgbInspection { details: d })
        if d.contains(&format!("built with entropy {}, not the given", details.entropy)));

    // inspect the PSBT against a tampered version of the fascia the wallet saved
    let fascia = read_fascia(Path::new(&details.fascia_path)).unwrap();
    let fascia_json = serde_json::to_value(&fascia).unwrap();
    let inspect_tampered = |wallet: &Wallet, tampered_json: Value, entropy: Option<u64>| {
        let tampered_fascia: Fascia = serde_json::from_value(tampered_json).unwrap();
        let tampered_file = tempfile::NamedTempFile::with_prefix("inspect_fascia::").unwrap();
        write_fascia(tampered_file.path(), &tampered_fascia).unwrap();
        wallet.inspect_fascia(
            res.psbt.clone(),
            tampered_file.path().to_string_lossy().to_string(),
            entropy,
            MAX_FASCIA_SIZE,
            MAX_FASCIA_BUNDLES,
        )
    };

    // a transition not committed by its bundle: the bundle commitment still matches the PSBT one
    let mut tampered_json = fascia_json.clone();
    let transition = tampered_json["bundles"]
        .as_object_mut()
        .unwrap()
        .values_mut()
        .next()
        .unwrap()["knownTransitions"][0]["transition"]
        .as_object_mut()
        .unwrap();
    let nonce = transition["nonce"].as_u64().unwrap();
    transition.insert(s!("nonce"), nonce.wrapping_add(1).into());
    let result = inspect_tampered(&party.wallet, tampered_json, Some(details.entropy));
    assert_matches!(result, Err(Error::RgbInspection { details: d }) if d.contains("is not committed"));

    // a bundle filed under the contract of another asset: nothing commits to the contract, so the
    // PSBT still commits to the bundle, which carries a transition of the sent asset
    let mut tampered_json = fascia_json.clone();
    let bundles = tampered_json["bundles"].as_object_mut().unwrap();
    assert_eq!(bundles.keys().collect::<Vec<_>>(), vec![&asset.asset_id]);
    let bundle = bundles.values().next().unwrap().clone();
    *bundles = serde_json::Map::from_iter([(asset_2.asset_id.clone(), bundle)]);
    let result = inspect_tampered(&party.wallet, tampered_json, Some(details.entropy));
    assert_matches!(result, Err(Error::RgbInspection { details: d })
        if d.contains(&format!("is of contract {}", asset.asset_id)));

    // a bundle listing the same transition twice: the bundle ID only commits to the input map, so
    // it's unchanged and the PSBT still commits to the bundle
    let mut tampered_json = fascia_json.clone();
    let known_transitions = tampered_json["bundles"]
        .as_object_mut()
        .unwrap()
        .values_mut()
        .next()
        .unwrap()["knownTransitions"]
        .as_array_mut()
        .unwrap();
    known_transitions.push(known_transitions[0].clone());
    let result = inspect_tampered(&party.wallet, tampered_json, Some(details.entropy));
    assert_matches!(result, Err(Error::RgbInspection { details: d }) if d.contains("is listed twice"));

    // a fascia file larger than the given maximum, with or without a wallet, while one as large is
    // inspected
    let fascia_size = fs::metadata(&details.fascia_path).unwrap().len();
    let result = party.wallet.inspect_fascia(
        res.psbt.clone(),
        details.fascia_path.clone(),
        Some(details.entropy),
        fascia_size - 1,
        MAX_FASCIA_BUNDLES,
    );
    assert_matches!(result, Err(Error::FileTooLarge { file_path, max_size })
        if file_path == details.fascia_path && max_size == fascia_size - 1);
    let result = inspect_fascia(
        res.psbt.clone(),
        details.fascia_path.clone(),
        Some(details.entropy),
        fascia_size - 1,
        MAX_FASCIA_BUNDLES,
        BitcoinNetwork::Regtest,
        None,
    );
    assert_matches!(result, Err(Error::FileTooLarge { file_path, max_size })
        if file_path == details.fascia_path && max_size == fascia_size - 1);
    party
        .wallet
        .inspect_fascia(
            res.psbt.clone(),
            details.fascia_path.clone(),
            Some(details.entropy),
            fascia_size,
            MAX_FASCIA_BUNDLES,
        )
        .unwrap();

    // a fascia file with data after the fascia
    let trailing_file = tempfile::NamedTempFile::with_prefix("inspect_fascia::").unwrap();
    let mut trailing_bytes = fs::read(&details.fascia_path).unwrap();
    trailing_bytes.push(0);
    fs::write(trailing_file.path(), trailing_bytes).unwrap();
    let trailing_path = trailing_file.path().to_string_lossy().to_string();
    let result = inspect_fascia(
        res.psbt.clone(),
        trailing_path.clone(),
        Some(details.entropy),
        MAX_FASCIA_SIZE,
        MAX_FASCIA_BUNDLES,
        BitcoinNetwork::Regtest,
        None,
    );
    assert_matches!(result, Err(Error::InvalidFilePath { file_path }) if file_path == trailing_path);

    // a fascia with more bundles than the given maximum, with or without a wallet, while one with
    // as many is inspected
    let result = party.wallet.inspect_fascia(
        res.psbt.clone(),
        details.fascia_path.clone(),
        Some(details.entropy),
        MAX_FASCIA_SIZE,
        0,
    );
    assert_matches!(result, Err(Error::RgbInspection { details: d })
        if d == "fascia bundle count 1 exceeds the maximum of 0");
    let result = inspect_fascia(
        res.psbt.clone(),
        details.fascia_path.clone(),
        Some(details.entropy),
        MAX_FASCIA_SIZE,
        0,
        BitcoinNetwork::Regtest,
        None,
    );
    assert_matches!(result, Err(Error::RgbInspection { details: d })
        if d == "fascia bundle count 1 exceeds the maximum of 0");
    party
        .wallet
        .inspect_fascia(
            res.psbt.clone(),
            details.fascia_path.clone(),
            Some(details.entropy),
            MAX_FASCIA_SIZE,
            1,
        )
        .unwrap();

    // a fascia whose MPC commitment doesn't carry the entropy it was built with can only be
    // inspected by giving the entropy
    let mut tampered_json = fascia_json;
    tampered_json["sealWitness"]["mpcMerkleBlock"]["entropy"] = Value::Null;
    let result = inspect_tampered(&party.wallet, tampered_json.clone(), None);
    assert_matches!(result, Err(Error::RgbInspection { details: d })
        if d.contains("doesn't carry the entropy"));
    inspect_tampered(&party.wallet, tampered_json.clone(), Some(details.entropy)).unwrap();

    // with no entropy to check the given one against, a wrong one is only caught by the
    // commitment it gives
    let result = inspect_tampered(
        &party.wallet,
        tampered_json,
        Some(details.entropy.wrapping_add(1)),
    );
    assert_matches!(result, Err(Error::RgbInspection { details: d }) if d.contains("doesn't commit to"));
}

/// A PSBT with a P2TR output before the OP_RETURN one is refused, also without a wallet: consensus
/// only considers the first OP_RETURN or P2TR output, so it ignores the opret commitment the
/// fascia proof verifies.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn fail_ignored_commitment() {
    initialize();

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let asset = party.issue_asset_nia(None);
    let receive_data = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(AMOUNT_SMALL),
            recipient_id: receive_data.recipient_id.clone(),
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
        }],
    )]);
    let res = party.send_begin_result(&recipient_map).unwrap();
    let details = res.details;
    party
        .wallet
        .inspect_fascia(
            res.psbt.clone(),
            details.fascia_path.clone(),
            Some(details.entropy),
            MAX_FASCIA_SIZE,
            MAX_FASCIA_BUNDLES,
        )
        .unwrap();

    // inspect, with and without a wallet, the PSBT with a P2TR output added at the given index,
    // along with the fascia of the resulting transaction, whose OP_RETURN output still carries
    // the commitment
    let p2tr_script = BdkAddress::from_str(&rcv_party.get_address())
        .unwrap()
        .assume_checked()
        .script_pubkey();
    assert!(p2tr_script.is_p2tr());
    let inspect_with_p2tr_at = |index: usize| {
        let mut psbt = Psbt::from_str(&res.psbt).unwrap();
        psbt.unsigned_tx.output.insert(
            index,
            TxOut {
                value: BdkAmount::from_sat(1000),
                script_pubkey: p2tr_script.clone(),
            },
        );
        psbt.outputs.insert(index, Default::default());
        let mut fascia = read_fascia(Path::new(&details.fascia_path)).unwrap();
        fascia.update_witness_tx(psbt.unsigned_tx.clone());
        let fascia_file = tempfile::NamedTempFile::with_prefix("inspect_fascia::").unwrap();
        write_fascia(fascia_file.path(), &fascia).unwrap();
        let fascia_path = fascia_file.path().to_string_lossy().to_string();
        let txid = psbt.unsigned_tx.compute_txid().to_string();
        let with_wallet = party.wallet.inspect_fascia(
            psbt.to_string(),
            fascia_path.clone(),
            Some(details.entropy),
            MAX_FASCIA_SIZE,
            MAX_FASCIA_BUNDLES,
        );
        let without_wallet = inspect_fascia(
            psbt.to_string(),
            fascia_path,
            Some(details.entropy),
            MAX_FASCIA_SIZE,
            MAX_FASCIA_BUNDLES,
            BitcoinNetwork::Regtest,
            None,
        );
        (txid, with_wallet, without_wallet)
    };
    let outputs = Psbt::from_str(&res.psbt).unwrap().unsigned_tx.output;
    let opret_vout = outputs
        .iter()
        .position(|o| o.script_pubkey.is_op_return())
        .unwrap();

    // after the OP_RETURN output (last, so that no seal moves), the P2TR one leaves the commitment
    // in place
    let (_, with_wallet, without_wallet) = inspect_with_p2tr_at(outputs.len());
    with_wallet.unwrap();
    without_wallet.unwrap();

    // before it, the P2TR output is the one consensus takes the commitment from, so the opret
    // proof doesn't verify
    let (txid, with_wallet, without_wallet) = inspect_with_p2tr_at(opret_vout);
    for result in [with_wallet, without_wallet] {
        assert_matches!(result, Err(Error::RgbInspection { details: d })
            if d.starts_with(&format!("witness {txid} doesn't commit to "))
                && d.contains("can only host a tapret1st commitment"));
    }
}

/// An input spending another transition of the same bundle is resolved by the bundle itself, so
/// concealing the seal it's assigned to, which changes no commitment, makes the inspection fail,
/// also without a wallet.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn fail_concealed_bundle_input() {
    initialize();

    let mut party = get_funded_party!();

    // a burn, which only an inflatable or bridged asset supports, can't return change, so its
    // inputs are first split by another transition of the same bundle, whose output it spends
    let asset = party.issue_asset_ifa(None, None, None);
    party.create_utxos_default();
    let res = party
        .burn_begin_result(&asset.asset_id, AMOUNT_SMALL, None)
        .unwrap();
    let details = res.details;
    party
        .wallet
        .inspect_fascia(
            res.psbt.clone(),
            details.fascia_path.clone(),
            Some(details.entropy),
            MAX_FASCIA_SIZE,
            MAX_FASCIA_BUNDLES,
        )
        .unwrap();

    // the split transition, the one whose output the burn spends
    let fascia = read_fascia(Path::new(&details.fascia_path)).unwrap();
    let bundle = fascia.bundles().values().next().unwrap();
    assert_eq!(bundle.known_transitions.len(), 2);
    let spent_opids: Vec<OpId> = bundle
        .known_transitions
        .iter()
        .flat_map(|kt| kt.transition.inputs().iter().map(|i| i.op))
        .collect();
    let split = bundle
        .known_transitions
        .iter()
        .find(|kt| spent_opids.contains(&kt.opid))
        .unwrap();

    // conceal the seals of the split: the operation ID commits to the concealed seals, so the
    // bundle ID, and the commitment the PSBT carries, are unchanged
    let mut fascia_json = serde_json::to_value(&fascia).unwrap();
    let known_transitions = fascia_json["bundles"]
        .as_object_mut()
        .unwrap()
        .values_mut()
        .next()
        .unwrap()["knownTransitions"]
        .as_array_mut()
        .unwrap();
    let split_json = known_transitions
        .iter_mut()
        .find(|kt| kt["opid"] == serde_json::to_value(split.opid).unwrap())
        .unwrap();
    let assignments_json = split_json["transition"]["assignments"]
        .as_object_mut()
        .unwrap();
    for (ass_type, assignment_json) in assignments_json.iter_mut() {
        let ass_type = AssignmentType::with(ass_type.parse().unwrap());
        let assignment = split.transition.assignments.get(&ass_type).unwrap();
        *assignment_json = serde_json::to_value(assignment.conceal()).unwrap();
    }
    let tampered_fascia: Fascia = serde_json::from_value(fascia_json).unwrap();
    let tampered_file = tempfile::NamedTempFile::with_prefix("inspect_fascia::").unwrap();
    write_fascia(tampered_file.path(), &tampered_fascia).unwrap();
    let tampered_path = tampered_file.path().to_string_lossy().to_string();

    // the allocation the burn spends can no longer be resolved, with or without a wallet
    let result = party.wallet.inspect_fascia(
        res.psbt.clone(),
        tampered_path.clone(),
        Some(details.entropy),
        MAX_FASCIA_SIZE,
        MAX_FASCIA_BUNDLES,
    );
    assert_matches!(result, Err(Error::RgbInspection { details: d }) if d.contains("isn't assigned by the bundle"));
    let result = inspect_fascia(
        res.psbt,
        tampered_path,
        Some(details.entropy),
        MAX_FASCIA_SIZE,
        MAX_FASCIA_BUNDLES,
        BitcoinNetwork::Regtest,
        None,
    );
    assert_matches!(result, Err(Error::RgbInspection { details: d }) if d.contains("isn't assigned by the bundle"));
}

/// A fascia has to disclose every transition its bundles commit to, so dropping one, which changes
/// no commitment, makes the inspection fail, also without a wallet and whichever the dropped one
/// is: a burn without its burn transition would otherwise be shown as its split alone, which only
/// moves the burnt allocation to an outpoint of the wallet.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn fail_undisclosed_transition() {
    initialize();

    let mut party = get_funded_party!();

    // a burn, whose bundle has two transitions: the split and the burn spending its output
    let asset = party.issue_asset_ifa(None, None, None);
    party.create_utxos_default();
    let res = party
        .burn_begin_result(&asset.asset_id, AMOUNT_SMALL, None)
        .unwrap();
    let details = res.details;
    party
        .wallet
        .inspect_fascia(
            res.psbt.clone(),
            details.fascia_path.clone(),
            Some(details.entropy),
            MAX_FASCIA_SIZE,
            MAX_FASCIA_BUNDLES,
        )
        .unwrap();

    let fascia = read_fascia(Path::new(&details.fascia_path)).unwrap();
    let bundle = fascia.bundles().values().next().unwrap();
    assert_eq!(bundle.known_transitions.len(), 2);
    let burn_count = bundle
        .known_transitions
        .iter()
        .filter(|kt| kt.transition.transition_type == TS_BURN)
        .count();
    assert_eq!(burn_count, 1);

    for dropped in bundle.known_transitions.iter() {
        // drop the transition from the ones the fascia discloses: the bundle ID only commits to
        // the input map, so it, and the commitment the PSBT carries, are unchanged
        let mut fascia_json = serde_json::to_value(&fascia).unwrap();
        let known_transitions = fascia_json["bundles"]
            .as_object_mut()
            .unwrap()
            .values_mut()
            .next()
            .unwrap()["knownTransitions"]
            .as_array_mut()
            .unwrap();
        known_transitions.retain(|kt| kt["opid"] != serde_json::to_value(dropped.opid).unwrap());
        assert_eq!(known_transitions.len(), 1);
        let tampered_fascia: Fascia = serde_json::from_value(fascia_json).unwrap();
        let tampered_file = tempfile::NamedTempFile::with_prefix("inspect_fascia::").unwrap();
        write_fascia(tampered_file.path(), &tampered_fascia).unwrap();
        let tampered_path = tampered_file.path().to_string_lossy().to_string();

        // the input map still commits the inputs of the dropped transition to it, which is what
        // is reported, with or without a wallet, whether it's the split or the burn. The reported
        // input is the first of the dropped transition: only its entries are undisclosed and the
        // input map is sorted by opout, as the inputs of a transition are
        let undisclosed = format!(
            "input {}, committed to transition {}, is not spent by a disclosed transition",
            dropped.transition.inputs().iter().next().unwrap(),
            dropped.opid
        );
        let result = party.wallet.inspect_fascia(
            res.psbt.clone(),
            tampered_path.clone(),
            Some(details.entropy),
            MAX_FASCIA_SIZE,
            MAX_FASCIA_BUNDLES,
        );
        assert_matches!(result, Err(Error::RgbInspection { details: d }) if d.contains(&undisclosed));
        let result = inspect_fascia(
            res.psbt.clone(),
            tampered_path,
            Some(details.entropy),
            MAX_FASCIA_SIZE,
            MAX_FASCIA_BUNDLES,
            BitcoinNetwork::Regtest,
            None,
        );
        assert_matches!(result, Err(Error::RgbInspection { details: d }) if d.contains(&undisclosed));
    }
}

/// A fascia can be inspected without a wallet: the inspection reports the same operations as the
/// wallet one, minus what only a wallet knows (the allocations the transitions spend and which
/// outputs are its own).
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn without_wallet() {
    initialize();

    let amount_blind: u64 = 66;
    let amount_witness: u64 = 77;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // send to a blinded and a witness recipient
    let asset = party.issue_asset_nia(None);
    let receive_data_blind = rcv_party.blind_receive();
    let receive_data_witness = rcv_party.witness_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![
            blind_recipient(&receive_data_blind, Assignment::Fungible(amount_blind)),
            witness_recipient(
                &receive_data_witness,
                Assignment::Fungible(amount_witness),
                1000,
            ),
        ],
    )]);
    let res = party.send_begin_result(&recipient_map).unwrap();
    let details = res.details;

    // the wallet-less inspection reports the same commitment and operations as the wallet one
    let wallet_inspection = party
        .wallet
        .inspect_fascia(
            res.psbt.clone(),
            details.fascia_path.clone(),
            Some(details.entropy),
            MAX_FASCIA_SIZE,
            MAX_FASCIA_BUNDLES,
        )
        .unwrap();
    let inspection = inspect_fascia(
        res.psbt.clone(),
        details.fascia_path.clone(),
        Some(details.entropy),
        MAX_FASCIA_SIZE,
        MAX_FASCIA_BUNDLES,
        BitcoinNetwork::Regtest,
        None,
    )
    .unwrap();
    // the fascia carries the entropy its MPC commitment was built with, so giving it is optional
    let inspection_no_entropy = inspect_fascia(
        res.psbt.clone(),
        details.fascia_path.clone(),
        None,
        MAX_FASCIA_SIZE,
        MAX_FASCIA_BUNDLES,
        BitcoinNetwork::Regtest,
        None,
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(&inspection_no_entropy).unwrap(),
        serde_json::to_value(&inspection).unwrap()
    );
    // without the schema of the asset its transitions aren't checked against any, which the
    // operation reports, while the wallet always checks them against the one of the asset
    assert_eq!(inspection.operations[0].checked_schema, None);
    assert!(inspection.has_unchecked_operations());
    assert_eq!(
        wallet_inspection.operations[0].checked_schema,
        Some(AssetSchema::Nia)
    );
    assert!(!wallet_inspection.has_unchecked_operations());
    // given the schema of the asset, the structure of its transitions is checked against it,
    // which the transfer the wallet built passes: the schemas of other assets are ignored
    let mut inspection_checked = inspection.clone();
    inspection_checked.operations[0].checked_schema = Some(AssetSchema::Nia);
    assert!(!inspection_checked.has_unchecked_operations());
    let inspect_with_schemas = |asset_schemas: HashMap<String, AssetSchema>| {
        inspect_fascia(
            res.psbt.clone(),
            details.fascia_path.clone(),
            Some(details.entropy),
            MAX_FASCIA_SIZE,
            MAX_FASCIA_BUNDLES,
            BitcoinNetwork::Regtest,
            Some(asset_schemas),
        )
    };
    let other_asset_id = ContractId::from_byte_array([1; 32]).to_string();
    let inspection_with_schemas = inspect_with_schemas(HashMap::from([
        (asset.asset_id.clone(), AssetSchema::Nia),
        (other_asset_id.clone(), AssetSchema::Uda),
    ]))
    .unwrap();
    assert_eq!(inspection_with_schemas, inspection_checked);
    // an asset ID names its asset in any of its forms
    let asset_id_no_prefix = asset.asset_id.strip_prefix("rgb:").unwrap().to_string();
    let inspection_with_schemas =
        inspect_with_schemas(HashMap::from([(asset_id_no_prefix, AssetSchema::Nia)])).unwrap();
    assert_eq!(inspection_with_schemas, inspection_checked);
    // an ID that isn't an asset ID is refused, instead of being ignored
    let result = inspect_with_schemas(HashMap::from([
        (asset.asset_id.clone(), AssetSchema::Nia),
        (s!("not an asset ID"), AssetSchema::Uda),
    ]));
    assert_matches!(
        result,
        Err(Error::InvalidContractId { contract_id }) if contract_id == "not an asset ID"
    );
    // the schema of an asset of the fascia doesn't have to be given: its transitions are then
    // reported as not checked, as without any schema
    for asset_schemas in [
        HashMap::new(),
        HashMap::from([(other_asset_id.clone(), AssetSchema::Nia)]),
    ] {
        let inspection_unchecked = inspect_with_schemas(asset_schemas).unwrap();
        assert_eq!(inspection_unchecked, inspection);
    }
    assert_eq!(inspection.txid, wallet_inspection.txid);
    assert_eq!(inspection.close_method, wallet_inspection.close_method);
    assert_eq!(inspection.commitment_hex, wallet_inspection.commitment_hex);
    assert_eq!(inspection.operations.len(), 1);
    let operation = &inspection.operations[0];
    let wallet_operation = &wallet_inspection.operations[0];
    assert_eq!(operation.asset_id, asset.asset_id);
    assert_eq!(
        operation.committed_transition_count,
        wallet_operation.committed_transition_count
    );
    assert_eq!(
        operation.committed_input_count,
        wallet_operation.committed_input_count
    );
    assert_eq!(operation.transitions.len(), 1);
    let transition = &operation.transitions[0];
    let wallet_transition = &wallet_operation.transitions[0];
    assert_eq!(transition.r#type, TypeOfTransition::Transfer);
    assert_eq!(transition.opid, wallet_transition.opid);
    assert_eq!(transition.globals, wallet_transition.globals);
    assert_eq!(transition.metadata, wallet_transition.metadata);

    // the inputs report the opouts the bundle commits to, but not the allocations they spend
    assert!(!transition.inputs.is_empty());
    let opouts: Vec<_> = transition.inputs.iter().map(|i| &i.opout).collect();
    let wallet_opouts: Vec<_> = wallet_transition.inputs.iter().map(|i| &i.opout).collect();
    assert_eq!(opouts, wallet_opouts);
    assert!(
        transition
            .inputs
            .iter()
            .all(|i| i.vin.is_none() && i.assignment.is_none())
    );
    assert!(
        wallet_transition
            .inputs
            .iter()
            .all(|i| i.vin.is_some() && i.assignment.is_some())
    );

    // the outputs are the same ones, without telling which are the sender's
    let outputs = |transition: &RgbTransitionInfo| -> Vec<_> {
        transition
            .outputs
            .iter()
            .map(|o| {
                (
                    o.txid.clone(),
                    o.vout,
                    o.blinding,
                    o.assignment.clone(),
                    o.is_concealed,
                    o.recipient_id.clone(),
                    o.is_terminal,
                )
            })
            .collect()
    };
    assert_eq!(transition.outputs.len(), 3);
    assert!(transition.outputs.iter().all(|o| o.is_ours.is_none()));
    assert!(
        wallet_transition
            .outputs
            .iter()
            .all(|o| o.is_ours.is_some())
    );
    assert_eq!(outputs(transition), outputs(wallet_transition));

    // the blinded receive is reported by its recipient ID, built for the given network
    let concealed: Vec<_> = transition
        .outputs
        .iter()
        .filter(|o| o.is_concealed)
        .collect();
    assert_eq!(concealed.len(), 1);
    assert_eq!(
        concealed[0].recipient_id.as_deref(),
        Some(receive_data_blind.recipient_id.as_str())
    );
    assert_eq!(concealed[0].assignment, Assignment::Fungible(amount_blind));
    let testnet_inspection = inspect_fascia(
        res.psbt.clone(),
        details.fascia_path.clone(),
        Some(details.entropy),
        MAX_FASCIA_SIZE,
        MAX_FASCIA_BUNDLES,
        BitcoinNetwork::Testnet,
        None,
    )
    .unwrap();
    let testnet_recipient_ids: Vec<_> = testnet_inspection.operations[0].transitions[0]
        .outputs
        .iter()
        .filter_map(|o| o.recipient_id.clone())
        .collect();
    assert_eq!(testnet_recipient_ids.len(), 1);
    assert_ne!(
        testnet_recipient_ids[0],
        receive_data_blind.recipient_id.clone()
    );

    // a given entropy has to be the one the fascia carries
    let result = inspect_fascia(
        res.psbt.clone(),
        details.fascia_path.clone(),
        Some(details.entropy.wrapping_add(1)),
        MAX_FASCIA_SIZE,
        MAX_FASCIA_BUNDLES,
        BitcoinNetwork::Regtest,
        None,
    );
    assert_matches!(result, Err(Error::RgbInspection { details: d })
        if d.contains(&format!("built with entropy {}, not the given", details.entropy)));

    // the PSBT has to be the one of the fascia witness transaction
    let mut other_psbt = Psbt::from_str(&res.psbt).unwrap();
    let lock_time = other_psbt.unsigned_tx.lock_time.to_consensus_u32();
    other_psbt.unsigned_tx.lock_time = LockTime::from_consensus(lock_time.wrapping_add(1));
    let other_psbt = other_psbt.to_string();
    let result = inspect_fascia(
        other_psbt.clone(),
        details.fascia_path.clone(),
        Some(details.entropy),
        MAX_FASCIA_SIZE,
        MAX_FASCIA_BUNDLES,
        BitcoinNetwork::Regtest,
        None,
    );
    assert_matches!(result, Err(Error::RgbInspection { details: d }) if d.contains("does not match PSBT TXID"));
    let result = party.wallet.inspect_fascia(
        other_psbt,
        details.fascia_path.clone(),
        Some(details.entropy),
        MAX_FASCIA_SIZE,
        MAX_FASCIA_BUNDLES,
    );
    assert_matches!(result, Err(Error::RgbInspection { details: d }) if d.contains("does not match PSBT TXID"));

    // the PSBT and the fascia file have to be valid
    let result = inspect_fascia(
        s!("invalid"),
        details.fascia_path.clone(),
        Some(details.entropy),
        MAX_FASCIA_SIZE,
        MAX_FASCIA_BUNDLES,
        BitcoinNetwork::Regtest,
        None,
    );
    assert_matches!(result, Err(Error::InvalidPsbt { details: _ }));
    let result = inspect_fascia(
        res.psbt,
        s!("inexistent"),
        Some(details.entropy),
        MAX_FASCIA_SIZE,
        MAX_FASCIA_BUNDLES,
        BitcoinNetwork::Regtest,
        None,
    );
    assert_matches!(result, Err(Error::InvalidFilePath { file_path: f }) if f == "inexistent");
}

/// The transfers the wallet builds follow the rules of the schema of their asset, whichever it is:
/// the wallet inspection, which also runs its validation scripts on the allocations they spend,
/// and the wallet-less one given the schema both inspect them (the transfer of a BFA asset, which
/// has to be minted first, is inspected by the mint tests).
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn schema_rules() {
    initialize();

    for (asset_schema, assignment) in [
        (AssetSchema::Nia, Assignment::Fungible(AMOUNT_SMALL)),
        (AssetSchema::Uda, Assignment::NonFungible),
        (AssetSchema::Cfa, Assignment::Fungible(AMOUNT_SMALL)),
        (AssetSchema::Ifa, Assignment::Fungible(AMOUNT_SMALL)),
    ] {
        println!("schema {asset_schema}");
        let mut party = get_funded_party!();
        let mut rcv_party = get_funded_party!();

        let asset_id = party.issue_asset_of_schema(asset_schema);
        let receive_data = rcv_party.blind_receive();
        let recipient_map = blind_recipient_map(&asset_id, &receive_data, assignment.clone());
        let res = party.send_begin_result(&recipient_map).unwrap();
        let transitions = inspect_schema_rules_transitions(
            &party,
            &res.psbt,
            &res.details.fascia_path,
            res.details.entropy,
            &asset_id,
            asset_schema,
        );
        assert_eq!(transitions.len(), 1);
        assert_eq!(transitions[0].r#type, TypeOfTransition::Transfer);
        // both inspections report what the recipient is assigned
        assert!(
            transitions[0]
                .outputs
                .iter()
                .any(|o| o.assignment == assignment)
        );
    }
}

/// The transitions only the IFA schema defines follow its rules too: an inflation, whose script
/// reads the inflation rights it spends and the supply it issues, a burn, a link and the transfers
/// of the inflation and of the link rights.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn schema_rules_ifa() {
    initialize();

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // an asset with inflation rights and the link right, and the contract replacing it
    let asset = party
        .wallet
        .issue_asset_ifa(
            TICKER.to_string(),
            NAME.to_string(),
            PRECISION,
            vec![AMOUNT],
            vec![AMOUNT_INFLATION],
            None,
            true,
            None,
            false,
        )
        .unwrap();
    let replacement = issue_asset_ifa_link(&mut party, Some(asset.asset_id.clone()), None);
    party.create_utxos_default();
    let asset_id = &asset.asset_id;

    // an inflation
    let res = party
        .inflate_begin_result(asset_id, &[AMOUNT_SMALL])
        .unwrap();
    let transition_types = inspect_schema_rules(
        &party,
        &res.psbt,
        &res.details.fascia_path,
        res.details.entropy,
        asset_id,
        AssetSchema::Ifa,
    );
    assert_eq!(transition_types, vec![TypeOfTransition::Inflate]);

    // a burn, whose bundle holds the transfer splitting its inputs and the burn itself
    let res = party
        .burn_begin_result(asset_id, AMOUNT_SMALL, None)
        .unwrap();
    let transition_types = inspect_schema_rules(
        &party,
        &res.psbt,
        &res.details.fascia_path,
        res.details.entropy,
        asset_id,
        AssetSchema::Ifa,
    );
    assert_eq!(
        transition_types,
        vec![TypeOfTransition::Transfer, TypeOfTransition::Burn]
    );

    // a link
    let res = party
        .wallet
        .link_begin(
            party.online,
            asset_id.clone(),
            replacement.asset_id.clone(),
            FEE_RATE,
            MIN_CONFIRMATIONS,
            false,
            true,
        )
        .unwrap();
    let transition_types = inspect_schema_rules(
        &party,
        &res.psbt,
        &res.details.fascia_path,
        res.details.entropy,
        asset_id,
        AssetSchema::Ifa,
    );
    assert_eq!(transition_types, vec![TypeOfTransition::Link]);

    // a send of assets, of inflation rights and of the link right, each moved by a transfer of its
    // own
    let recipient_map = HashMap::from([(
        asset_id.clone(),
        vec![
            blind_recipient(
                &rcv_party.blind_receive(),
                Assignment::Fungible(AMOUNT_SMALL),
            ),
            blind_recipient(
                &rcv_party.blind_receive(),
                Assignment::InflationRight(AMOUNT_SMALL),
            ),
            blind_recipient(&rcv_party.blind_receive(), Assignment::LinkRight),
        ],
    )]);
    let res = party.send_begin_result(&recipient_map).unwrap();
    let transition_types = inspect_schema_rules(
        &party,
        &res.psbt,
        &res.details.fascia_path,
        res.details.entropy,
        asset_id,
        AssetSchema::Ifa,
    );
    assert_eq!(
        transition_types,
        vec![
            TypeOfTransition::Transfer,
            TypeOfTransition::TransferInflation,
            TypeOfTransition::TransferLink,
        ]
    );
}

/// Given the schema of the asset, the wallet-less inspection checks the structure of its
/// transitions against it: a burn, which the IFA schema defines, doesn't follow the NIA one.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn without_wallet_schema_structure() {
    initialize();

    let mut party = get_funded_party!();

    // a burn, whose bundle holds the transfer splitting its inputs and the burn itself
    let asset = party.issue_asset_ifa(None, None, None);
    party.create_utxos_default();
    let res = party
        .burn_begin_result(&asset.asset_id, AMOUNT_SMALL, None)
        .unwrap();
    let details = res.details;
    let inspect = |asset_schema: Option<AssetSchema>| {
        inspect_fascia(
            res.psbt.clone(),
            details.fascia_path.clone(),
            Some(details.entropy),
            MAX_FASCIA_SIZE,
            MAX_FASCIA_BUNDLES,
            BitcoinNetwork::Regtest,
            asset_schema.map(|schema| HashMap::from([(asset.asset_id.clone(), schema)])),
        )
    };

    // the burn follows the schema of its asset, so the inspection reports the same with it
    let inspection = inspect(None).unwrap();
    let transition_types: Vec<_> = inspection.operations[0]
        .transitions
        .iter()
        .map(|t| t.r#type)
        .collect();
    assert_eq!(transition_types.len(), 2);
    assert!(transition_types.contains(&TypeOfTransition::Transfer));
    assert!(transition_types.contains(&TypeOfTransition::Burn));
    let inspection_with_schema = inspect(Some(AssetSchema::Ifa)).unwrap();
    let mut inspection_checked = inspection.clone();
    inspection_checked.operations[0].checked_schema = Some(AssetSchema::Ifa);
    assert_eq!(inspection_with_schema, inspection_checked);

    // the NIA schema defines the transfer but not the burn: without the schema nothing tells
    let result = inspect(Some(AssetSchema::Nia));
    assert_matches!(result, Err(Error::RgbInspection { details: d })
        if d.contains("doesn't follow the NonInflatableAsset schema"));
}

/// The wallet-less inspection of an operation moving more than one asset doesn't need the schemas
/// of all of them: each operation reports the schema its transitions were checked against, if
/// any, and the ones of the assets whose schema is given are checked as when all of them are.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn without_wallet_partial_schemas() {
    initialize();

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // a send of a NIA asset and of the inflation rights of an IFA one, which the NIA schema
    // doesn't define
    let asset_nia = party.issue_asset_nia(None);
    let asset_ifa = party.issue_asset_ifa(None, None, None);
    let recipient_map = HashMap::from([
        (
            asset_nia.asset_id.clone(),
            vec![blind_recipient(
                &rcv_party.blind_receive(),
                Assignment::Fungible(AMOUNT_SMALL),
            )],
        ),
        (
            asset_ifa.asset_id.clone(),
            vec![blind_recipient(
                &rcv_party.blind_receive(),
                Assignment::InflationRight(AMOUNT_SMALL),
            )],
        ),
    ]);
    let res = party.send_begin_result(&recipient_map).unwrap();
    let details = res.details;
    let inspect = |asset_schemas: Option<&[(&str, AssetSchema)]>| {
        inspect_fascia(
            res.psbt.clone(),
            details.fascia_path.clone(),
            Some(details.entropy),
            MAX_FASCIA_SIZE,
            MAX_FASCIA_BUNDLES,
            BitcoinNetwork::Regtest,
            asset_schemas.map(|asset_schemas| {
                asset_schemas
                    .iter()
                    .map(|(asset_id, schema)| (asset_id.to_string(), *schema))
                    .collect()
            }),
        )
    };
    // the schema each asset was checked against
    let checked_schemas = |inspection: &RgbInspection| {
        let checked_schema = |asset_id: &str| {
            let mut operations = inspection
                .operations
                .iter()
                .filter(|o| o.asset_id == asset_id);
            let operation = operations.next().unwrap();
            assert!(operations.next().is_none());
            operation.checked_schema
        };
        assert_eq!(inspection.operations.len(), 2);
        (
            checked_schema(&asset_nia.asset_id),
            checked_schema(&asset_ifa.asset_id),
        )
    };
    let nia = (asset_nia.asset_id.as_str(), AssetSchema::Nia);
    let ifa = (asset_ifa.asset_id.as_str(), AssetSchema::Ifa);

    // no schema: nothing is checked
    let inspection = inspect(None).unwrap();
    assert_eq!(checked_schemas(&inspection), (None, None));
    assert!(inspection.has_unchecked_operations());

    // the schema of one of the assets: the other one is reported as not checked, and nothing
    // else changes in what is reported
    for (asset_schemas, expected) in [
        (vec![nia], (Some(AssetSchema::Nia), None)),
        (vec![ifa], (None, Some(AssetSchema::Ifa))),
    ] {
        let inspection_partial = inspect(Some(&asset_schemas)).unwrap();
        assert_eq!(checked_schemas(&inspection_partial), expected);
        assert!(inspection_partial.has_unchecked_operations());
        let mut inspection_unchecked = inspection_partial;
        for operation in &mut inspection_unchecked.operations {
            operation.checked_schema = None;
        }
        assert_eq!(inspection_unchecked, inspection);
    }

    // the schemas of both
    let inspection_all = inspect(Some(&[nia, ifa])).unwrap();
    assert_eq!(
        checked_schemas(&inspection_all),
        (Some(AssetSchema::Nia), Some(AssetSchema::Ifa))
    );
    assert!(!inspection_all.has_unchecked_operations());

    // an asset whose schema is given is read and checked by it, whether the ones of the others
    // are given or not: the NIA schema doesn't define the inflation rights the transfer assigns
    let ifa_as_nia = (asset_ifa.asset_id.as_str(), AssetSchema::Nia);
    for asset_schemas in [vec![ifa_as_nia], vec![nia, ifa_as_nia]] {
        let result = inspect(Some(&asset_schemas));
        assert_matches!(result, Err(Error::RgbInspection { details: d })
        if d.starts_with(&format!(
            "bundle for contract {}: unknown assignment type: ",
            asset_ifa.asset_id
        )));
    }

    // the wallet knows the schemas of its assets and checks them all
    let wallet_inspection = party
        .wallet
        .inspect_fascia(
            res.psbt.clone(),
            details.fascia_path.clone(),
            Some(details.entropy),
            MAX_FASCIA_SIZE,
            MAX_FASCIA_BUNDLES,
        )
        .unwrap();
    assert_eq!(
        checked_schemas(&wallet_inspection),
        (Some(AssetSchema::Nia), Some(AssetSchema::Ifa))
    );
    assert!(!wallet_inspection.has_unchecked_operations());
}

/// The wallet inspection runs the validation scripts of the schema of the asset on the
/// allocations the transitions spend, so a transfer assigning more than it spends is refused,
/// even if the PSBT commits to it. Without a wallet the spent allocations aren't known, so the
/// same transfer, whose structure follows the schema, is inspected.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn fail_schema_script() {
    initialize();

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let asset = party.issue_asset_nia(None);
    let receive_data = rcv_party.blind_receive();
    let recipient_map = blind_recipient_map(
        &asset.asset_id,
        &receive_data,
        Assignment::Fungible(AMOUNT_SMALL),
    );
    let res = party.send_begin_result(&recipient_map).unwrap();
    let details = res.details;
    let wallet_inspection = party
        .wallet
        .inspect_fascia(
            res.psbt.clone(),
            details.fascia_path.clone(),
            Some(details.entropy),
            MAX_FASCIA_SIZE,
            MAX_FASCIA_BUNDLES,
        )
        .unwrap();

    // the transfer the wallet built, changed to assign one more than it spends
    let fascia = read_fascia(Path::new(&details.fascia_path)).unwrap();
    assert_eq!(fascia.bundles().len(), 1);
    let (contract_id, bundle) = fascia.bundles().iter().next().unwrap();
    assert_eq!(bundle.known_transitions.len(), 1);
    let mut transition = bundle.known_transitions[0].transition.clone();
    let Some(TypedAssigns::Fungible(assigns)) = transition.assignments.get(&OS_ASSET) else {
        panic!("a NIA transfer assigns fungible state");
    };
    let mut assigns: Vec<_> = assigns.iter().cloned().collect();
    assigns[0].state = RevealedValue::from(assigns[0].state.as_u64() + 1);
    let assigns = TypedAssigns::Fungible(AssignVec::with(
        NonEmptyVec::try_from_iter(assigns).unwrap(),
    ));
    transition.assignments.insert(OS_ASSET, assigns).unwrap();

    // the bundle of the changed transfer, which spends the same inputs
    let opid = transition.id();
    let input_map: BTreeMap<_, _> = bundle
        .input_map
        .keys()
        .map(|opout| (*opout, opid))
        .collect();
    let bundle = TransitionBundle {
        input_map: Confined::from_checked(input_map),
        known_transitions: NonEmptyVec::with(KnownTransition::new(opid, transition)),
    };

    // commit to it as the wallet building the operation does: the PSBT carries the MPC
    // commitment of the bundle in its OP_RETURN output, the fascia the witness transaction and
    // the MPC proof
    let mut source = MultiSource::with_static_entropy(details.entropy);
    source.messages = MediumOrdMap::from_checked(BTreeMap::from([(
        ProtocolId::from(*contract_id),
        Message::from(bundle.bundle_id()),
    )]));
    let merkle_tree = MerkleTree::try_commit(&source).unwrap();
    let mut psbt = Psbt::from_str(&res.psbt).unwrap();
    let opret_output = psbt
        .unsigned_tx
        .output
        .iter_mut()
        .find(|o| o.script_pubkey.is_op_return())
        .unwrap();
    opret_output.script_pubkey = ScriptBuf::new_op_return(merkle_tree.commit_id().to_byte_array());
    let mut seal_witness = fascia.seal_witness().clone();
    seal_witness.tx = psbt.unsigned_tx.clone();
    seal_witness.mpc_merkle_block = MerkleBlock::from(&merkle_tree);
    let unbalanced_fascia = Fascia::new(
        seal_witness,
        Confined::from_checked(BTreeMap::from([(*contract_id, bundle)])),
    );
    let unbalanced_file = tempfile::NamedTempFile::with_prefix("inspect_fascia::").unwrap();
    write_fascia(unbalanced_file.path(), &unbalanced_fascia).unwrap();
    let unbalanced_path = unbalanced_file.path().to_string_lossy().to_string();
    let unbalanced_psbt = psbt.to_string();

    // without a wallet the transfer is inspected, also given the schema of the asset, as only
    // its structure can be checked: the PSBT commits to it and it reports one more in output
    let inspection = inspect_fascia(
        unbalanced_psbt.clone(),
        unbalanced_path.clone(),
        Some(details.entropy),
        MAX_FASCIA_SIZE,
        MAX_FASCIA_BUNDLES,
        BitcoinNetwork::Regtest,
        Some(HashMap::from([(asset.asset_id.clone(), AssetSchema::Nia)])),
    )
    .unwrap();
    let output_amount = |inspection: &RgbInspection| -> u64 {
        inspection.operations[0].transitions[0]
            .outputs
            .iter()
            .map(|o| match o.assignment {
                Assignment::Fungible(amount) => amount,
                _ => panic!("a NIA transfer assigns fungible state"),
            })
            .sum()
    };
    assert_eq!(
        output_amount(&inspection),
        output_amount(&wallet_inspection) + 1
    );

    // the wallet knows the allocations the transfer spends, so it refuses it
    let result = party.wallet.inspect_fascia(
        unbalanced_psbt,
        unbalanced_path,
        Some(details.entropy),
        MAX_FASCIA_SIZE,
        MAX_FASCIA_BUNDLES,
    );
    assert_matches!(result, Err(Error::RgbInspection { details: d })
        if d.contains("doesn't follow the NonInflatableAsset schema"));
}

/// A send of inflation rights moves them with a transition of their own, a transfer of inflation
/// rights, which the inspection reports.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn inflation_rights() {
    initialize();

    let amount = 100;

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let asset = party.issue_asset_ifa(None, None, None);
    let receive_data = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::InflationRight(amount),
            recipient_id: receive_data.recipient_id.clone(),
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
        }],
    )]);
    let res = party.send_begin_result(&recipient_map).unwrap();
    let inspection = party
        .wallet
        .inspect_fascia(
            res.psbt,
            res.details.fascia_path,
            Some(res.details.entropy),
            MAX_FASCIA_SIZE,
            MAX_FASCIA_BUNDLES,
        )
        .unwrap();
    assert_eq!(inspection.operations.len(), 1);
    let transitions = &inspection.operations[0].transitions;
    assert_eq!(transitions.len(), 1);
    let transition = &transitions[0];
    assert_eq!(transition.r#type, TypeOfTransition::TransferInflation);
    let inputs: Vec<_> = transition.inputs.iter().map(input_assignment).collect();
    assert_eq!(inputs, vec![&Assignment::InflationRight(AMOUNT_INFLATION)]);
    let mut outputs: Vec<_> = transition
        .outputs
        .iter()
        .map(|o| (o.assignment.clone(), o.is_ours))
        .collect();
    outputs.sort();
    assert_eq!(
        outputs,
        vec![
            (Assignment::InflationRight(amount), Some(false)),
            (
                Assignment::InflationRight(AMOUNT_INFLATION - amount),
                Some(true)
            ),
        ]
    );
}

/// A send of the link right moves it with a transition of its own, a transfer of link rights, which
/// the inspection reports.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn link_right() {
    initialize();

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let asset = issue_asset_ifa_link(&mut party, None, None);
    let receive_data = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::LinkRight,
            recipient_id: receive_data.recipient_id.clone(),
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
        }],
    )]);
    let res = party.send_begin_result(&recipient_map).unwrap();
    let inspection = party
        .wallet
        .inspect_fascia(
            res.psbt,
            res.details.fascia_path,
            Some(res.details.entropy),
            MAX_FASCIA_SIZE,
            MAX_FASCIA_BUNDLES,
        )
        .unwrap();
    assert_eq!(inspection.operations.len(), 1);
    let transitions = &inspection.operations[0].transitions;
    assert_eq!(transitions.len(), 1);
    let transition = &transitions[0];
    assert_eq!(transition.r#type, TypeOfTransition::TransferLink);
    let inputs: Vec<_> = transition.inputs.iter().map(input_assignment).collect();
    assert_eq!(inputs, vec![&Assignment::LinkRight]);
    let outputs: Vec<_> = transition
        .outputs
        .iter()
        .map(|o| (o.assignment.clone(), o.is_ours))
        .collect();
    assert_eq!(outputs, vec![(Assignment::LinkRight, Some(false))]);
}

/// An operation spending an output that holds allocations of several contracts has to move them
/// all, so a fascia with no bundle for one of them, which the PSBT commits to, is refused by the
/// wallet, which knows the allocations the spent outputs hold, as signing it would lose them.
/// Without a wallet they aren't known, so the same fascia is inspected.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn fail_omitted_contract() {
    initialize();

    // wallets
    let mut party = get_funded_noutxo_party!();
    let mut rcv_party = get_funded_party!();

    // issue 2 assets on the same UTXO
    party.create_utxos(true, Some(1), None, FEE_RATE, None);
    let asset_nia = party.issue_asset_nia(None);
    let asset_cfa = party.issue_asset_cfa(None, None);

    // send the NIA: the operation also moves the CFA, with an extra transition
    let receive_data = rcv_party.blind_receive();
    let recipient_map = blind_recipient_map(
        &asset_nia.asset_id,
        &receive_data,
        Assignment::Fungible(AMOUNT_SMALL),
    );
    let res = party.send_begin_result(&recipient_map).unwrap();
    let details = res.details;
    party
        .wallet
        .inspect_fascia(
            res.psbt.clone(),
            details.fascia_path.clone(),
            Some(details.entropy),
            MAX_FASCIA_SIZE,
            MAX_FASCIA_BUNDLES,
        )
        .unwrap();
    let fascia = read_fascia(Path::new(&details.fascia_path)).unwrap();
    assert_eq!(fascia.bundles().len(), 2);
    let nia_contract_id = ContractId::from_str(&asset_nia.asset_id).unwrap();
    let nia_bundle = fascia.bundles().get(&nia_contract_id).unwrap().clone();

    // commit to the NIA bundle only, as the wallet building the operation does
    let (omitting_psbt, omitting_file) = commit_to_bundles(
        &Psbt::from_str(&res.psbt).unwrap(),
        &fascia,
        details.entropy,
        BTreeMap::from([(nia_contract_id, nia_bundle)]),
    );
    let omitting_path = omitting_file.path().to_string_lossy().to_string();
    let omitting_psbt = omitting_psbt.to_string();

    // without a wallet the fascia is inspected, as the PSBT commits to it
    let inspection = inspect_fascia(
        omitting_psbt.clone(),
        omitting_path.clone(),
        Some(details.entropy),
        MAX_FASCIA_SIZE,
        MAX_FASCIA_BUNDLES,
        BitcoinNetwork::Regtest,
        None,
    )
    .unwrap();
    assert_eq!(inspection.operations.len(), 1);
    assert_eq!(inspection.operations[0].asset_id, asset_nia.asset_id);

    // the wallet knows the spent output also holds the CFA, so it refuses it
    let result = party.wallet.inspect_fascia(
        omitting_psbt,
        omitting_path,
        Some(details.entropy),
        MAX_FASCIA_SIZE,
        MAX_FASCIA_BUNDLES,
    );
    assert_matches!(result, Err(Error::RgbInspection { details: d })
        if d.contains("1 contract(s) the fascia has no bundle for")
            && d.contains(&asset_cfa.asset_id)
            && !d.contains(&asset_nia.asset_id));
}

/// A send prepared to test if the outputs of a fascia inspection are reported as the wallet's,
/// with an outpoint of the wallet in each of these states.
struct IsOursSend {
    /// The PSBT of the send
    psbt: Psbt,
    /// The fascia of the send
    fascia: Fascia,
    /// The entropy the PSBT commits to the fascia with
    entropy: u64,
    /// An outpoint of the wallet that is not spent and that the send doesn't spend
    unspent_outpoint: Outpoint,
    /// An outpoint of the wallet that the send spends
    input_outpoint: Outpoint,
    /// An outpoint of the wallet that an earlier send already spent
    spent_outpoint: Outpoint,
}

/// Issue a NIA asset with `party` and send part of it to `rcv_party` twice: the first send is
/// completed and spends the UTXO of the issuance, the second one is only started. The second one
/// is returned, it has one transition, with the change on an output of its own TX.
fn is_ours_send(party: &mut SinglesigParty, rcv_party: &mut SinglesigParty) -> IsOursSend {
    // the UTXO the asset is issued on, which the first send spends
    let asset = party.issue_asset_nia(None);
    let unspents = party.list_unspents(false);
    let spent_outpoint = unspents
        .iter()
        .find(|u| {
            u.rgb_allocations
                .iter()
                .any(|a| a.asset_id.as_ref() == Some(&asset.asset_id))
        })
        .unwrap()
        .utxo
        .outpoint
        .clone();
    let receive_data = rcv_party.blind_receive();
    let recipient_map = blind_recipient_map(
        &asset.asset_id,
        &receive_data,
        Assignment::Fungible(AMOUNT_SMALL),
    );
    party.send(recipient_map, FEE_RATE, None);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    mine(false);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    let unspents = party.list_unspents(false);
    assert!(!unspents.iter().any(|u| u.utxo.outpoint == spent_outpoint));

    // the second send, whose change is the wallet's
    let receive_data = rcv_party.blind_receive();
    let recipient_map = blind_recipient_map(
        &asset.asset_id,
        &receive_data,
        Assignment::Fungible(AMOUNT_SMALL),
    );
    let res = party.send_begin_result(&recipient_map).unwrap();
    let details = res.details;
    let inspection = party
        .wallet
        .inspect_fascia(
            res.psbt.clone(),
            details.fascia_path.clone(),
            Some(details.entropy),
            MAX_FASCIA_SIZE,
            MAX_FASCIA_BUNDLES,
        )
        .unwrap();
    let change_is_ours: Vec<_> = inspection.operations[0].transitions[0]
        .outputs
        .iter()
        .filter(|o| !o.is_concealed)
        .map(|o| o.is_ours)
        .collect();
    assert_eq!(change_is_ours, vec![Some(true)]);
    let psbt = Psbt::from_str(&res.psbt).unwrap();
    let psbt_inputs: Vec<Outpoint> = psbt
        .unsigned_tx
        .input
        .iter()
        .map(|i| Outpoint::from(i.previous_output))
        .collect();
    let fascia = read_fascia(Path::new(&details.fascia_path)).unwrap();
    assert_eq!(fascia.bundles().len(), 1);
    let bundle = fascia.bundles().values().next().unwrap();
    assert_eq!(bundle.known_transitions.len(), 1);
    let unspent_outpoint = unspents
        .iter()
        .map(|u| &u.utxo)
        .find(|u| u.colorable && u.exists && !psbt_inputs.contains(&u.outpoint))
        .unwrap()
        .outpoint
        .clone();

    IsOursSend {
        psbt,
        fascia,
        entropy: details.entropy,
        unspent_outpoint,
        input_outpoint: psbt_inputs[0].clone(),
        spent_outpoint,
    }
}

/// Change the transition of the given send to put its change on `seal`, then inspect it with the
/// wallet of `party` and return if the output on `seal` is reported as the wallet's. The PSBT
/// commits to the changed transition, as it does when the wallet builds the operation.
fn is_ours_with_change_seal(
    party: &SinglesigParty,
    send: &IsOursSend,
    seal: BuilderSeal<GraphSeal>,
) -> Option<bool> {
    let (contract_id, bundle) = send.fascia.bundles().iter().next().unwrap();

    // put the change on the given seal
    let mut transition = bundle.known_transitions[0].transition.clone();
    let Some(TypedAssigns::Fungible(assigns)) = transition.assignments.get(&OS_ASSET) else {
        panic!("a NIA transfer assigns fungible state");
    };
    let mut assigns: Vec<_> = assigns.iter().cloned().collect();
    let change = assigns
        .iter_mut()
        .find(|a| matches!(a.seal, BuilderSeal::Revealed(_)))
        .unwrap();
    change.seal = seal;
    let assigns = TypedAssigns::Fungible(AssignVec::with(
        NonEmptyVec::try_from_iter(assigns).unwrap(),
    ));
    transition.assignments.insert(OS_ASSET, assigns).unwrap();

    // a bundle with the changed transition, which spends the same inputs, and a PSBT that
    // commits to it, as the wallet building the operation does
    let opid = transition.id();
    let input_map: BTreeMap<_, _> = bundle
        .input_map
        .keys()
        .map(|opout| (*opout, opid))
        .collect();
    let bundle = TransitionBundle {
        input_map: Confined::from_checked(input_map),
        known_transitions: NonEmptyVec::with(KnownTransition::new(opid, transition)),
    };
    let (psbt, changed_file) = commit_to_bundles(
        &send.psbt,
        &send.fascia,
        send.entropy,
        BTreeMap::from([(*contract_id, bundle)]),
    );

    // inspect it and find the output on the given seal
    let inspection = party
        .wallet
        .inspect_fascia(
            psbt.to_string(),
            changed_file.path().to_string_lossy().to_string(),
            Some(send.entropy),
            MAX_FASCIA_SIZE,
            MAX_FASCIA_BUNDLES,
        )
        .unwrap();
    let is_on_seal = |o: &&RgbOutputInfo| match seal {
        BuilderSeal::Revealed(seal) => {
            o.txid.as_ref() == Some(&seal.txid.to_string()) && o.vout == Some(seal.vout.into_u32())
        }
        BuilderSeal::Concealed(secret_seal) => {
            let beneficiary = Beneficiary::BlindedSeal(secret_seal);
            o.recipient_id.as_ref()
                == Some(&XChainNet::with(party.wallet.chain_net(), beneficiary).to_string())
        }
    };
    let mut outputs = inspection.operations[0].transitions[0]
        .outputs
        .iter()
        .filter(is_on_seal);
    let output = outputs.next().unwrap();
    assert!(outputs.next().is_none());
    output.is_ours
}

/// An output on an outpoint of the wallet is reported as the wallet's only if the wallet can still
/// spend it, so not if the outpoint is already spent, by another transaction or by the inspected
/// one, as the state allocated to it would be lost.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn is_ours_spent_outpoints() {
    initialize();

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let send = is_ours_send(&mut party, &mut rcv_party);
    let is_ours_on = |outpoint: &Outpoint| {
        is_ours_with_change_seal(&party, &send, BuilderSeal::Revealed(seal_on(outpoint)))
    };

    // an unspent UTXO of the wallet the operation doesn't spend is the wallet's
    assert_eq!(is_ours_on(&send.unspent_outpoint), Some(true));

    // an outpoint the operation spends isn't
    assert_eq!(is_ours_on(&send.input_outpoint), Some(false));

    // an outpoint spent by the first send isn't
    assert_eq!(is_ours_on(&send.spent_outpoint), Some(false));
}

/// The same as [`is_ours_spent_outpoints`], with the output on a concealed seal: the wallet knows
/// the outpoint of a concealed seal it saved (as a blind receive does), so the output is the
/// wallet's only if the wallet can still spend that outpoint. A concealed seal the wallet doesn't
/// know is not the wallet's.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn is_ours_spent_outpoints_concealed() {
    initialize();

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let send = is_ours_send(&mut party, &mut rcv_party);
    let is_ours_on = |outpoint: &Outpoint, store: bool| {
        let seal = seal_on(outpoint);
        if store {
            store_secret_seal(&party, seal);
        }
        is_ours_with_change_seal(&party, &send, BuilderSeal::Concealed(seal.conceal()))
    };

    // a concealed seal the wallet doesn't know isn't the wallet's, even on its unspent UTXO
    assert_eq!(is_ours_on(&send.unspent_outpoint, false), Some(false));

    // an unspent UTXO of the wallet the operation doesn't spend is the wallet's
    assert_eq!(is_ours_on(&send.unspent_outpoint, true), Some(true));

    // an outpoint the operation spends isn't
    assert_eq!(is_ours_on(&send.input_outpoint, true), Some(false));

    // an outpoint spent by the first send isn't
    assert_eq!(is_ours_on(&send.spent_outpoint, true), Some(false));
}
