use super::*;

#[cfg(feature = "electrum")]
fn mint_bfa_to_self(
    party: &mut SinglesigParty,
    asset_id: &str,
    token_contract: &DeployedContract,
    bridge_contract: &DeployedContract,
    amount: u64,
) {
    party.create_utxos_default();
    let receive_data = party.blind_receive();
    let recipient = Recipient {
        assignment: Assignment::Fungible(amount),
        recipient_id: receive_data.recipient_id.clone(),
        witness_data: None,
        transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        public_key: Some(receive_data.public_key.clone()),
        expiration_timestamp: None,
        encryption: Encryption::Optional,
    };
    let res = party.mint_begin(party.online, asset_id, recipient);
    erc20_approve(&token_contract.address, &bridge_contract.address, amount);
    bridge_funds_in(&bridge_contract.address, amount, &mint_lock_id(&res));
    evm_mine(EVM_FINALITY_DEPTH);
    // the consignment is accepted once the mint lock is confirmed on the external chain
    party.wait_for_refresh(None);
    let signed_psbt = party.wallet.sign_psbt(res.psbt, None).unwrap();
    party.mint_end(party.online, signed_psbt);
    mine(false);
    assert!(party.refresh_asset(asset_id));
}

#[cfg(feature = "electrum")]
fn assert_burn_unspents(
    party: &mut SinglesigParty,
    asset_id: &str,
    expected_change: Option<(&Outpoint, u64)>,
) {
    let unspents = party.list_unspents(false);

    // the burnt allocation (Fungible(0)) must not surface anywhere in list_unspents
    let zero_count = unspents
        .iter()
        .flat_map(|u| u.rgb_allocations.iter())
        .filter(|a| {
            a.asset_id.as_deref() == Some(asset_id)
                && matches!(a.assignment, Assignment::Fungible(0))
        })
        .count();
    assert_eq!(zero_count, 0);

    // when there's change, the change UTXO must hold exactly the change allocation (no Fungible(0))
    if let Some((outpoint, amount)) = expected_change {
        let change_unspent = unspents
            .iter()
            .find(|u| &u.utxo.outpoint == outpoint)
            .expect("change UTXO missing from list_unspents");
        let asset_assignments: Vec<&Assignment> = change_unspent
            .rgb_allocations
            .iter()
            .filter(|a| a.asset_id.as_deref() == Some(asset_id))
            .map(|a| &a.assignment)
            .collect();
        assert_eq!(asset_assignments, vec![&Assignment::Fungible(amount)]);
    }
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn ifa_success() {
    initialize();

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // issue
    let issue_amounts = [AMOUNT, AMOUNT];
    let asset = party.issue_asset_ifa(Some(&issue_amounts), None, None);
    party.show_unspent_colorings("after issue");
    let initial_supply = issue_amounts.iter().sum::<u64>();
    assert_eq!(asset.initial_supply, initial_supply);
    assert_eq!(asset.known_circulating_supply, initial_supply);
    let transfers = party.list_transfers(Some(&asset.asset_id));
    assert_eq!(transfers.len(), 1);
    assert_eq!(transfers.first().unwrap().kind, TransferKind::Issuance);
    let unspents: Vec<Unspent> = party
        .list_unspents(false)
        .into_iter()
        .filter(|u| u.utxo.colorable)
        .collect();
    assert_eq!(unspents.len(), 5);

    // burn
    party.create_utxos_default();
    let burn_amount = 199;
    let bak_info_before = party.db_backup_info();
    let res = party.burn(&asset.asset_id, burn_amount, Some(BURN_REASON));
    let bak_info_after = party.db_backup_info();
    assert!(bak_info_after.last_operation_timestamp > bak_info_before.last_operation_timestamp);
    party.show_unspent_colorings("after burn");

    // check updated balance
    let balance = party.get_asset_balance(&asset.asset_id);
    let burn_change = AMOUNT - burn_amount;
    let remaining_after_burn = initial_supply - burn_amount;
    assert_eq!(
        balance,
        Balance {
            settled: initial_supply,
            future: remaining_after_burn,
            spendable: AMOUNT,
        }
    );

    // mine and refresh
    mine(false);
    assert!(party.refresh_asset(&asset.asset_id));

    // check updated balance
    let balance = party.get_asset_balance(&asset.asset_id);
    assert_eq!(
        balance,
        Balance {
            settled: remaining_after_burn,
            future: remaining_after_burn,
            spendable: remaining_after_burn,
        }
    );

    // check transfer info
    let transfers = party.list_transfers(Some(&asset.asset_id));
    assert_eq!(transfers.len(), 2);
    let transfer = transfers.get(1).unwrap();
    assert_eq!(transfer.batch_transfer_idx, 2);
    assert_eq!(transfer.status, TransferStatus::Settled);
    assert_eq!(
        transfer.requested_assignment.as_ref().unwrap(),
        &Assignment::Fungible(burn_amount)
    );
    assert_eq!(
        transfer.assignments,
        vec![Assignment::Fungible(burn_change)]
    );
    assert_eq!(transfer.kind, TransferKind::Burn);
    assert_eq!(transfer.txid.as_ref().unwrap(), &res.txid);
    assert!(transfer.recipient_id.is_none());
    assert!(transfer.receive_utxo.is_none());
    assert!(!transfer.change_utxos.is_empty());
    assert!(transfer.expiration_timestamp.is_none());
    assert!(transfer.transport_endpoints.is_empty());
    assert!(transfer.invoice_string.is_none());
    assert!(transfer.consignment_path.is_some());

    // check the burn consignment: it carries the burn transition (with the committed reason) and
    // it's the terminal operation, and it validates from the point of view of a third party that
    // doesn't know the asset
    let consignment_path = transfer.consignment_path.as_ref().unwrap();
    let consignment = RgbTransfer::load_file(consignment_path).unwrap();
    let burn_transitions: Vec<_> = consignment
        .bundles
        .iter()
        .flat_map(|witness_bundle| witness_bundle.bundle.known_transitions.iter())
        .filter(|kt| kt.transition.transition_type == TS_BURN)
        .collect();
    assert_eq!(burn_transitions.len(), 1);
    assert_eq!(
        consignment.terminal_ops(),
        BTreeSet::from([burn_transitions[0].opid])
    );
    let burn_reason_type = InflatableFungibleAsset::schema().global_type(RGB_GLOBAL_BURN_REASON);
    let burn_reason = burn_transitions[0]
        .transition
        .globals
        .get(&burn_reason_type)
        .and_then(|values| values.first())
        .map(|data| BurnReason::from_strict_serialized(data.to_inner()).unwrap())
        .unwrap();
    assert_eq!(burn_reason.to_string(), BURN_REASON);
    let validation_config = ValidationConfig {
        chain_net: rcv_party.wallet.chain_net(),
        ..Default::default()
    };
    let valid_consignment = consignment
        .validate(
            &AssetSchema::Ifa.schema_rules(),
            &rcv_party.wallet.blockchain_resolver(),
            &validation_config,
        )
        .unwrap();
    assert_eq!(
        valid_consignment.validation_status().validity(),
        Validity::Valid
    );

    let [change_utxo]: [Outpoint; 1] = transfer.change_utxos.clone().try_into().unwrap();
    assert_burn_unspents(
        &mut party,
        &asset.asset_id,
        Some((&change_utxo, burn_change)),
    );

    // inflate using all the default inflation rights, producing a new Fungible allocation
    // smaller than AMOUNT
    party.create_utxos_default();
    let inflated_amount = AMOUNT_INFLATION;
    assert!(inflated_amount < AMOUNT);
    party.inflate(&asset.asset_id, &[inflated_amount]);
    party.show_unspent_colorings("after inflate");

    let amount_after_inflate = remaining_after_burn + inflated_amount;
    let balance = party.get_asset_balance(&asset.asset_id);
    assert_eq!(
        balance,
        Balance {
            settled: remaining_after_burn,
            future: amount_after_inflate,
            spendable: remaining_after_burn,
        }
    );

    mine(false);
    assert!(party.refresh_asset(&asset.asset_id));
    party.show_unspent_colorings("after inflate mine + refresh");

    let balance = party.get_asset_balance(&asset.asset_id);
    assert_eq!(
        balance,
        Balance {
            settled: amount_after_inflate,
            future: amount_after_inflate,
            spendable: amount_after_inflate,
        }
    );

    // partial burn requiring both the burn change and the inflated allocation
    // pick an amount higher than each individually but lower than their sum
    // input selection sorts by main amount ascending, so it should pick the inflated allocation
    // first, then the burn change, leaving the untouched AMOUNT allocation as the only spendable
    // one before the burn tx is mined
    party.create_utxos_default();
    let burn_amount_2 = burn_change + inflated_amount - 100;
    assert!(burn_amount_2 > burn_change);
    assert!(burn_amount_2 > inflated_amount);
    assert!(burn_amount_2 < burn_change + inflated_amount);
    let res_burn_2 = party.burn(&asset.asset_id, burn_amount_2, None);
    party.show_unspent_colorings("after second burn");

    let remaining_amount = amount_after_inflate - burn_amount_2;
    let burn_change_2 = burn_change + inflated_amount - burn_amount_2;
    let balance = party.get_asset_balance(&asset.asset_id);
    assert_eq!(
        balance,
        Balance {
            settled: amount_after_inflate,
            future: remaining_amount,
            spendable: AMOUNT,
        }
    );

    mine(false);
    assert!(party.refresh_asset(&asset.asset_id));
    party.show_unspent_colorings("after second burn mine + refresh");

    let balance = party.get_asset_balance(&asset.asset_id);
    assert_eq!(
        balance,
        Balance {
            settled: remaining_amount,
            future: remaining_amount,
            spendable: remaining_amount,
        }
    );

    // check second burn transfer info
    let transfers = party.list_transfers(Some(&asset.asset_id));
    assert_eq!(transfers.len(), 4);
    let transfer = transfers.get(3).unwrap();
    assert_eq!(transfer.status, TransferStatus::Settled);
    assert_eq!(
        transfer.requested_assignment.as_ref().unwrap(),
        &Assignment::Fungible(burn_amount_2)
    );
    assert_eq!(
        transfer.assignments,
        vec![Assignment::Fungible(burn_change_2)]
    );
    assert_eq!(transfer.kind, TransferKind::Burn);
    assert_eq!(transfer.txid.as_ref().unwrap(), &res_burn_2.txid);
    assert!(transfer.recipient_id.is_none());
    assert!(transfer.receive_utxo.is_none());
    assert!(!transfer.change_utxos.is_empty());

    let [change_utxo]: [Outpoint; 1] = transfer.change_utxos.clone().try_into().unwrap();
    assert_burn_unspents(
        &mut party,
        &asset.asset_id,
        Some((&change_utxo, burn_change_2)),
    );

    // send all
    let receive_data = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(remaining_amount),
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

    // check balance (no assets left)
    let balance = party.get_asset_balance(&asset.asset_id);
    assert_eq!(
        balance,
        Balance {
            settled: remaining_amount,
            future: 0,
            spendable: 0,
        }
    );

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
            future: remaining_amount,
            spendable: 0,
        }
    );
    assert_eq!(rcv_asset.initial_supply, initial_supply);
    party.show_unspent_colorings("after send refresh 1");

    // transfers progress to status Settled after tx mining + refresh
    mine(false);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    party.show_unspent_colorings("after send mine + refresh 2");

    // check balance (no assets left)
    let balance = party.get_asset_balance(&asset.asset_id);
    assert_eq!(
        balance,
        Balance {
            settled: 0,
            future: 0,
            spendable: 0,
        }
    );

    let rcv_transfer = rcv_party.get_test_transfer_recipient(&receive_data.recipient_id);
    let (rcv_transfer_data, _) = rcv_party.get_test_transfer_data(&rcv_transfer);
    let (transfer, _, _) = party.get_test_transfer_sender(&txid);
    let (transfer_data, _) = party.get_test_transfer_data(&transfer);
    assert_eq!(rcv_transfer_data.status, TransferStatus::Settled);
    assert_eq!(transfer_data.status, TransferStatus::Settled);
    assert!(transfer_data.change_utxos.is_empty());

    let asset_metadata = rcv_party.get_asset_metadata(&asset.asset_id);
    assert_eq!(asset_metadata.initial_supply, initial_supply);

    // check there's no change (sent all)
    assert!(transfer_data.change_utxos.is_empty());

    // the receiving wallet now holds all remaining assets: burn part of them, then burn the rest
    rcv_party.create_utxos_default();
    let rcv_burn_amount = 50;
    let res_rcv_burn = rcv_party.burn(&asset.asset_id, rcv_burn_amount, None);
    rcv_party.show_unspent_colorings("after rcv partial burn");

    let rcv_remaining = remaining_amount - rcv_burn_amount;
    let balance = rcv_party.get_asset_balance(&asset.asset_id);
    assert_eq!(
        balance,
        Balance {
            settled: remaining_amount,
            future: rcv_remaining,
            spendable: 0,
        }
    );

    mine(false);
    assert!(rcv_party.refresh_asset(&asset.asset_id));
    rcv_party.show_unspent_colorings("after rcv partial burn mine + refresh");

    let balance = rcv_party.get_asset_balance(&asset.asset_id);
    assert_eq!(
        balance,
        Balance {
            settled: rcv_remaining,
            future: rcv_remaining,
            spendable: rcv_remaining,
        }
    );

    let rcv_transfers = rcv_party.list_transfers(Some(&asset.asset_id));
    let rcv_burn_transfer = rcv_transfers.last().unwrap();
    assert_eq!(rcv_burn_transfer.status, TransferStatus::Settled);
    assert_eq!(rcv_burn_transfer.kind, TransferKind::Burn);
    assert_eq!(
        rcv_burn_transfer.requested_assignment.as_ref().unwrap(),
        &Assignment::Fungible(rcv_burn_amount)
    );
    assert_eq!(
        rcv_burn_transfer.assignments,
        vec![Assignment::Fungible(rcv_remaining)]
    );
    assert_eq!(rcv_burn_transfer.txid.as_ref().unwrap(), &res_rcv_burn.txid);

    let [change_utxo]: [Outpoint; 1] = rcv_burn_transfer.change_utxos.clone().try_into().unwrap();
    assert_burn_unspents(
        &mut rcv_party,
        &asset.asset_id,
        Some((&change_utxo, rcv_remaining)),
    );

    // burn everything from the receiving wallet
    rcv_party.create_utxos_default();
    let res_rcv_burn_all = rcv_party.burn(&asset.asset_id, rcv_remaining, None);
    rcv_party.show_unspent_colorings("after rcv burn all");

    let balance = rcv_party.get_asset_balance(&asset.asset_id);
    assert_eq!(
        balance,
        Balance {
            settled: rcv_remaining,
            future: 0,
            spendable: 0,
        }
    );

    mine(false);
    assert!(rcv_party.refresh_asset(&asset.asset_id));
    rcv_party.show_unspent_colorings("after rcv burn all mine + refresh");

    let balance = rcv_party.get_asset_balance(&asset.asset_id);
    assert_eq!(
        balance,
        Balance {
            settled: 0,
            future: 0,
            spendable: 0,
        }
    );

    let rcv_transfers = rcv_party.list_transfers(Some(&asset.asset_id));
    let rcv_burn_all_transfer = rcv_transfers.last().unwrap();
    assert_eq!(rcv_burn_all_transfer.status, TransferStatus::Settled);
    assert_eq!(rcv_burn_all_transfer.kind, TransferKind::Burn);
    assert_eq!(
        rcv_burn_all_transfer.requested_assignment.as_ref().unwrap(),
        &Assignment::Fungible(rcv_remaining)
    );
    assert_eq!(
        rcv_burn_all_transfer.txid.as_ref().unwrap(),
        &res_rcv_burn_all.txid
    );
    // nothing left to burn: no fungible change, no change UTXOs
    assert_eq!(rcv_burn_all_transfer.assignments, vec![]);
    assert!(rcv_burn_all_transfer.change_utxos.is_empty());
    assert_burn_unspents(&mut rcv_party, &asset.asset_id, None);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
#[serial(evm)]
fn bfa_success() {
    initialize();

    let token_supply = 1_000_000;
    let token_contract = deploy_test_erc20("Bridged Token", "BRG", 18, token_supply);
    let bridge_contract = deploy_bridge(&token_contract.address);

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let asset = party.issue_asset_bfa(2, bridge_contract.address.clone(), None);
    party.show_unspent_colorings("after issue");
    let transfers = party.list_transfers(Some(&asset.asset_id));
    assert_eq!(transfers.len(), 1);
    assert_eq!(transfers.first().unwrap().kind, TransferKind::Issuance);

    mint_bfa_to_self(
        &mut party,
        &asset.asset_id,
        &token_contract,
        &bridge_contract,
        AMOUNT,
    );
    party.show_unspent_colorings("after mint");

    let bridged_amount = AMOUNT;
    let balance = party.get_asset_balance(&asset.asset_id);
    assert_eq!(
        balance,
        Balance {
            settled: bridged_amount,
            future: bridged_amount,
            spendable: bridged_amount,
        }
    );

    // burn
    party.create_utxos_default();
    let burn_amount = 199;
    let bak_info_before = party.db_backup_info();
    let res = party.burn(&asset.asset_id, burn_amount, Some(BURN_REASON));
    let bak_info_after = party.db_backup_info();
    assert!(bak_info_after.last_operation_timestamp > bak_info_before.last_operation_timestamp);
    party.show_unspent_colorings("after burn");

    let burn_change = bridged_amount - burn_amount;
    let remaining_after_burn = bridged_amount - burn_amount;
    let balance = party.get_asset_balance(&asset.asset_id);
    assert_eq!(
        balance,
        Balance {
            settled: bridged_amount,
            future: remaining_after_burn,
            spendable: 0,
        }
    );

    mine(false);
    assert!(party.refresh_asset(&asset.asset_id));

    let balance = party.get_asset_balance(&asset.asset_id);
    assert_eq!(
        balance,
        Balance {
            settled: remaining_after_burn,
            future: remaining_after_burn,
            spendable: remaining_after_burn,
        }
    );

    let transfers = party.list_transfers(Some(&asset.asset_id));
    let transfer = transfers
        .iter()
        .find(|t| t.txid.as_deref() == Some(res.txid.as_str()))
        .expect("burn transfer not found");
    assert_eq!(transfer.status, TransferStatus::Settled);
    assert_eq!(
        transfer.requested_assignment.as_ref().unwrap(),
        &Assignment::Fungible(burn_amount)
    );
    assert_eq!(
        transfer.assignments,
        vec![Assignment::Fungible(burn_change)]
    );
    assert_eq!(transfer.kind, TransferKind::Burn);
    assert_eq!(transfer.txid.as_ref().unwrap(), &res.txid);
    assert!(transfer.recipient_id.is_none());
    assert!(transfer.receive_utxo.is_none());
    assert!(!transfer.change_utxos.is_empty());
    assert!(transfer.expiration_timestamp.is_none());
    assert!(transfer.transport_endpoints.is_empty());
    assert!(transfer.invoice_string.is_none());
    assert!(transfer.consignment_path.is_some());

    // check the burn consignment: it carries the burn transition (with the committed reason) and
    // it's the terminal operation, and it validates from the point of view of a third party that
    // doesn't know the asset
    let consignment_path = transfer.consignment_path.as_ref().unwrap();
    let consignment = RgbTransfer::load_file(consignment_path).unwrap();
    let burn_transitions: Vec<_> = consignment
        .bundles
        .iter()
        .flat_map(|witness_bundle| witness_bundle.bundle.known_transitions.iter())
        .filter(|kt| kt.transition.transition_type == TS_BURN)
        .collect();
    assert_eq!(burn_transitions.len(), 1);
    assert_eq!(
        consignment.terminal_ops(),
        BTreeSet::from([burn_transitions[0].opid])
    );
    let burn_reason_type = BridgedFungibleAsset::schema().global_type(RGB_GLOBAL_BURN_REASON);
    let burn_reason = burn_transitions[0]
        .transition
        .globals
        .get(&burn_reason_type)
        .and_then(|values| values.first())
        .map(|data| BurnReason::from_strict_serialized(data.to_inner()).unwrap())
        .unwrap();
    assert_eq!(burn_reason.to_string(), BURN_REASON);
    let validation_config = ValidationConfig {
        chain_net: rcv_party.wallet.chain_net(),
        ..Default::default()
    };
    // the history carries the mint transition, whose claim has to be confirmed on the
    // external chain (through an RPC endpoint checked to be on the bridge's chain) before the
    // witnesses can be resolved
    let mut pending = consignment
        .validate_deterministic(&AssetSchema::Bfa.schema_rules(), &validation_config)
        .unwrap();
    pending
        .resolve_all_claims(
            BridgedFungibleAsset::bridge_location(pending.consignment().genesis()).unwrap(),
            &MintClaimResolver::new(&EvmClient::new(EVM_RPC_URL).unwrap()),
        )
        .unwrap();
    pending
        .pending()
        .resolve_all(&rcv_party.wallet.blockchain_resolver())
        .unwrap();
    let valid_consignment = pending.finalize();
    assert_eq!(
        valid_consignment.validation_status().validity(),
        Validity::Valid
    );

    let [change_utxo]: [Outpoint; 1] = transfer.change_utxos.clone().try_into().unwrap();
    assert_burn_unspents(
        &mut party,
        &asset.asset_id,
        Some((&change_utxo, burn_change)),
    );

    // send remaining to rcv_wallet
    let receive_data = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(remaining_after_burn),
            recipient_id: receive_data.recipient_id.clone(),
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
        }],
    )]);
    let txid = party.send_retry(&recipient_map);
    assert!(!txid.is_empty());

    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));
    mine(false);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(Some(&asset.asset_id));

    let balance = party.get_asset_balance(&asset.asset_id);
    assert_eq!(
        balance,
        Balance {
            settled: 0,
            future: 0,
            spendable: 0,
        }
    );

    let rcv_assets = rcv_party.list_assets(&[]);
    let bfa_assets = rcv_assets.bfa.unwrap();
    assert_eq!(bfa_assets.len(), 1);
    let rcv_asset = bfa_assets.last().unwrap();
    assert_eq!(rcv_asset.asset_id, asset.asset_id);
    assert_eq!(
        rcv_asset.balance,
        Balance {
            settled: remaining_after_burn,
            future: remaining_after_burn,
            spendable: remaining_after_burn,
        }
    );

    // burn part of the received amount on rcv_wallet
    rcv_party.create_utxos_default();
    let rcv_burn_amount = 50;
    let res_rcv_burn = rcv_party.burn(&asset.asset_id, rcv_burn_amount, None);
    rcv_party.show_unspent_colorings("after rcv partial burn");

    let rcv_remaining = remaining_after_burn - rcv_burn_amount;
    mine(false);
    assert!(rcv_party.refresh_asset(&asset.asset_id));

    let balance = rcv_party.get_asset_balance(&asset.asset_id);
    assert_eq!(
        balance,
        Balance {
            settled: rcv_remaining,
            future: rcv_remaining,
            spendable: rcv_remaining,
        }
    );

    let rcv_transfers = rcv_party.list_transfers(Some(&asset.asset_id));
    let rcv_burn_transfer = rcv_transfers.last().unwrap();
    assert_eq!(rcv_burn_transfer.status, TransferStatus::Settled);
    assert_eq!(rcv_burn_transfer.kind, TransferKind::Burn);
    assert_eq!(
        rcv_burn_transfer.requested_assignment.as_ref().unwrap(),
        &Assignment::Fungible(rcv_burn_amount)
    );
    assert_eq!(
        rcv_burn_transfer.assignments,
        vec![Assignment::Fungible(rcv_remaining)]
    );
    assert_eq!(rcv_burn_transfer.txid.as_ref().unwrap(), &res_rcv_burn.txid);

    let [change_utxo]: [Outpoint; 1] = rcv_burn_transfer.change_utxos.clone().try_into().unwrap();
    assert_burn_unspents(
        &mut rcv_party,
        &asset.asset_id,
        Some((&change_utxo, rcv_remaining)),
    );

    // burn everything from the receiving wallet
    rcv_party.create_utxos_default();
    let res_rcv_burn_all = rcv_party.burn(&asset.asset_id, rcv_remaining, None);
    rcv_party.show_unspent_colorings("after rcv burn all");

    mine(false);
    assert!(rcv_party.refresh_asset(&asset.asset_id));

    let balance = rcv_party.get_asset_balance(&asset.asset_id);
    assert_eq!(
        balance,
        Balance {
            settled: 0,
            future: 0,
            spendable: 0,
        }
    );

    let rcv_transfers = rcv_party.list_transfers(Some(&asset.asset_id));
    let rcv_burn_all_transfer = rcv_transfers.last().unwrap();
    assert_eq!(rcv_burn_all_transfer.status, TransferStatus::Settled);
    assert_eq!(rcv_burn_all_transfer.kind, TransferKind::Burn);
    assert_eq!(
        rcv_burn_all_transfer.requested_assignment.as_ref().unwrap(),
        &Assignment::Fungible(rcv_remaining)
    );
    assert_eq!(
        rcv_burn_all_transfer.txid.as_ref().unwrap(),
        &res_rcv_burn_all.txid
    );
    assert_eq!(rcv_burn_all_transfer.assignments, vec![]);
    assert!(rcv_burn_all_transfer.change_utxos.is_empty());
    assert_burn_unspents(&mut rcv_party, &asset.asset_id, None);
}

/// The standalone validation of a burn consignment refuses it when the reject list rejects the
/// burned allocations, directly or through their history: a burn is the terminal operation of its
/// consignment, so the reject list check walks from its inputs (and its change, if any). Here the
/// allocations get rejected after being burned, as happens when a theft is reported late, so the
/// burns themselves succeed and only their validation is refused (the sender-side check at burn
/// time is tested by `ifa_reject_list`).
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn ifa_reject_list_burn() {
    initialize();

    fn burn_consignment(
        party: &SinglesigParty,
        asset_id: &str,
        txid: &str,
    ) -> (String, RgbTransfer) {
        let transfers = party.list_transfers(Some(asset_id));
        let transfer = transfers
            .iter()
            .find(|t| t.kind == TransferKind::Burn && t.txid.as_deref() == Some(txid))
            .expect("burn transfer not found");
        let path = transfer.consignment_path.clone().unwrap();
        let consignment = RgbTransfer::load_file(&path).unwrap();
        (path, consignment)
    }

    // the burn transition of a burn consignment, the terminal operation, and its inputs
    fn burn_transition(consignment: &RgbTransfer) -> (OpId, Vec<Opout>) {
        let burns: Vec<_> = consignment
            .bundles
            .iter()
            .flat_map(|wb| wb.bundle.known_transitions.iter())
            .filter(|kt| kt.transition.transition_type == TS_BURN)
            .collect();
        assert_eq!(burns.len(), 1);
        assert_eq!(consignment.terminal_ops(), BTreeSet::from([burns[0].opid]));
        (
            burns[0].opid,
            burns[0].transition.inputs().into_iter().collect(),
        )
    }
    let list_name = "burn_reject.list";
    write_opouts_to_reject_list(list_name, &[]);

    let mut issuer = get_funded_party!();
    let mut party_a = get_funded_party!();
    let mut party_b = get_funded_party!();

    let asset = issuer.issue_asset_ifa(
        Some(&[AMOUNT]),
        None,
        Some(format!("http://localhost:8140/lists/{list_name}")),
    );

    // the issuer pays the two parties from the single issuance allocation
    let amt = 60;
    let mut txids = vec![];
    for party in [&mut party_a, &mut party_b] {
        txids.push(send_and_settle(
            &mut issuer,
            party,
            &asset.asset_id,
            Assignment::Fungible(amt),
        ));
    }
    let opout_a = party_a.extract_opouts_from_transfer(&asset.asset_id, &txids[0])[0];
    let opout_b = party_b.extract_opouts_from_transfer(&asset.asset_id, &txids[1])[0];
    // the issuance allocation, spent by the first send: an ancestor of both parties' allocations
    let first_send = RgbTransfer::load_file(
        issuer
            .wallet
            .get_send_consignment_path(&asset.asset_id, &txids[0]),
    )
    .unwrap();
    let issuance_opout = first_send
        .bundles
        .iter()
        .next()
        .unwrap()
        .bundle
        .known_transitions
        .iter()
        .next()
        .unwrap()
        .transition
        .inputs()
        .into_iter()
        .next()
        .unwrap();
    assert_ne!(opout_b, issuance_opout);

    // while nothing is rejected, party A burns its allocation in full and party B burns part of
    // its allocation: a burn has no outputs, so this takes 2 transitions in the same bundle, a
    // transfer splitting the allocation into the part to burn and the rest, and the burn of the
    // former
    party_a.create_utxos_default();
    let burn_a = party_a.burn(&asset.asset_id, amt, Some(BURN_REASON));
    party_b.create_utxos_default();
    let burn_b = party_b.burn(&asset.asset_id, amt / 2, Some(BURN_REASON));
    mine(false);
    assert!(party_a.refresh_asset(&asset.asset_id));
    assert!(party_b.refresh_asset(&asset.asset_id));
    let (path_a, consignment_a) = burn_consignment(&party_a, &asset.asset_id, &burn_a.txid);
    let (path_b, consignment_b) = burn_consignment(&party_b, &asset.asset_id, &burn_b.txid);
    let (_, inputs_a) = burn_transition(&consignment_a);
    assert_eq!(inputs_a, vec![opout_a]);
    let (_, inputs_b) = burn_transition(&consignment_b);
    assert_eq!(inputs_b.len(), 1);
    let burned_b = inputs_b[0];
    let split_b = consignment_b
        .bundles
        .iter()
        .flat_map(|wb| wb.bundle.known_transitions.iter())
        .find(|kt| kt.opid == burned_b.op)
        .unwrap();
    assert_eq!(split_b.transition.transition_type, TS_TRANSFER);
    assert_eq!(
        split_b.transition.inputs().into_iter().collect::<Vec<_>>(),
        vec![opout_b]
    );
    assert_eq!(
        split_b
            .transition
            .assignments
            .get(&OS_ASSET)
            .unwrap()
            .len_u16(),
        2
    );
    validate_test_consignment(&path_a, None, None).unwrap();
    validate_test_consignment(&path_b, None, None).unwrap();

    // 1. the issuer rejects the allocation party A burned
    write_opouts_to_reject_list(list_name, &[opout_a.to_string()]);

    // the burn consignment of party A spends a rejected opout, so it's refused
    let result = validate_test_consignment(&path_a, None, None);
    assert_matches!(result, Err(Error::ConsignmentRejected { opouts }) if opouts == vec![opout_a.to_string()]);
    validate_test_consignment(&path_b, None, None).unwrap();
    // 2. the issuer rejects the issuance allocation instead, tainting the history of both burns:
    // the input of party A's, the input of party B's (the burned part of its split, whose other
    // part the burn consignment doesn't prove)
    write_opouts_to_reject_list(list_name, &[issuance_opout.to_string()]);

    let result = validate_test_consignment(&path_a, None, None);
    assert_matches!(result, Err(Error::ConsignmentRejected { opouts }) if opouts == vec![opout_a.to_string()]);
    let result = validate_test_consignment(&path_b, None, None);
    assert_matches!(result, Err(Error::ConsignmentRejected { opouts }) if opouts == vec![burned_b.to_string()]);
}

/// A burn doesn't spend the allocations rejected by the asset's reject list: it selects other
/// inputs to make up for them, failing if there aren't enough.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn ifa_reject_list() {
    initialize();

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let list_name = "reject_burn.list";
    write_opouts_to_reject_list(list_name, &[]);
    let asset = party.issue_asset_ifa(
        Some(&[AMOUNT]),
        None,
        Some(format!("http://localhost:8140/lists/{list_name}")),
    );

    // the receiver gets two allocations, the first of which is then rejected
    let amount_rejected = 60;
    let amount_allowed = 40;
    let txid_rejected = send_and_settle(
        &mut party,
        &mut rcv_party,
        &asset.asset_id,
        Assignment::Fungible(amount_rejected),
    );
    send_and_settle(
        &mut party,
        &mut rcv_party,
        &asset.asset_id,
        Assignment::Fungible(amount_allowed),
    );
    let opouts = rcv_party.extract_opouts_from_transfer(&asset.asset_id, &txid_rejected);
    assert_eq!(opouts.len(), 1);
    write_opouts_to_reject_list(list_name, &[opouts[0].to_string()]);

    // a burn only the rejected allocation could cover fails
    let result = rcv_party.burn_result(&asset.asset_id, amount_allowed + 1, Some(BURN_REASON));
    assert_matches!(
        result,
        Err(Error::InsufficientAssignments { asset_id: ref t, .. }) if t == &asset.asset_id
    );

    // a burn the allowed allocation covers spends it, leaving the rejected one out
    let burn_amount = 30;
    let res = rcv_party.burn(&asset.asset_id, burn_amount, Some(BURN_REASON));
    mine(false);
    assert!(rcv_party.refresh_asset(&asset.asset_id));
    let transfers = rcv_party.list_transfers(Some(&asset.asset_id));
    let transfer = transfers.last().unwrap();
    assert_eq!(transfer.kind, TransferKind::Burn);
    assert_eq!(transfer.status, TransferStatus::Settled);
    assert_eq!(transfer.txid.as_ref().unwrap(), &res.txid);
    let mut amounts: Vec<u64> = rcv_party
        .list_unspents(false)
        .iter()
        .flat_map(|u| &u.rgb_allocations)
        .filter(|a| a.asset_id.as_deref() == Some(&asset.asset_id))
        .map(|a| a.assignment.main_amount())
        .collect();
    amounts.sort();
    assert_eq!(amounts, vec![amount_allowed - burn_amount, amount_rejected]);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
#[serial(evm)]
fn bfa_reject_list() {
    initialize();

    let token_contract = deploy_test_erc20("Bridged Token", "BRG", 18, 1_000_000);
    let bridge_contract = deploy_bridge(&token_contract.address);
    let reject_list_contract = deploy_reject_list();

    let mut party = get_funded_party!();

    // the reject list is empty, so nothing gets rejected, but it is still checked
    let asset = party.issue_asset_bfa(
        2,
        bridge_contract.address.clone(),
        Some(reject_list_contract.address.clone()),
    );
    mint_bfa_to_self(
        &mut party,
        &asset.asset_id,
        &token_contract,
        &bridge_contract,
        AMOUNT,
    );

    // burn
    party.create_utxos_default();
    let burn_amount = 199;
    let res = party.burn(&asset.asset_id, burn_amount, Some(BURN_REASON));
    mine(false);
    assert!(party.refresh_asset(&asset.asset_id));

    let remaining_after_burn = AMOUNT - burn_amount;
    let balance = party.get_asset_balance(&asset.asset_id);
    assert_eq!(
        balance,
        Balance {
            settled: remaining_after_burn,
            future: remaining_after_burn,
            spendable: remaining_after_burn,
        }
    );
    let transfers = party.list_transfers(Some(&asset.asset_id));
    let transfer = transfers
        .iter()
        .find(|t| t.txid.as_deref() == Some(res.txid.as_str()))
        .expect("burn transfer not found");
    assert_eq!(transfer.kind, TransferKind::Burn);
    assert_eq!(transfer.status, TransferStatus::Settled);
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
    let result = offline_party.wallet.burn(
        Online { id: 0 },
        s!(""),
        0,
        None,
        FEE_RATE,
        MIN_CONFIRMATIONS,
    );
    assert_matches!(result, Err(Error::Offline));
    let result = offline_party.wallet.burn_begin(
        Online { id: 0 },
        s!(""),
        0,
        None,
        FEE_RATE,
        MIN_CONFIRMATIONS,
        false,
    );
    assert_matches!(result, Err(Error::Offline));
    let result = offline_party.wallet.burn_end(Online { id: 0 }, s!(""));
    assert_matches!(result, Err(Error::Offline));

    // === online tests

    let mut party = get_funded_party!();

    let asset_ifa = party.issue_asset_ifa(None, None, None);

    // don't check burn input params (checked in _begin/_end sections below)

    // burn errors
    // - watch-only (_check_xprv)
    let mut wallet_wo = get_test_wallet(false, None);
    let online_wo = wallet_wo.go_online(test_go_online_options(None)).unwrap();
    let mut party_wo = party!(wallet_wo, online_wo);
    let result = party_wo.burn_result(&asset_ifa.asset_id, 10, None);
    assert_matches!(result, Err(Error::WatchOnly));

    // - wrong online
    let wrong_online = Online { id: 1 };

    // burn_begin input params
    // - check online is correct
    let good_online = party.online;
    party.online = wrong_online;
    let result = party.burn_begin_result(&asset_ifa.asset_id, 10, None);
    party.online = good_online;
    assert_matches!(result, Err(Error::CannotChangeOnline));
    // - invalid asset_id
    let result = party.burn_begin_result("malformed", 10, None);
    assert_matches!(result, Err(Error::AssetNotFound { asset_id: _ }));
    // - check zero burn amount
    let result = party.burn_begin_result(&asset_ifa.asset_id, 0, None);
    assert_matches!(result, Err(Error::NoBurnAmount));
    // - check burn_reason
    //   - not hex
    let result = party.burn_begin_result(&asset_ifa.asset_id, 10, Some("not-hex"));
    assert_matches!(result, Err(Error::InvalidBurnReason { details: _ }));
    //   - wrong length
    let result = party.burn_begin_result(&asset_ifa.asset_id, 10, Some("0011"));
    assert_matches!(result, Err(Error::InvalidBurnReason { details: _ }));
    // - check fee_rate
    //   - low
    let result = party.wallet.burn_begin(
        party.online,
        asset_ifa.asset_id.clone(),
        10,
        None,
        0,
        MIN_CONFIRMATIONS,
        false,
    );
    assert_matches!(result, Err(Error::InvalidFeeRate { details: m }) if m == FEE_MSG_LOW);
    //   - overflow
    let result = party.wallet.burn_begin(
        party.online,
        asset_ifa.asset_id.clone(),
        10,
        None,
        u64::MAX,
        MIN_CONFIRMATIONS,
        false,
    );
    assert_matches!(result, Err(Error::InvalidFeeRate { details: m }) if m == FEE_MSG_OVER);

    // burn_begin errors
    // - inexistent asset
    let result = party.burn_begin_result("rgb1nexistent", 10, None);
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
    let result = party_nia.burn_begin_result(&asset_ifa.asset_id, 10, None);
    assert_matches!(result, Err(Error::UnsupportedSchema { asset_schema: _ }));
    // - burn not supported (the match is exhaustive, so that a new schema has to be sorted)
    for schema in AssetSchema::iter() {
        match schema {
            AssetSchema::Ifa | AssetSchema::Bfa => continue,
            AssetSchema::Nia | AssetSchema::Uda | AssetSchema::Cfa => {}
        }
        let asset_id = party.issue_asset_of_schema(schema);
        let result = party.burn_result(&asset_id, 10, None);
        assert_matches!(result, Err(Error::UnsupportedBurn { asset_schema }) if asset_schema == schema);
    }
    // - burn zero amount
    let result = party.burn_begin_result(&asset_ifa.asset_id, 0, None);
    assert_matches!(result, Err(Error::NoBurnAmount));

    // burn_end input params
    let address = party.get_address();
    let unsigned_psbt = party
        .wallet
        .send_btc_begin(party.online, address, 1000, FEE_RATE, false, true)
        .unwrap();
    let signed_psbt = party.wallet.sign_psbt(unsigned_psbt, None).unwrap();
    // - check online is correct
    let good_online = party.online;
    party.online = wrong_online;
    let result = party.burn_end_result(&signed_psbt);
    party.online = good_online;
    assert_matches!(result, Err(Error::CannotChangeOnline));
    // - check signed_psbt is valid
    let result = party.burn_end_result("");
    assert_matches!(result, Err(Error::InvalidPsbt { details: _ }));

    // burn_end errors
    // - no prior burn_begin
    party.create_utxos(false, Some(1), None, FEE_RATE, None);
    let unsigned_psbt = party.burn_begin(&asset_ifa.asset_id, 10, None);
    let signed_psbt = party.wallet.sign_psbt(unsigned_psbt, None).unwrap();
    let psbt_txid = Psbt::from_str(&signed_psbt)
        .unwrap()
        .extract_tx()
        .unwrap()
        .compute_txid()
        .to_string();
    let mut party_2 = get_empty_party!();
    let result = party_2.burn_end_result(&signed_psbt);
    assert_matches!(result, Err(Error::UnknownTransfer { txid }) if txid == psbt_txid);
    // - PSBT of another operation
    party.create_utxos(false, Some(2), None, FEE_RATE, None);
    let asset_inflatable = party.issue_asset_ifa(None, Some(&[1]), None);
    let unsigned_psbt = party.inflate_begin(&asset_inflatable.asset_id, &[1]);
    let signed_psbt = party.wallet.sign_psbt(unsigned_psbt, None).unwrap();
    let txid = Psbt::from_str(&signed_psbt)
        .unwrap()
        .unsigned_tx
        .compute_txid()
        .to_string();
    let result = party.burn_end_result(&signed_psbt);
    assert_matches!(result, Err(Error::WrongOperation { txid: t }) if t == txid);
}

#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn begin_end() {
    initialize();

    let mut party = get_funded_party!();
    let asset = party.issue_asset_ifa(None, None, None);

    // begin does not update backup_info with dry_run=true
    let bak_info_before = party.db_backup_info();
    let _res = party
        .wallet
        .burn_begin(
            party.online,
            asset.asset_id.clone(),
            AMOUNT,
            None,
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
        .burn_begin(
            party.online,
            asset.asset_id.clone(),
            AMOUNT,
            None,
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
    party.wallet.burn_end(party.online, signed_psbt).unwrap();
    let bak_info_after = party.db_backup_info();
    assert!(bak_info_after.last_operation_timestamp > bak_info_before.last_operation_timestamp);
}

/// when `dry_run` is `false`, `burn_begin` persists the operation to DB as `Initiated` before
/// `gen_consignments` has run, so `consignment_hash` starts out `None`; `burn_end` must still
/// complete and settle correctly
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn no_dry_run() {
    initialize();

    let mut party = get_funded_party!();
    let asset = party.issue_asset_ifa(None, None, None);

    let burn_amount = 199;
    let res = party
        .wallet
        .burn_begin(
            party.online,
            asset.asset_id.clone(),
            burn_amount,
            Some(BURN_REASON.to_string()),
            FEE_RATE,
            MIN_CONFIRMATIONS,
            false,
        )
        .unwrap();
    let batch_transfer_idx = res.batch_transfer_idx.unwrap();

    let signed_psbt = party.wallet.sign_psbt(res.psbt, None).unwrap();
    let end_res = party.wallet.burn_end(party.online, signed_psbt).unwrap();
    assert_eq!(end_res.batch_transfer_idx, batch_transfer_idx);

    // settle
    mine(false);
    assert!(party.refresh_asset(&asset.asset_id));

    let burn_change = AMOUNT - burn_amount;
    let balance = party.get_asset_balance(&asset.asset_id);
    assert_eq!(
        balance,
        Balance {
            settled: burn_change,
            future: burn_change,
            spendable: burn_change,
        }
    );

    let transfers = party.list_transfers(Some(&asset.asset_id));
    let transfer = transfers.last().unwrap();
    assert_eq!(transfer.status, TransferStatus::Settled);
    assert_eq!(transfer.kind, TransferKind::Burn);
    assert_eq!(transfer.txid.as_ref().unwrap(), &end_res.txid);
    assert!(transfer.consignment_path.is_some());

    // the consignment_hash backfill in update_or_save_transfers must have populated the DB row
    // even though the file didn't exist yet when burn_begin (dry_run=false) first persisted it
    let asset_transfer = party
        .db_asset_transfers_filtered(batch_transfer_idx)
        .into_iter()
        .find(|a| a.asset_id.as_deref() == Some(asset.asset_id.as_str()))
        .unwrap();
    let db_transfer = party
        .db_transfers_filtered(asset_transfer.idx)
        .into_iter()
        .next()
        .unwrap();
    assert!(db_transfer.consignment_hash.is_some());
}

/// A burn ended again (e.g. retried after a crash) is completed only while it's still
/// initiated: one that has failed or already been ended must not be broadcast again nor have its
/// status changed.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn end_after_fail_or_end() {
    initialize();

    let mut party = get_funded_party!();
    let asset = party.issue_asset_ifa(None, None, None);

    // begin a burn and sign its PSBT
    let begin = |party: &mut SinglesigParty| {
        let res = party
            .wallet
            .burn_begin(
                party.online,
                asset.asset_id.clone(),
                AMOUNT,
                None,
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

    // a failed burn is not ended
    let (batch_transfer_idx, txid, signed_psbt) = begin(&mut party);
    assert!(party.fail_transfers_single(batch_transfer_idx));
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::Failed));
    let result = party.burn_end_result(&signed_psbt);
    assert_matches!(result, Err(Error::CannotEndTransfer { txid: t }) if t == txid);
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::Failed));

    // a deleted burn cannot be ended
    assert!(party.delete_transfers(Some(batch_transfer_idx), false));
    let result = party.burn_end_result(&signed_psbt);
    assert_matches!(result, Err(Error::CannotEndTransfer { txid: t }) if t == txid);

    // an ended burn is not ended again
    let (_, txid, signed_psbt) = begin(&mut party);
    party.burn_end_result(&signed_psbt).unwrap();
    mine(false);
    party.wait_for_transfer_status_sender(None, &txid, TransferStatus::Settled);
    let result = party.burn_end_result(&signed_psbt);
    assert_matches!(result, Err(Error::CannotEndTransfer { txid: t }) if t == txid);
    assert!(party.check_test_transfer_status_sender(&txid, TransferStatus::Settled));
}
