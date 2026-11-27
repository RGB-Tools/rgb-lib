//! Logical dump and restore of the wallet database.
//!
//! The backup archive embeds a JSON dump of every table, so a Postgres wallet can be restored
//! without `pg_dump`. Tables are inserted in dependency order, because the relational tables have
//! foreign keys. RGB storage tables and BDK tables have none.

use super::*;
#[cfg(feature = "postgres")]
use sea_orm::IntoActiveModel;

use super::entities::{
    asset, asset_transfer, backup_info, batch_transfer, bdk_anchor, bdk_block,
    bdk_descriptor_last_revealed, bdk_tx, bdk_txout, bdk_wallet as bdk_wallet_entity,
    bdk_wallet_locked_outpoint, coloring, invoice, media, pending_witness_script, reserved_txo,
    rgb_aluvm_lib, rgb_assignment, rgb_bundle, rgb_bundle_contract, rgb_bundle_witness,
    rgb_genesis, rgb_global_state, rgb_invalid_op, rgb_op_bundle, rgb_op_input, rgb_outpoint_opout,
    rgb_schema, rgb_schema_type_lib, rgb_secret_seal, rgb_secret_seal_opout, rgb_type_lib,
    rgb_witness, rgb_witness_ord, token, token_media, transfer, transfer_transport_endpoint,
    transport_endpoint, txo, wallet_transaction,
};

pub(crate) const DUMP_FILE: &str = "db_dump.json";

macro_rules! dump_tables {
    ($($name:literal => $entity:ty),+ $(,)?) => {
        /// Serialize every table to a JSON object keyed by table name.
        pub(crate) fn dump(txn: &DbTxn) -> Result<serde_json::Value, Error> {
            let mut tables = serde_json::Map::new();
            $(
                let rows = block_on(<$entity as EntityTrait>::find().all(txn.inner()))?;
                tables.insert(
                    $name.to_string(),
                    serde_json::to_value(rows).map_err(InternalError::from)?,
                );
            )+
            Ok(serde_json::Value::Object(tables))
        }

        /// Insert a dump into an empty schema, in dependency order.
        #[cfg(feature = "postgres")]
        pub(crate) fn restore(txn: &DbTxn, dump: &serde_json::Value) -> Result<(), Error> {
            let has_data = !block_on(bdk_wallet_entity::Entity::find().all(txn.inner()))?.is_empty()
                || !block_on(asset::Entity::find().all(txn.inner()))?.is_empty();
            if has_data {
                return Err(Error::Internal {
                    details: "cannot restore into a schema that already holds a wallet".to_string(),
                });
            }
            $(
                if let Some(value) = dump.get($name) {
                    let models: Vec<<$entity as EntityTrait>::Model> =
                        serde_json::from_value(value.clone()).map_err(InternalError::from)?;
                    for model in models {
                        block_on(
                            <$entity as EntityTrait>::insert(model.into_active_model())
                                .exec(txn.inner()),
                        )?;
                    }
                }
            )+
            // explicit ids do not advance Postgres sequences: move them past the restored rows
            #[cfg(feature = "postgres")]
            for table in [
                "media",
                "asset",
                "batch_transfer",
                "asset_transfer",
                "invoice",
                "transfer",
                "txo",
                "coloring",
                "transport_endpoint",
                "transfer_transport_endpoint",
                "wallet_transaction",
                "reserved_txo",
                "token",
                "token_media",
                "pending_witness_script",
                "backup_info",
                "rgb_schema",
                "rgb_type_lib",
                "rgb_aluvm_lib",
                "rgb_schema_type_lib",
                "rgb_genesis",
                "rgb_bundle",
                "rgb_bundle_contract",
                "rgb_bundle_witness",
                "rgb_op_bundle",
                "rgb_op_input",
                "rgb_witness",
                "rgb_witness_ord",
                "rgb_secret_seal",
                "rgb_secret_seal_opout",
                "rgb_outpoint_opout",
                "rgb_assignment",
                "rgb_invalid_op",
                "rgb_global_state",
                "bdk_block",
                "bdk_tx",
                "bdk_txout",
                "bdk_anchor",
                "bdk_wallet_locked_outpoint",
                "bdk_descriptor_last_revealed",
            ] {
                let sql = format!(
                    "SELECT setval(pg_get_serial_sequence('{table}', 'idx'), \
                     COALESCE((SELECT MAX(idx) FROM \"{table}\"), 1), \
                     (SELECT COUNT(*) > 0 FROM \"{table}\"))"
                );
                block_on(txn.inner().query_one_raw(Statement::from_string(
                    DbBackend::Postgres,
                    sql,
                )))?;
            }
            Ok(())
        }
    };
}

dump_tables!(
    "media" => media::Entity,
    "asset" => asset::Entity,

    "batch_transfer" => batch_transfer::Entity,
    "asset_transfer" => asset_transfer::Entity,
    "invoice" => invoice::Entity,
    "transfer" => transfer::Entity,
    "txo" => txo::Entity,
    "coloring" => coloring::Entity,
    "transport_endpoint" => transport_endpoint::Entity,
    "transfer_transport_endpoint" => transfer_transport_endpoint::Entity,
    "wallet_transaction" => wallet_transaction::Entity,
    "reserved_txo" => reserved_txo::Entity,
    "token" => token::Entity,
    "token_media" => token_media::Entity,
    "pending_witness_script" => pending_witness_script::Entity,
    "backup_info" => backup_info::Entity,
    "rgb_schema" => rgb_schema::Entity,
    "rgb_type_lib" => rgb_type_lib::Entity,
    "rgb_aluvm_lib" => rgb_aluvm_lib::Entity,
    "rgb_schema_type_lib" => rgb_schema_type_lib::Entity,
    "rgb_genesis" => rgb_genesis::Entity,
    "rgb_bundle" => rgb_bundle::Entity,
    "rgb_bundle_contract" => rgb_bundle_contract::Entity,
    "rgb_bundle_witness" => rgb_bundle_witness::Entity,
    "rgb_op_bundle" => rgb_op_bundle::Entity,
    "rgb_op_input" => rgb_op_input::Entity,
    "rgb_witness" => rgb_witness::Entity,
    "rgb_witness_ord" => rgb_witness_ord::Entity,
    "rgb_secret_seal" => rgb_secret_seal::Entity,
    "rgb_secret_seal_opout" => rgb_secret_seal_opout::Entity,
    "rgb_outpoint_opout" => rgb_outpoint_opout::Entity,
    "rgb_assignment" => rgb_assignment::Entity,
    "rgb_invalid_op" => rgb_invalid_op::Entity,
    "rgb_global_state" => rgb_global_state::Entity,
    "bdk_wallet" => bdk_wallet_entity::Entity,
    "bdk_block" => bdk_block::Entity,
    "bdk_tx" => bdk_tx::Entity,
    "bdk_txout" => bdk_txout::Entity,
    "bdk_anchor" => bdk_anchor::Entity,
    "bdk_wallet_locked_outpoint" => bdk_wallet_locked_outpoint::Entity,
    "bdk_descriptor_last_revealed" => bdk_descriptor_last_revealed::Entity,
);
