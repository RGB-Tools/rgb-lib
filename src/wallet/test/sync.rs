use super::*;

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
    let result = offline_party.wallet.sync(
        Online { id: 0 },
        SyncOptions {
            keychain: SyncKeychain::Colored,
            strategy: SyncStrategy::FastSync,
        },
    );
    assert_matches!(result, Err(Error::Offline));

    // === online tests

    let sync_options = SyncOptions {
        keychain: SyncKeychain::Colored,
        strategy: SyncStrategy::FastSync,
    };

    // wallets
    let mut party = get_funded_party!();

    // sync input params
    // - check online is correct
    let wrong_online = Online { id: 1 };
    let good_online = party.online;
    party.online = wrong_online;
    let result = party.sync_result(sync_options);
    party.online = good_online;
    assert!(matches!(result, Err(Error::CannotChangeOnline)));
}

/// The payer replaces (RBF) a TX paying a colored address after the wallet synced it, and the
/// replacement pays elsewhere: the wallet drops the output the replaced TX paid.
#[cfg(feature = "electrum")]
#[test]
#[serial]
fn receive_replaced_by_tx_paying_elsewhere() {
    let (mut party, received, _) = received_then_replaced(false);

    assert!(party.listed_utxo(&received).is_none());
    // the colored balance, which comes from the BDK wallet, does not count it either
    let listed_sats: u64 = party
        .list_unspents(false)
        .iter()
        .filter(|u| u.utxo.colorable && u.utxo.exists)
        .map(|u| u.utxo.btc_amount)
        .sum();
    assert_eq!(party.get_btc_balance().colored.future, listed_sats);
    party.go_online_result(false, None).unwrap();
}

/// The replacement pays the same colored address: the wallet drops the replaced output and keeps
/// the new one.
#[cfg(feature = "electrum")]
#[test]
#[serial]
fn receive_replaced_by_tx_paying_same_address() {
    let (mut party, received, replacement) = received_then_replaced(true);

    assert!(party.listed_utxo(&received).is_none());
    let new = Outpoint {
        txid: replacement,
        vout: 0,
    };
    let utxo = party.listed_utxo(&new).expect("the replacement's output");
    assert!(utxo.exists);
    party.go_online_result(false, None).unwrap();
}

/// A sync with an indexer not reporting an unconfirmed TX the wallet broadcast keeps the TX and
/// its UTXOs: only the unconfirmed TXs paying the wallet from outside are expected to be reported,
/// as a sync right after a broadcast can run before the indexer reports the TX.
#[cfg(feature = "electrum")]
#[test]
#[serial]
fn own_tx_not_reported_kept() {
    initialize();
    let mut party = get_funded_noutxo_party!();
    // a TX spending from the vanilla keychain and paying the colored one
    party.create_utxos_default();
    let created: Vec<Outpoint> = party
        .list_unspents(false)
        .into_iter()
        .filter(|u| u.utxo.colorable)
        .map(|u| u.utxo.outpoint)
        .collect();
    let txid = created.first().expect("the created UTXOs").txid.clone();

    // the wallet moves to an indexer whose node, relaying blocks only, never gets the TX
    assert_eq!(get_tx_confirmations(ELECTRUM_BLOCKSONLY_URL, &txid), None);
    party.online = party.go_online(false, Some(ELECTRUM_BLOCKSONLY_URL));
    party.sync_keychains(SyncStrategy::FastSync);
    party.sync_keychains(SyncStrategy::FullSync);
    assert!(party.list_transactions().iter().any(|t| t.txid == txid));
    for outpoint in created {
        assert!(party.listed_utxo(&outpoint).expect("still listed").exists);
    }
}

/// The TX of a witness receive is not reported by the indexer anymore before confirming, then is
/// reported again: a fast sync sees it again and its UTXO exists again.
#[cfg(feature = "electrum")]
#[test]
#[serial]
fn receive_tx_reported_again() {
    initialize();
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();
    let asset = party.issue_asset_nia(None);

    // the recipient accepts the consignment and sees the unconfirmed TX paying the receive
    let receive_data = rcv_party.witness_receive();
    let txid = party.send_retry(&witness_recipient_map(
        &asset.asset_id,
        &receive_data,
        Assignment::Fungible(AMOUNT),
        1000,
    ));
    rcv_party.wait_for_refresh(None);
    let synced = || {
        rcv_party.sync_keychains(SyncStrategy::FastSync);
        rcv_party.listed_utxo_of_tx(&txid).unwrap().exists
    };
    assert!(wait_for_function(synced, 30, 500));

    // the wallet moves to an indexer whose node, relaying blocks only, never gets the TX. The
    // consistency check is skipped not to do its full scan, as the wallet fast syncs on its own
    assert_eq!(get_tx_confirmations(ELECTRUM_BLOCKSONLY_URL, &txid), None);
    rcv_party.online = rcv_party.go_online(true, Some(ELECTRUM_BLOCKSONLY_URL));
    rcv_party.sync_keychains(SyncStrategy::FastSync);
    assert!(!rcv_party.listed_utxo_of_tx(&txid).unwrap().exists);

    // back on the indexer reporting the TX
    rcv_party.online = rcv_party.go_online(true, None);
    let seen_again = || {
        rcv_party.sync_keychains(SyncStrategy::FastSync);
        rcv_party.listed_utxo_of_tx(&txid).unwrap().exists
    };
    assert!(wait_for_function(seen_again, 30, 1000));
}
