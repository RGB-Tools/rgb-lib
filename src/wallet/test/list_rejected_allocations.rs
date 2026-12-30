use super::*;

fn list(party: &SinglesigParty, asset_id: &str) -> Vec<RejectedAllocation> {
    list_result(party, asset_id).unwrap()
}

fn list_result(party: &SinglesigParty, asset_id: &str) -> Result<Vec<RejectedAllocation>, Error> {
    party
        .wallet
        .list_rejected_allocations(party.online, asset_id.to_string())
}

/// The settled allocations of the asset, as the method should return them.
fn allocations(party: &mut SinglesigParty, asset_id: &str) -> Vec<RejectedAllocation> {
    party
        .list_unspents(true)
        .into_iter()
        .flat_map(|u| {
            let outpoint = u.utxo.outpoint;
            u.rgb_allocations
                .into_iter()
                .filter(|a| a.asset_id.as_deref() == Some(asset_id))
                .map(move |a| RejectedAllocation {
                    outpoint: outpoint.clone(),
                    assignment: a.assignment,
                })
        })
        .collect()
}

fn recipient(receive_data: &ReceiveData, amount: u64, witness: bool) -> Recipient {
    Recipient {
        assignment: Assignment::Fungible(amount),
        recipient_id: receive_data.recipient_id.clone(),
        public_key: Some(receive_data.public_key.clone()),
        expiration_timestamp: Some(receive_data.expiration_timestamp),
        encryption: Encryption::Optional,
        witness_data: witness.then_some(WitnessData {
            amount_sat: 1000,
            blinding: None,
        }),
        transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
    }
}

fn reject_list_url(list_name: &str) -> Option<String> {
    Some(format!("http://localhost:8140/lists/{list_name}"))
}

fn genesis_opout(party: &SinglesigParty, asset_id: &str) -> String {
    let opouts = party.extract_opouts_by_utxo(asset_id);
    assert_eq!(opouts.len(), 1);
    assert_eq!(opouts[0].1.len(), 1);
    opouts[0].1[0].0.to_string()
}

#[test]
#[parallel]
fn success() {
    initialize();

    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let list_name = "list_rejected_success.list";
    write_opouts_to_reject_list(list_name, &[]);
    let asset_id = party
        .issue_asset_ifa(Some(&[200]), Some(&[]), reject_list_url(list_name))
        .asset_id;
    let genesis = genesis_opout(&party, &asset_id);

    // an empty list rejects nothing
    assert_eq!(list(&party, &asset_id), vec![]);

    // issued allocation
    write_opouts_to_reject_list(list_name, std::slice::from_ref(&genesis));
    let issued = allocations(&mut party, &asset_id);
    assert_eq!(issued.len(), 1);
    assert_eq!(list(&party, &asset_id), issued);
    write_opouts_to_reject_list(list_name, &[]);

    // blind receive, witness receive and change
    let blind = rcv_party.blind_receive();
    let witness = rcv_party.witness_receive();
    let guard = stop_mining();
    let txid = party.send_retry(&HashMap::from([(
        asset_id.clone(),
        vec![recipient(&blind, 70, false), recipient(&witness, 30, true)],
    )]));
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(None);

    // pending allocations are not listed
    write_opouts_to_reject_list(list_name, std::slice::from_ref(&genesis));
    assert_eq!(list(&rcv_party, &asset_id), vec![]);
    drop(guard);

    mine(false);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(None);

    let change = allocations(&mut party, &asset_id);
    assert_eq!(change.len(), 1);
    assert_eq!(change[0].assignment, Assignment::Fungible(100));
    assert_eq!(change[0].outpoint.txid, txid);
    assert_eq!(list(&party, &asset_id), change);

    let received = allocations(&mut rcv_party, &asset_id);
    assert_eq!(received.len(), 2);
    let rejected = list(&rcv_party, &asset_id);
    assert_eq!(rejected.len(), 2);
    assert!(received.iter().all(|a| rejected.contains(a)));

    // balances still count them
    assert_eq!(rcv_party.get_asset_balance(&asset_id).spendable, 100);

    // an allowed opout shields its allocation only
    let blind_opout = rcv_party
        .extract_opouts_by_utxo(&asset_id)
        .into_iter()
        .flat_map(|(_, opouts)| opouts)
        .find(|(opout, state)| {
            Assignment::from_opout_and_state(*opout, state) == Assignment::Fungible(70)
        })
        .unwrap()
        .0;
    write_opouts_to_reject_list(list_name, &[genesis, format!("!{blind_opout}")]);
    let rejected = list(&rcv_party, &asset_id);
    assert_eq!(rejected.len(), 1);
    assert_eq!(rejected[0].assignment, Assignment::Fungible(30));
    assert_eq!(rejected[0].outpoint.txid, txid);
}

#[test]
#[parallel]
fn moved_to_change() {
    initialize();

    let mut party = get_funded_noutxo_party!();
    let mut rcv_party = get_funded_party!();
    party.create_utxos(false, Some(1), None, FEE_RATE, None);

    let list_name = "list_rejected_moved.list";
    write_opouts_to_reject_list(list_name, &[]);
    let nia_id = party.issue_asset_nia(None).asset_id;
    let ifa_id = party
        .issue_asset_ifa(Some(&[200]), Some(&[]), reject_list_url(list_name))
        .asset_id;
    let genesis = genesis_opout(&party, &ifa_id);
    write_opouts_to_reject_list(list_name, &[genesis]);

    let before = list(&party, &ifa_id);
    assert_eq!(before.len(), 1);
    assert_eq!(
        before[0].outpoint,
        allocations(&mut party, &nia_id)[0].outpoint
    );

    // sending the other asset on the UTXO moves the rejected allocation
    party.create_utxos(false, Some(1), None, FEE_RATE, None);
    let receive_data = rcv_party.blind_receive();
    party.send_retry(&HashMap::from([(
        nia_id,
        vec![recipient(&receive_data, 10, false)],
    )]));
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(None);
    mine(false);
    rcv_party.wait_for_refresh(None);
    party.wait_for_refresh(None);

    let after = list(&party, &ifa_id);
    assert_eq!(after, allocations(&mut party, &ifa_id));
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].assignment, before[0].assignment);
    assert_ne!(after[0].outpoint, before[0].outpoint);
}

#[test]
#[parallel]
fn no_reject_list() {
    initialize();

    let mut party = get_funded_party!();

    let nia_id = party.issue_asset_nia(None).asset_id;
    assert_eq!(list(&party, &nia_id), vec![]);

    let ifa_id = party.issue_asset_ifa(None, None, None).asset_id;
    assert_eq!(list(&party, &ifa_id), vec![]);
}

#[test]
#[parallel]
fn fail() {
    initialize();

    let mut party = get_funded_party!();

    // unknown asset
    assert_matches!(
        list_result(&party, "rgb1inexistent"),
        Err(Error::AssetNotFound { .. })
    );

    // a list that can't be read
    let list_name = "list_rejected_fail.list";
    write_opouts_to_reject_list(list_name, &[]);
    let asset_id = party
        .issue_asset_ifa(None, None, reject_list_url(list_name))
        .asset_id;
    fs::remove_file(PathBuf::from(join_with_sep(&LISTS_DIR_PARTS)).join(list_name)).unwrap();
    assert_matches!(
        list_result(&party, &asset_id),
        Err(Error::RejectListService { .. })
    );
}
