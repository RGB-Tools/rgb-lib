use super::*;

fn fungible_sum<'a>(assignments: impl Iterator<Item = &'a Assignment>) -> u64 {
    assignments.map(|a| a.main_amount()).sum()
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn success() {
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
            Recipient {
                assignment: Assignment::Fungible(amount_blind),
                recipient_id: receive_data_blind.recipient_id.clone(),
                witness_data: None,
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
                public_key: Some(receive_data_blind.public_key.clone()),
                expiration_timestamp: Some(receive_data_blind.expiration_timestamp),
                encryption: Encryption::Optional,
            },
            Recipient {
                assignment: Assignment::Fungible(amount_witness),
                recipient_id: receive_data_witness.recipient_id.clone(),
                witness_data: Some(WitnessData {
                    amount_sat: 1000,
                    blinding: None,
                }),
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
                public_key: Some(receive_data_witness.public_key.clone()),
                expiration_timestamp: Some(receive_data_witness.expiration_timestamp),
                encryption: Encryption::Optional,
            },
        ],
    )]);
    // no blocks until the recipient's validated consignment has been inspected: it's only kept
    // while the transfer is pending, so a confirmation would settle the transfer and delete it
    let _guard = stop_mining();
    let txid_1 = party.send(recipient_map, FEE_RATE, None).txid;
    let consignment_path = party
        .wallet
        .get_send_consignment_path(&asset.asset_id, &txid_1)
        .to_string_lossy()
        .to_string();

    // inspect the consignment
    let inspection =
        inspect_consignment(consignment_path.clone(), BundleFilter::Terminals).unwrap();
    let consignment = RgbTransfer::load_file(&consignment_path).unwrap();
    assert_eq!(
        inspection.consignment_id,
        consignment.consignment_id().to_string()
    );
    assert_eq!(inspection.asset_id, asset.asset_id);
    assert_eq!(inspection.asset_schema, AssetSchema::Nia);
    let genesis = &inspection.genesis;
    assert_eq!(genesis.chain_net, "bcrt");
    assert_eq!(genesis.timestamp, asset.timestamp);
    assert_eq!(genesis.name, asset.name);
    assert_eq!(genesis.ticker.as_ref(), Some(&asset.ticker));
    assert_eq!(genesis.details, asset.details);
    assert_eq!(genesis.precision, asset.precision);
    assert_eq!(genesis.issued_supply, Some(asset.issued_supply));
    assert_eq!(genesis.max_supply, None);
    assert_eq!(genesis.linked_from_contract, None);
    assert_eq!(genesis.bridge_location, None);
    assert_eq!(genesis.reject_list, None);
    assert!(genesis.media.is_empty());
    assert_eq!(genesis.outputs.len(), 1);
    let issuance_output = &genesis.outputs[0];
    assert_eq!(issuance_output.assignment, Assignment::Fungible(AMOUNT));
    assert!(issuance_output.txid.is_some() && issuance_output.vout.is_some());
    assert!(!issuance_output.is_concealed);
    assert_eq!(issuance_output.recipient_id, None);
    assert_eq!(issuance_output.is_ours, None);
    assert_eq!(issuance_output.is_terminal, Some(false));
    assert_eq!(inspection.version, 1);
    assert!(inspection.is_transfer);
    assert_eq!(inspection.witnesses.len(), 1);
    let witness = &inspection.witnesses[0];
    assert_eq!(witness.txid, txid_1);
    assert_eq!(witness.commitment_hex.len(), 64);
    assert_eq!(witness.operations.len(), 1);
    let operation = &witness.operations[0];
    assert_eq!(operation.asset_id, asset.asset_id);
    assert_eq!(operation.committed_transition_count, 1);
    assert_eq!(operation.committed_input_count, 1);
    // the inspection doesn't check the transitions against the schema of the asset
    assert_eq!(operation.checked_schema, None);
    assert_eq!(operation.transitions.len(), 1);
    let transition = &operation.transitions[0];
    assert_eq!(transition.r#type, TypeOfTransition::Transfer);
    assert!(transition.globals.is_empty());
    assert!(transition.metadata.is_empty());
    // the input is the issuance allocation
    assert_eq!(transition.inputs.len(), 1);
    assert_eq!(
        transition.inputs[0].assignment,
        Some(Assignment::Fungible(AMOUNT))
    );
    // outputs: the two recipients' and the change, all of the terminal operation
    assert_eq!(transition.outputs.len(), 3);
    assert!(transition.outputs.iter().all(|o| o.is_ours.is_none()));
    assert!(
        transition
            .outputs
            .iter()
            .all(|o| o.is_terminal == Some(true))
    );
    let blind_output = transition.outputs.iter().find(|o| o.is_concealed).unwrap();
    assert_eq!(blind_output.assignment, Assignment::Fungible(amount_blind));
    assert_eq!(blind_output.vout, None);
    assert_eq!(blind_output.is_terminal, Some(true));
    assert_eq!(blind_output.txid, None);
    assert_eq!(blind_output.blinding, None);
    assert_eq!(
        blind_output.recipient_id.as_ref(),
        Some(&receive_data_blind.recipient_id)
    );
    let witness_output = transition
        .outputs
        .iter()
        .find(|o| o.assignment == Assignment::Fungible(amount_witness))
        .unwrap();
    assert!(!witness_output.is_concealed);
    assert!(witness_output.vout.is_some());
    assert_eq!(witness_output.is_terminal, Some(true));
    assert_eq!(witness_output.txid.as_ref(), Some(&txid_1));
    assert_eq!(witness_output.recipient_id, None);
    // the blinding is the one of the witness seal in the consignment
    let witness_vout = witness_output.vout.unwrap();
    let witness_seal_blinding = consignment.bundles[0]
        .bundle
        .known_transitions
        .iter()
        .flat_map(|kt| kt.transition.assignments.values())
        .flat_map(|typed_assigns| typed_assigns.seals())
        .find_map(|seal| match seal {
            BuilderSeal::Revealed(seal) if seal.vout.into_u32() == witness_vout => {
                Some(seal.blinding)
            }
            _ => None,
        });
    assert!(witness_seal_blinding.is_some());
    assert_eq!(witness_output.blinding, witness_seal_blinding);
    let change_output = transition
        .outputs
        .iter()
        .find(|o| o.assignment == Assignment::Fungible(AMOUNT - amount_blind - amount_witness))
        .unwrap();
    assert!(!change_output.is_concealed);
    assert_eq!(change_output.txid.as_ref(), Some(&txid_1));
    assert_eq!(
        change_output.assignment,
        Assignment::Fungible(AMOUNT - amount_blind - amount_witness)
    );

    // the contract consignment carries the genesis only
    let contract_file = tempfile::NamedTempFile::with_prefix("inspect_consignment::").unwrap();
    consignment
        .clone()
        .into_contract()
        .save_file(contract_file.path())
        .unwrap();
    let contract_inspection = inspect_consignment(
        contract_file.path().to_string_lossy().to_string(),
        BundleFilter::Terminals,
    )
    .unwrap();
    assert!(!contract_inspection.is_transfer);
    assert_eq!(contract_inspection.asset_id, asset.asset_id);
    assert_eq!(contract_inspection.genesis.name, asset.name);
    assert_eq!(contract_inspection.genesis.outputs.len(), 1);
    assert!(contract_inspection.witnesses.is_empty());

    // progress the transfer to status WaitingConfirmations
    rcv_party.wait_for_refresh(None);

    // the validated consignment kept by the recipient while the transfer is pending is inspected
    // the same way, skipping the checks
    let rcv_consignment_path = rcv_party.wallet.get_receive_consignment_path(
        &rcv_party.get_test_transfer_recipient(&receive_data_blind.recipient_id),
    );
    let valid_consignment_path = rcv_party
        .wallet
        .get_receive_valid_consignment_path(&rcv_consignment_path);
    let valid_inspection = inspect_consignment(
        valid_consignment_path.to_string_lossy().to_string(),
        BundleFilter::Terminals,
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(&valid_inspection).unwrap(),
        serde_json::to_value(&inspection).unwrap()
    );
    drop(_guard);

    // settle the transfer
    party.wait_for_refresh(Some(&asset.asset_id));
    mine(false);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));

    // send the received allocations onward: inputs are resolved from the consignment history
    let receive_data = party.blind_receive();
    let amount_back = amount_blind + amount_witness;
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(amount_back),
            recipient_id: receive_data.recipient_id.clone(),
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
        }],
    )]);
    let txid_2 = rcv_party.send(recipient_map, FEE_RATE, None).txid;
    let consignment_path = rcv_party
        .wallet
        .get_send_consignment_path(&asset.asset_id, &txid_2)
        .to_string_lossy()
        .to_string();
    let inspection =
        inspect_consignment(consignment_path.clone(), BundleFilter::Terminals).unwrap();
    // only the witness of the terminals is inspected
    assert_eq!(inspection.witnesses.len(), 1);
    assert_eq!(inspection.witnesses[0].txid, txid_2);
    // all witnesses are inspected when requested, the history one having no terminals
    let full_inspection = inspect_consignment(consignment_path.clone(), BundleFilter::All).unwrap();
    assert_eq!(full_inspection.witnesses.len(), 2);
    let witness_1 = full_inspection
        .witnesses
        .iter()
        .find(|w| w.txid == txid_1)
        .unwrap();
    assert_eq!(witness_1.close_method, witness.close_method);
    assert_eq!(witness_1.commitment_hex, witness.commitment_hex);
    assert!(
        witness_1.operations[0].transitions[0]
            .outputs
            .iter()
            .all(|o| o.is_terminal == Some(false))
    );
    let full_witness_2 = full_inspection
        .witnesses
        .iter()
        .find(|w| w.txid == txid_2)
        .unwrap();
    assert_eq!(
        serde_json::to_value(full_witness_2).unwrap(),
        serde_json::to_value(&inspection.witnesses[0]).unwrap()
    );
    // a single witness can be selected, also from the history
    let witness_1_inspection = inspect_consignment(
        consignment_path.clone(),
        BundleFilter::Witness(txid_1.clone()),
    )
    .unwrap();
    assert_eq!(witness_1_inspection.witnesses.len(), 1);
    assert_eq!(
        serde_json::to_value(&witness_1_inspection.witnesses[0]).unwrap(),
        serde_json::to_value(witness_1).unwrap()
    );
    // a history transition not having the operation ID it's listed with is not used to resolve
    // the inputs spending it, which would show assignments they don't spend
    let mut consignment = RgbTransfer::load_file(&consignment_path).unwrap();
    let history_witness_id = consignment
        .bundled_witnesses()
        .map(|bw| bw.witness_id())
        .find(|id| id.to_string() == txid_1)
        .unwrap();
    assert!(
        consignment.modify_bundle(history_witness_id, |witness_bundle| {
            let bundle = witness_bundle.bundle_mut();
            let mut known_transitions = bundle.known_transitions.to_unconfined();
            known_transitions[0].transition.nonce =
                known_transitions[0].transition.nonce.wrapping_add(1);
            bundle.known_transitions = Confined::from_iter_checked(known_transitions);
        })
    );
    let forged_file = tempfile::NamedTempFile::with_prefix("inspect_consignment::").unwrap();
    consignment.save_file(forged_file.path()).unwrap();
    let result = inspect_consignment(
        forged_file.path().to_string_lossy().to_string(),
        BundleFilter::Terminals,
    );
    assert_matches!(result, Err(Error::RgbInspection { details: d }) if d.contains("unknown input"));
    let result = inspect_consignment(consignment_path, BundleFilter::Witness("00".repeat(32)));
    assert_matches!(result, Err(Error::RgbInspection { details: d }) if d.contains("not found"));
    // the new witness spends both received allocations
    let witness_2 = inspection
        .witnesses
        .iter()
        .find(|w| w.txid == txid_2)
        .unwrap();
    assert_eq!(witness_2.operations.len(), 1);
    let operation = &witness_2.operations[0];
    assert_eq!(operation.transitions.len(), 1);
    assert_eq!(operation.committed_transition_count, 1);
    assert_eq!(operation.committed_input_count, 2);
    let transition = &operation.transitions[0];
    assert_eq!(transition.inputs.len(), 2);
    let mut input_assignments: Vec<_> = transition.inputs.iter().map(input_assignment).collect();
    input_assignments.sort();
    assert_eq!(
        input_assignments,
        vec![
            &Assignment::Fungible(amount_blind),
            &Assignment::Fungible(amount_witness)
        ]
    );
    assert_ne!(transition.inputs[0].vin, transition.inputs[1].vin);
    assert_eq!(transition.outputs.len(), 1);
    assert_eq!(
        transition.outputs[0].assignment,
        Assignment::Fungible(amount_back)
    );
    assert!(transition.outputs[0].is_concealed);
    assert_eq!(transition.outputs[0].is_terminal, Some(true));
    assert_eq!(
        fungible_sum(transition.inputs.iter().map(input_assignment)),
        fungible_sum(transition.outputs.iter().map(|o| &o.assignment))
    );
}

/// The genesis media are reported from the contract terms and, for a UDA, from its token.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn media() {
    initialize();

    let image_str = ["tests", "qrcode.png"].join(MAIN_SEPARATOR_STR);
    let file_digest = hash_bytes_hex(&fs::read(FILE_STR).unwrap());
    let image_digest = hash_bytes_hex(&fs::read(&image_str).unwrap());

    let mut party = get_funded_party!();
    // the contract consignments are saved on issuance, one per asset ID
    let assets_dir = party.wallet.get_wallet_dir().join(ASSETS_DIR);
    let contract_path = |asset_id: &str| {
        assets_dir
            .join(format!("{asset_id}.{RGB_BIN_EXTENSION}"))
            .to_string_lossy()
            .to_string()
    };

    // an asset issued without media has none in its genesis
    let asset_nia = party.issue_asset_nia(None);
    let inspection =
        inspect_consignment(contract_path(&asset_nia.asset_id), BundleFilter::All).unwrap();
    assert!(inspection.genesis.media.is_empty());

    // a UDA reports the media of its token, then its attachments in index order
    let asset_uda =
        party.issue_asset_uda(Some(DETAILS), Some(FILE_STR), vec![&image_str, FILE_STR]);
    let inspection =
        inspect_consignment(contract_path(&asset_uda.asset_id), BundleFilter::All).unwrap();
    assert_eq!(
        inspection.genesis.media,
        vec![
            RgbMediaInfo {
                digest: file_digest.clone(),
                mime: s!("text/plain"),
            },
            RgbMediaInfo {
                digest: image_digest,
                mime: s!("image/png"),
            },
            RgbMediaInfo {
                digest: file_digest,
                mime: s!("text/plain"),
            },
        ]
    );
}

/// The genesis globals each schema defines are reported: the supply ones, the contract the asset
/// is linked from, the bridge location and the reject list.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn genesis_globals() {
    initialize();

    let mut party = get_funded_party!();
    // each issuance below needs a UTXO with no allocation, plus one per right it issues
    party.create_utxos(false, Some(15), None, FEE_RATE, None);
    // the contract consignments are saved on issuance, one per asset ID
    let assets_dir = party.wallet.get_wallet_dir().join(ASSETS_DIR);
    let genesis = |asset_id: &str| {
        let path = assets_dir
            .join(format!("{asset_id}.{RGB_BIN_EXTENSION}"))
            .to_string_lossy()
            .to_string();
        inspect_consignment(path, BundleFilter::All)
            .unwrap()
            .genesis
    };

    // a NIA commits its issued supply and nothing else
    let asset_nia = party.issue_asset_nia(None);
    let genesis_nia = genesis(&asset_nia.asset_id);
    assert_eq!(genesis_nia.issued_supply, Some(asset_nia.issued_supply));
    assert_eq!(genesis_nia.max_supply, None);
    assert_eq!(genesis_nia.linked_from_contract, None);
    assert_eq!(genesis_nia.bridge_location, None);
    assert_eq!(genesis_nia.reject_list, None);

    // a CFA commits its issued supply as well
    let asset_cfa = party.issue_asset_cfa(None, None);
    let genesis_cfa = genesis(&asset_cfa.asset_id);
    assert_eq!(genesis_cfa.issued_supply, Some(asset_cfa.issued_supply));
    assert_eq!(genesis_cfa.max_supply, None);

    // a UDA has a single token, so it commits no supply
    let asset_uda = party.issue_asset_uda(None, None, vec![]);
    let genesis_uda = genesis(&asset_uda.asset_id);
    assert_eq!(genesis_uda.issued_supply, None);
    assert_eq!(genesis_uda.max_supply, None);

    // an IFA commits its issued and max supply, plus the URL of its reject list if it has one
    let reject_list_url = s!("http://example.com/reject-list");
    let asset_ifa = party.issue_asset_ifa(None, None, Some(reject_list_url.clone()));
    let genesis_ifa = genesis(&asset_ifa.asset_id);
    assert_eq!(genesis_ifa.issued_supply, Some(asset_ifa.initial_supply));
    assert_eq!(genesis_ifa.max_supply, Some(asset_ifa.max_supply));
    assert_eq!(
        genesis_ifa.reject_list,
        Some(RgbRejectListInfo::Url(reject_list_url))
    );
    assert_eq!(genesis_ifa.bridge_location, None);
    assert_eq!(genesis_ifa.linked_from_contract, None);

    // the IFA issued linked from another one commits the contract it's linked from
    let (linked_from, linked) = issue_asset_ifa_link_pair(&mut party);
    let genesis_linked = genesis(&linked.asset_id);
    assert_eq!(
        genesis_linked.linked_from_contract.as_ref(),
        Some(&linked_from.asset_id)
    );
    assert_eq!(genesis(&linked_from.asset_id).linked_from_contract, None);
    assert_eq!(genesis_linked.reject_list, None);

    // a BFA commits the location of its bridge contract, and of its reject list if it has one.
    // Its supply all comes from mints, so its genesis commits none
    let evm_contract = RgbEvmContractInfo {
        chain_id: ANVIL_CHAIN_ID,
        address: FAKE_EVM_ADDRESS.to_lowercase(),
    };
    let asset_bfa = party.issue_asset_bfa(1, FAKE_EVM_ADDRESS.to_string(), None);
    let genesis_bfa = genesis(&asset_bfa.asset_id);
    assert_eq!(
        genesis_bfa.bridge_location,
        Some(RgbBridgeLocationInfo::Evm(evm_contract.clone()))
    );
    assert_eq!(genesis_bfa.reject_list, None);
    assert_eq!(genesis_bfa.issued_supply, None);
    assert_eq!(genesis_bfa.max_supply, None);
    assert_eq!(genesis_bfa.linked_from_contract, None);
    let asset_bfa_reject = party.issue_asset_bfa(
        1,
        FAKE_EVM_ADDRESS.to_string(),
        Some(FAKE_EVM_ADDRESS.to_string()),
    );
    assert_eq!(
        genesis(&asset_bfa_reject.asset_id).reject_list,
        Some(RgbRejectListInfo::Evm(evm_contract))
    );
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn fail() {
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
    let txid = party.send(recipient_map, FEE_RATE, None).txid;
    let consignment_path = party
        .wallet
        .get_send_consignment_path(&asset.asset_id, &txid);
    let invalid_file = tempfile::NamedTempFile::with_prefix("inspect_consignment::").unwrap();

    // a bundle not committed by its witness
    let mut consignment = RgbTransfer::load_file(&consignment_path).unwrap();
    let witness_id = consignment.bundled_witnesses().next().unwrap().witness_id();
    assert!(consignment.modify_bundle(witness_id, |witness_bundle| {
        for output in witness_bundle.tx.output.iter_mut() {
            output.script_pubkey = ScriptBuf::new();
        }
    }));
    consignment.save_file(invalid_file.path()).unwrap();
    let result = inspect_consignment(
        invalid_file.path().to_string_lossy().to_string(),
        BundleFilter::Terminals,
    );
    assert_matches!(result, Err(Error::RgbInspection { details: d }) if d.contains("doesn't commit to"));

    // a transition not committed by its bundle
    let mut consignment = RgbTransfer::load_file(&consignment_path).unwrap();
    assert!(consignment.modify_bundle(witness_id, |witness_bundle| {
        let bundle = witness_bundle.bundle_mut();
        let mut known_transitions = bundle.known_transitions.to_unconfined();
        known_transitions[0].transition.nonce =
            known_transitions[0].transition.nonce.wrapping_add(1);
        bundle.known_transitions = Confined::from_iter_checked(known_transitions);
    }));
    consignment.save_file(invalid_file.path()).unwrap();
    let result = inspect_consignment(
        invalid_file.path().to_string_lossy().to_string(),
        BundleFilter::Terminals,
    );
    assert_matches!(result, Err(Error::RgbInspection { details: d }) if d.contains("is not committed"));
}
