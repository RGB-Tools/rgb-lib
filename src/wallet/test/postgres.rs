//! PostgreSQL wallet tests. `wallet_lifecycle_in_postgres` needs
//! `RGB_LIB_POSTGRES_URL` (e.g. `postgres://rgb@localhost:55432/rgbwallet`, with the password in
//! `PGPASSWORD`) and is skipped without it; `rejects_invalid_config` always runs.

use super::*;

fn pg_url() -> Option<String> {
    std::env::var("RGB_LIB_POSTGRES_URL")
        .ok()
        .filter(|url| !url.is_empty())
}

fn schema_name() -> String {
    format!("rgb_lib_test_{}", std::process::id())
}

fn drop_schema(url: &str, schema: &str) {
    let connection = block_on(sea_orm::Database::connect(url)).unwrap();
    block_on(sea_orm::ConnectionTrait::execute_unprepared(
        &connection,
        &format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"),
    ))
    .unwrap();
    block_on(connection.close()).unwrap();
}

fn count_rows(url: &str, schema: &str, table: &str) -> i64 {
    let connection = block_on(sea_orm::Database::connect(url)).unwrap();
    let statement = sea_orm::Statement::from_string(
        sea_orm::DbBackend::Postgres,
        format!("SELECT count(*) AS n FROM \"{schema}\".\"{table}\""),
    );
    let row = block_on(sea_orm::ConnectionTrait::query_one_raw(
        &connection,
        statement,
    ))
    .unwrap()
    .unwrap();
    let count = row.try_get("", "n").unwrap();
    block_on(connection.close()).unwrap();
    count
}

fn insert_high_quota_invoice(url: &str, schema: &str) {
    let connection = block_on(sea_orm::Database::connect(url)).unwrap();
    let statement = sea_orm::Statement::from_sql_and_values(
        sea_orm::DbBackend::Postgres,
        format!(
            "INSERT INTO \"{schema}\".invoice (quota, asset_id, deadline) VALUES ($1, NULL, 0)"
        ),
        [i64::from(u32::MAX).into()],
    );
    block_on(sea_orm::ConnectionTrait::execute_raw(
        &connection,
        statement,
    ))
    .unwrap();
    block_on(connection.close()).unwrap();
}

fn high_quota_invoice(url: &str, schema: &str) -> i64 {
    let connection = block_on(sea_orm::Database::connect(url)).unwrap();
    let row = block_on(sea_orm::ConnectionTrait::query_one_raw(
        &connection,
        sea_orm::Statement::from_string(
            sea_orm::DbBackend::Postgres,
            format!("SELECT quota FROM \"{schema}\".invoice"),
        ),
    ))
    .unwrap()
    .unwrap();
    let quota = row.try_get("", "quota").unwrap();
    block_on(connection.close()).unwrap();
    quota
}

fn wallet_data(data_dir: &str, url: &str, schema: &str) -> WalletData {
    WalletData {
        database_type: DatabaseType::Postgres(PostgresConfig {
            url: url.to_string(),
            schema: schema.to_string(),
        }),
        ..get_test_wallet_data(data_dir)
    }
}

#[test]
fn rejects_invalid_config() {
    let data_dir = PrivateDataDir::new();
    let keys = SinglesigKeys::from_keys(
        &generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot),
        None,
    );
    for (url, schema) in [
        ("", "rgb_lib_test"),
        ("postgres://rgb:rgb@localhost/rgbwallet", ""),
        (
            "postgres://rgb:rgb@localhost/rgbwallet",
            "bad; DROP SCHEMA public",
        ),
        ("postgres://rgb:rgb@localhost/rgbwallet", "rgb_lib_test"),
    ] {
        let res = Wallet::new(wallet_data(&data_dir.string(), url, schema), keys.clone());
        assert!(
            matches!(res, Err(Error::InvalidPostgresConfig { .. })),
            "expected invalid config for url={url:?} schema={schema:?}"
        );
    }
}

#[test]
fn wallet_lifecycle_in_postgres() {
    let Some(url) = pg_url() else {
        assert!(
            std::env::var("CI").is_err(),
            "RGB_LIB_POSTGRES_URL is required in CI"
        );
        eprintln!("RGB_LIB_POSTGRES_URL not set, skipping");
        return;
    };
    let schema = schema_name();
    drop_schema(&url, &schema);

    let data_dir = PrivateDataDir::new();
    let keys = SinglesigKeys::from_keys(
        &generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot),
        None,
    );
    let wdata = wallet_data(&data_dir.string(), &url, &schema);

    let mut wallet = Wallet::new(wdata.clone(), keys.clone()).unwrap();
    // both BDK and RGB state live in the wallet schema
    assert!(count_rows(&url, &schema, "bdk_wallet") >= 1);
    assert!(count_rows(&url, &schema, "rgb_schema") >= 1);
    let address = wallet.get_address().unwrap();
    assert!(!address.is_empty());
    assert!(
        wallet
            .list_assets(vec![])
            .unwrap()
            .nia
            .unwrap_or_default()
            .is_empty()
    );

    // a second writer on the same schema is rejected by the advisory lock
    match Wallet::new(wdata.clone(), keys.clone()) {
        Err(Error::WalletInUse { schema: s }) => assert_eq!(s, schema),
        Ok(_) => panic!("expected WalletInUse, got a second wallet"),
        Err(e) => panic!("expected WalletInUse, got {e}"),
    }

    let backup_path = data_dir.sub_path("backup.rgb-lib_backup");
    // a quota above i32::MAX must survive the BIGINT column and the logical dump
    insert_high_quota_invoice(&url, &schema);
    assert_eq!(high_quota_invoice(&url, &schema), i64::from(u32::MAX));
    wallet
        .backup(&backup_path.to_string_lossy(), "password")
        .unwrap();

    // the lock is released with the wallet, so it reopens with its state: the next address
    // differs, a fresh empty database would hand out the first one again
    drop(wallet);
    let mut wallet = Wallet::new(wdata, keys.clone()).unwrap();
    assert_ne!(wallet.get_address().unwrap(), address);
    assert_eq!(
        wallet.get_wallet_data().bitcoin_network,
        BitcoinNetwork::Regtest
    );
    drop(wallet);

    // restore the backup into an empty schema and reopen it through the manifest
    drop_schema(&url, &schema);
    let restore_dir = PrivateDataDir::new();
    restore_backup(
        &backup_path.to_string_lossy(),
        "password",
        &restore_dir.string(),
    )
    .unwrap();
    let mut restored = Wallet::load(&restore_dir.string(), &keys.master_fingerprint, None).unwrap();
    let restored_address = restored.get_address().unwrap();
    assert_ne!(restored_address, address);
    assert!(count_rows(&url, &schema, "bdk_wallet") >= 1);
    assert!(count_rows(&url, &schema, "rgb_schema") >= 1);
    assert_eq!(high_quota_invoice(&url, &schema), i64::from(u32::MAX));

    drop(restored);
    drop_schema(&url, &schema);
}

/// A funded, online wallet whose state lives in its own Postgres schema.
#[cfg(feature = "electrum")]
fn postgres_party(url: &str, schema: &str) -> SinglesigParty {
    let keys = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot);
    let wallet_keys = SinglesigKeys::from_keys(&keys, None);
    let mut wallet = Wallet::new(
        wallet_data(&get_test_data_dir_string(), url, schema),
        wallet_keys,
    )
    .unwrap();
    // no EVM chain in this test: the wallet only handles NIA
    let mut online_options = test_go_online_options(None);
    online_options.evm_chains.clear();
    let online = wallet.go_online(online_options).unwrap();
    let mut party = party!(wallet, online);
    fund_wallet(party.get_address());
    party.create_utxos_default();
    party
}

/// A funded, online SQLite wallet, for cross-backend transfers.
#[cfg(feature = "electrum")]
fn sqlite_party() -> SinglesigParty {
    let keys = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot);
    let wallet_keys = SinglesigKeys::from_keys(&keys, None);
    let mut wallet = get_test_wallet_raw(&wallet_keys, None, BitcoinNetwork::Regtest);
    // no EVM chain in this test: the wallet only handles NIA
    let mut online_options = test_go_online_options(None);
    online_options.evm_chains.clear();
    let online = wallet.go_online(online_options).unwrap();
    let mut party = party!(wallet, online);
    fund_wallet(party.get_address());
    party.create_utxos_default();
    party
}

/// Send an asset online and wait for both sides to settle.
#[cfg(feature = "electrum")]
fn send_and_settle(
    sender: &mut SinglesigParty,
    receiver: &mut SinglesigParty,
    asset_id: &str,
    amount: u64,
    quota: Option<u32>,
) {
    let receive_data = receiver
        .wallet
        .blind_receive(
            Some(receiver.online),
            None,
            Assignment::Any,
            default_rcv_expiration(),
            TRANSPORT_ENDPOINTS.clone(),
            MIN_CONFIRMATIONS,
            None,
            quota,
        )
        .unwrap();
    let recipient_map = HashMap::from([(
        asset_id.to_string(),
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
    let txid = sender.send(recipient_map, FEE_RATE, None).txid;
    assert!(!txid.is_empty());

    receiver.wait_for_refresh(None);
    sender.wait_for_refresh(Some(asset_id));
    mine(false);
    receiver.wait_for_transfer_status_recipient(
        None,
        &receive_data.recipient_id,
        TransferStatus::Settled,
    );
    sender.wait_for_transfer_status_sender(Some(asset_id), &txid, TransferStatus::Settled);
}

/// Issue an asset in one Postgres wallet and transfer it between Postgres and SQLite wallets.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn online_issuance_and_transfer() {
    initialize();

    let Some(url) = pg_url() else {
        assert!(
            std::env::var("CI").is_err(),
            "RGB_LIB_POSTGRES_URL is required in CI"
        );
        eprintln!("RGB_LIB_POSTGRES_URL not set, skipping");
        return;
    };
    let issuer_schema = format!("{}_issuer", schema_name());
    let receiver_schema = format!("{}_receiver", schema_name());
    drop_schema(&url, &issuer_schema);
    drop_schema(&url, &receiver_schema);

    let mut party = postgres_party(&url, &issuer_schema);
    let mut rcv_party = postgres_party(&url, &receiver_schema);
    let mut sqlite_party = sqlite_party();

    // issue
    let amount: u64 = 66;
    let asset = party.issue_asset_nia(None);
    let transfers = party.list_transfers(Some(&asset.asset_id));
    assert_eq!(transfers.len(), 1);
    assert_eq!(transfers.first().unwrap().kind, TransferKind::Issuance);

    // Postgres -> Postgres
    send_and_settle(&mut party, &mut rcv_party, &asset.asset_id, amount, None);
    assert_eq!(rcv_party.get_asset_balance(&asset.asset_id).settled, amount);

    // Postgres -> SQLite
    let to_sqlite: u64 = 20;
    send_and_settle(
        &mut party,
        &mut sqlite_party,
        &asset.asset_id,
        to_sqlite,
        None,
    );
    assert_eq!(
        sqlite_party.get_asset_balance(&asset.asset_id).settled,
        to_sqlite
    );

    // SQLite -> Postgres, proving the state round-trips through both backends
    let to_postgres: u64 = 10;
    send_and_settle(
        &mut sqlite_party,
        &mut rcv_party,
        &asset.asset_id,
        to_postgres,
        None,
    );
    assert_eq!(
        sqlite_party.get_asset_balance(&asset.asset_id).settled,
        to_sqlite - to_postgres
    );
    assert_eq!(
        rcv_party.get_asset_balance(&asset.asset_id).settled,
        amount + to_postgres
    );
    assert_eq!(
        party.get_asset_balance(&asset.asset_id).settled,
        AMOUNT - amount - to_sqlite
    );

    // Postgres -> Postgres on a reusable invoice (quota 2), which must decode and settle
    let reuse_amount: u64 = 5;
    send_and_settle(
        &mut party,
        &mut rcv_party,
        &asset.asset_id,
        reuse_amount,
        Some(2),
    );
    assert_eq!(
        rcv_party.get_asset_balance(&asset.asset_id).settled,
        amount + to_postgres + reuse_amount
    );
    assert_eq!(
        party.get_asset_balance(&asset.asset_id).settled,
        AMOUNT - amount - to_sqlite - reuse_amount
    );

    // both wallets persisted the RGB state in their own Postgres schema
    assert!(count_rows(&url, &issuer_schema, "rgb_schema") >= 1);
    assert!(count_rows(&url, &receiver_schema, "rgb_schema") >= 1);

    drop(party);
    drop(rcv_party);
    drop(sqlite_party);
    drop_schema(&url, &issuer_schema);
    drop_schema(&url, &receiver_schema);
}
