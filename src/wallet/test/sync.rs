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

/// The funder replaces (RBF) a TX paying a colored address after the wallet synced it, and the
/// replacement pays elsewhere: the wallet drops the output the replaced TX paid.
#[cfg(feature = "electrum")]
#[test]
#[serial]
fn receive_replaced_by_tx_paying_elsewhere() {
    let (mut party, received, _) = received_then_replaced(false);

    assert!(party.db_txo(&received).is_none());
    assert!(!bdk_has_unspent(&party, &received));
    party.go_online_result(false, None).unwrap();
}

/// The replacement pays the same colored address: the wallet drops the replaced output and keeps
/// the new one.
#[cfg(feature = "electrum")]
#[test]
#[serial]
fn receive_replaced_by_tx_paying_same_address() {
    let (mut party, received, replacement) = received_then_replaced(true);

    assert!(party.db_txo(&received).is_none());
    let new = Outpoint {
        txid: replacement,
        vout: 0,
    };
    let txo = party.db_txo(&new).expect("the replacement's output");
    assert!(txo.exists && !txo.spent);
    party.go_online_result(false, None).unwrap();
}
