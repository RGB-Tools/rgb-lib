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

/// A sync right after the wallet broadcast a TX, before the indexer reports it, keeps the TX: only
/// the unconfirmed TXs paying the wallet from outside are expected to be reported.
#[cfg(feature = "electrum")]
#[test]
#[serial]
fn own_tx_not_indexed_yet_kept() {
    initialize();
    let mut party = get_funded_party!();
    let address = miner_cli(&["getnewaddress"]);
    let unsigned_psbt = party
        .wallet
        .send_btc_begin(party.online, address, 1000, FEE_RATE, false, false)
        .unwrap();
    let signed_psbt = party.wallet.sign_psbt(unsigned_psbt, None).unwrap();
    let tx = Psbt::from_str(&signed_psbt).unwrap().extract_tx().unwrap();
    let txid = tx.compute_txid();

    // applied as the wallet does after a broadcast, but never broadcast, so no indexer reports it
    party
        .wallet
        .bdk_wallet_mut()
        .apply_unconfirmed_txs([(tx, now().unix_timestamp() as u64)]);
    party.sync_keychains(SyncStrategy::FastSync);
    party.sync_keychains(SyncStrategy::FullSync);
    assert!(party.wallet.bdk_wallet().get_tx(txid).is_some());
}
