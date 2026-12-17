use super::*;

/// What a wallet has saved: its transfer directories, the records of the tables an operation
/// writes to and the time of its last operation.
#[derive(Debug, PartialEq)]
struct Saved {
    transfer_dirs: BTreeSet<OsString>,
    batch_transfers: usize,
    asset_transfers: usize,
    transfers: usize,
    colorings: usize,
    txos: usize,
    reserved_txos: usize,
    wallet_transactions: usize,
    pending_witness_scripts: usize,
    last_operation_timestamp: String,
}

fn saved(party: &SinglesigParty) -> Saved {
    let transfer_dirs = fs::read_dir(party.wallet.get_transfers_dir())
        .map(|entries| entries.map(|entry| entry.unwrap().file_name()).collect())
        .unwrap_or_default();
    Saved {
        transfer_dirs,
        batch_transfers: party.db_batch_transfers().len(),
        asset_transfers: party.db_asset_transfers().len(),
        transfers: party.db_transfers().len(),
        colorings: party.db_colorings().len(),
        txos: party.db_txos().len(),
        reserved_txos: party.db_reserved_txos().len(),
        wallet_transactions: party.db_wallet_transactions().len(),
        pending_witness_scripts: party.db_pending_witness_scripts().len(),
        last_operation_timestamp: party.db_backup_info().last_operation_timestamp,
    }
}

// check that the operation whose PSBT is given, begun as a dry run, saved nothing and that it
// cannot be ended, which saves nothing either
fn check_nothing_saved<T: std::fmt::Debug>(
    party: &mut SinglesigParty,
    before: &Saved,
    unsigned_psbt: &str,
    end: impl FnOnce(&mut Wallet, Online, String) -> Result<T, Error>,
) {
    assert_eq!(&saved(party), before);
    let signed_psbt = party
        .wallet
        .sign_psbt(unsigned_psbt.to_string(), None)
        .unwrap();
    let psbt_txid = psbt_txid(&signed_psbt);
    let result = end(&mut party.wallet, party.online, signed_psbt);
    assert_matches!(result, Err(Error::UnknownTransfer { txid }) if txid == psbt_txid);
    assert_eq!(&saved(party), before);
}

fn psbt_inputs(psbt: &str) -> BTreeSet<BdkOutPoint> {
    Psbt::from_str(psbt)
        .unwrap()
        .unsigned_tx
        .input
        .iter()
        .map(|i| i.previous_output)
        .collect()
}

/// An operation begun as a dry run only tells that it can be prepared: it saves nothing, on disk
/// or in the DB, reserves no input and cannot be ended. Each operation is then begun again, not as
/// a dry run, which spends the inputs its dry run selected, and ended (the send) or dropped (the
/// other operations, so that the next one begins from the same wallet state).
#[test]
#[parallel]
fn saves_nothing() {
    initialize();

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // an asset with inflation rights and the link right, and the contract replacing it
    let asset = party
        .wallet
        .issue_asset_ifa(
            Some(TICKER.to_string()),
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
    let asset_id = asset.asset_id.clone();

    // inflation
    let inflate_begin = |party: &mut SinglesigParty, dry_run| {
        party
            .wallet
            .inflate_begin(
                party.online,
                asset_id.clone(),
                vec![AMOUNT_SMALL],
                FEE_RATE,
                MIN_CONFIRMATIONS,
                dry_run,
            )
            .unwrap()
    };
    let before = saved(&party);
    let res = inflate_begin(&mut party, true);
    assert!(res.batch_transfer_idx.is_none());
    assert!(res.details.fascia_path.is_none());
    check_nothing_saved(&mut party, &before, &res.psbt, Wallet::inflate_end);
    let begun = inflate_begin(&mut party, false);
    assert_eq!(psbt_inputs(&begun.psbt), psbt_inputs(&res.psbt));
    assert!(party.fail_transfers_single(begun.batch_transfer_idx.unwrap()));

    // burn
    let burn_begin = |party: &mut SinglesigParty, dry_run| {
        party
            .wallet
            .burn_begin(
                party.online,
                asset_id.clone(),
                AMOUNT_SMALL,
                None,
                FEE_RATE,
                MIN_CONFIRMATIONS,
                dry_run,
            )
            .unwrap()
    };
    let before = saved(&party);
    let res = burn_begin(&mut party, true);
    assert!(res.batch_transfer_idx.is_none());
    assert!(res.details.fascia_path.is_none());
    check_nothing_saved(&mut party, &before, &res.psbt, Wallet::burn_end);
    let begun = burn_begin(&mut party, false);
    assert_eq!(psbt_inputs(&begun.psbt), psbt_inputs(&res.psbt));
    assert!(party.fail_transfers_single(begun.batch_transfer_idx.unwrap()));

    // link
    let link_begin = |party: &mut SinglesigParty, dry_run| {
        party
            .wallet
            .link_begin(
                party.online,
                asset_id.clone(),
                replacement.asset_id.clone(),
                FEE_RATE,
                MIN_CONFIRMATIONS,
                false,
                dry_run,
            )
            .unwrap()
    };
    let before = saved(&party);
    let res = link_begin(&mut party, true);
    assert!(res.batch_transfer_idx.is_none());
    assert!(res.details.fascia_path.is_none());
    check_nothing_saved(&mut party, &before, &res.psbt, Wallet::link_end);
    let begun = link_begin(&mut party, false);
    assert_eq!(psbt_inputs(&begun.psbt), psbt_inputs(&res.psbt));
    assert!(party.fail_transfers_single(begun.batch_transfer_idx.unwrap()));

    // UTXO creation
    let create_utxos_begin = |party: &mut SinglesigParty, dry_run| {
        party
            .wallet
            .create_utxos_begin(party.online, false, Some(1), None, FEE_RATE, false, dry_run)
            .unwrap()
    };
    let before = saved(&party);
    let unsigned_psbt = create_utxos_begin(&mut party, true);
    check_nothing_saved(
        &mut party,
        &before,
        &unsigned_psbt,
        Wallet::create_utxos_end,
    );
    let begun = create_utxos_begin(&mut party, false);
    assert_eq!(psbt_inputs(&begun), psbt_inputs(&unsigned_psbt));
    party.abort_pending_vanilla_tx(&psbt_txid(&begun));

    // BTC send, whose input selection is not deterministic: the dry run and the operation select
    // the same inputs as the wallet has a single vanilla UTXO
    assert_eq!(party.list_unspents_vanilla(Some(0)).len(), 1);
    let address = rcv_party.get_address();
    let send_btc_begin = |party: &mut SinglesigParty, dry_run| {
        party
            .wallet
            .send_btc_begin(
                party.online,
                address.clone(),
                1000,
                FEE_RATE,
                false,
                dry_run,
            )
            .unwrap()
    };
    let before = saved(&party);
    let unsigned_psbt = send_btc_begin(&mut party, true);
    check_nothing_saved(&mut party, &before, &unsigned_psbt, Wallet::send_btc_end);
    let begun = send_btc_begin(&mut party, false);
    assert_eq!(psbt_inputs(&begun), psbt_inputs(&unsigned_psbt));
    party.abort_pending_vanilla_tx(&psbt_txid(&begun));

    // drain
    let drain_to_begin = |party: &mut SinglesigParty, dry_run| {
        party
            .wallet
            .drain_to_begin(party.online, address.clone(), FEE_RATE, dry_run)
            .unwrap()
    };
    let before = saved(&party);
    let unsigned_psbt = drain_to_begin(&mut party, true);
    check_nothing_saved(&mut party, &before, &unsigned_psbt, Wallet::drain_to_end);
    let begun = drain_to_begin(&mut party, false);
    assert_eq!(psbt_inputs(&begun), psbt_inputs(&unsigned_psbt));
    party.abort_pending_vanilla_tx(&psbt_txid(&begun));

    // send
    let receive_data = rcv_party.blind_receive();
    let recipient_map =
        blind_recipient_map(&asset_id, &receive_data, Assignment::Fungible(AMOUNT_SMALL));
    let send_begin = |party: &mut SinglesigParty, dry_run| {
        party
            .wallet
            .send_begin(
                party.online,
                recipient_map.clone(),
                false,
                FEE_RATE,
                MIN_CONFIRMATIONS,
                default_send_expiration(),
                Some(PROXY_ENDPOINT.clone()),
                dry_run,
            )
            .unwrap()
    };
    let before = saved(&party);
    let res = send_begin(&mut party, true);
    assert!(res.batch_transfer_idx.is_none());
    assert!(res.details.fascia_path.is_none());
    check_nothing_saved(&mut party, &before, &res.psbt, Wallet::send_end);
    let begun = send_begin(&mut party, false);
    assert_eq!(psbt_inputs(&begun.psbt), psbt_inputs(&res.psbt));
    let signed_psbt = party.wallet.sign_psbt(begun.psbt, None).unwrap();
    let res = party.wallet.send_end(party.online, signed_psbt).unwrap();
    assert_eq!(Some(res.batch_transfer_idx), begun.batch_transfer_idx);
}
