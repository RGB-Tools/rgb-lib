mod bdk;
pub(crate) mod dump;
pub(crate) mod entities;
pub(crate) mod rgb;

use super::*;

#[cfg(feature = "_online")]
use crate::database::entities::reserved_txo;
use crate::database::entities::{
    asset, asset_transfer, batch_transfer, coloring, media, pending_witness_script, prelude::*,
    transfer, transfer_transport_endpoint, transport_endpoint, txo, wallet_transaction,
};

/// Max number of values bound in a single `IN (...)` clause, well below SQLite's variable limit.
const SQL_IN_CHUNK_SIZE: usize = 500;

/// Convert a database integer to `u32`, failing on values the type cannot represent.
pub(crate) fn u32_from_db(value: i64, what: &str) -> Result<u32, Error> {
    u32::try_from(value).map_err(|_| Error::Internal {
        details: format!("corrupted data: {what} out of range ({value})"),
    })
}

/// Convert a database integer to `u16`, failing on values the type cannot represent.
pub(crate) fn u16_from_db(value: i32, what: &str) -> Result<u16, Error> {
    u16::try_from(value).map_err(|_| Error::Internal {
        details: format!("corrupted RGB data: {what} out of range ({value})"),
    })
}

/// Convert a database integer to `u8`, failing on values the type cannot represent.
pub(crate) fn u8_from_db(value: i16, what: &str) -> Result<u8, Error> {
    u8::try_from(value).map_err(|_| Error::Internal {
        details: format!("corrupted data: {what} out of range ({value})"),
    })
}

/// Run `query` on chunks of `idxs` (to be used in an `IN (...)` clause) and collect the results.
fn select_in_chunks<T>(
    idxs: &[i32],
    query: impl Fn(&[i32]) -> Result<Vec<T>, DbErr>,
) -> Result<Vec<T>, Error> {
    let mut rows = vec![];
    for chunk in idxs.chunks(SQL_IN_CHUNK_SIZE) {
        rows.extend(query(chunk)?);
    }
    Ok(rows)
}

#[derive(Debug, Clone)]
#[cfg(feature = "_online")]
pub(crate) struct DbAssetTransferData {
    pub(crate) asset_transfer: DbAssetTransfer,
    pub(crate) transfers: Vec<DbTransfer>,
}

impl DbBatchTransfer {
    pub(crate) fn get_asset_transfers(
        &self,
        asset_transfers: &[DbAssetTransfer],
    ) -> Vec<DbAssetTransfer> {
        asset_transfers
            .iter()
            .filter(|&t| t.batch_transfer_idx == self.idx)
            .cloned()
            .collect()
    }

    #[cfg(feature = "_online")]
    pub(crate) fn get_transfers(
        &self,
        asset_transfers: &[DbAssetTransfer],
        transfers: &[DbTransfer],
    ) -> Result<DbBatchTransferData, Error> {
        let asset_transfers = self.get_asset_transfers(asset_transfers);
        let mut asset_transfers_data = vec![];
        for asset_transfer in asset_transfers {
            let transfers: Vec<DbTransfer> = transfers
                .iter()
                .filter(|&t| asset_transfer.idx == t.asset_transfer_idx)
                .cloned()
                .collect();
            asset_transfers_data.push(DbAssetTransferData {
                asset_transfer,
                transfers,
            })
        }
        Ok(DbBatchTransferData {
            asset_transfers_data,
        })
    }

    #[cfg(feature = "_online")]
    pub(crate) fn get_incoming_transfer(
        &self,
        asset_transfers: &[DbAssetTransfer],
        transfers: &[DbTransfer],
    ) -> Result<(DbAssetTransfer, DbTransfer), Error> {
        let batch_transfer_data = self.get_transfers(asset_transfers, transfers)?;
        let asset_transfer_data = batch_transfer_data
            .asset_transfers_data
            .first() // incoming batch transfer has only one asset transfer
            .expect("asset transfer should be connected to a batch transfer");
        let transfer = asset_transfer_data
            .transfers
            .first() // incoming asset transfer has only one transfer
            .expect("transfer should be connected to an asset transfer");
        Ok((asset_transfer_data.asset_transfer.clone(), transfer.clone()))
    }

    pub(crate) fn failed(&self) -> bool {
        self.status.failed()
    }

    #[cfg(feature = "_online")]
    /// Whether the transfer was created before the proxy protocol v1.0 (sender proxy, signed
    /// ACKs, encryption): such a transfer has no operation key and, since the protocol keeps no
    /// backward compatibility, can no longer be completed through a proxy.
    pub(crate) fn is_legacy(&self) -> bool {
        self.operation_secret_key.is_none()
    }

    #[cfg(feature = "_online")]
    /// Whether the transfer has expired at `now`. Only operations with a counterparty (sends and
    /// receives) carry an expiration, which the public API requires; the ones without (burn,
    /// inflation) have none and never expire, as they are broadcast right away and wait for nobody.
    pub(crate) fn is_expired(&self, now: i64) -> bool {
        self.expiration.is_some_and(|expiration| expiration < now)
    }

    #[cfg(feature = "_online")]
    /// Whether the transfer expiration has passed at `now` by more than `margin` seconds, so it has
    /// passed for a counterparty whose clock is up to `margin` seconds behind this wallet's too.
    pub(crate) fn is_expired_with_margin(&self, now: i64, margin: u32) -> bool {
        self.expiration
            .is_some_and(|expiration| expiration.saturating_add(i64::from(margin)) < now)
    }

    #[cfg(feature = "_online")]
    pub(crate) fn waiting(&self) -> bool {
        self.status.waiting()
    }

    pub(crate) fn waiting_confirmations(&self) -> bool {
        self.status.waiting_confirmations()
    }

    #[cfg(feature = "_online")]
    pub(crate) fn is_fallible(&self) -> bool {
        self.status.is_fallible()
    }
}

#[derive(Debug, Clone)]
#[cfg(feature = "_online")]
pub(crate) struct DbBatchTransferData {
    pub(crate) asset_transfers_data: Vec<DbAssetTransferData>,
}

impl DbColoring {
    pub(crate) fn incoming(&self) -> bool {
        ColoringType::INCOMING.contains(&self.r#type)
    }
}

/// Transport endpoints grouped by transfer index.
pub(crate) type TransportEndpointsByTransfer =
    HashMap<i32, Vec<(DbTransferTransportEndpoint, DbTransportEndpoint)>>;

pub struct DbData {
    pub(crate) batch_transfers: Vec<DbBatchTransfer>,
    pub(crate) asset_transfers: Vec<DbAssetTransfer>,
    pub(crate) transfers: Vec<DbTransfer>,
    pub(crate) colorings: Vec<DbColoring>,
    pub(crate) txos: Vec<DbTxo>,
}

/// Group colorings by the asset transfer they belong to, each group ordered by index.
pub(crate) fn group_colorings_by_asset_transfer(
    colorings: Vec<DbColoring>,
) -> HashMap<i32, Vec<DbColoring>> {
    let mut colorings_by_asset_transfer: HashMap<i32, Vec<DbColoring>> = HashMap::new();
    for coloring in colorings {
        colorings_by_asset_transfer
            .entry(coloring.asset_transfer_idx)
            .or_default()
            .push(coloring);
    }
    colorings_by_asset_transfer
        .values_mut()
        .for_each(|c| c.sort_by_key(|c| c.idx));
    colorings_by_asset_transfer
}

impl DbTransfer {
    pub(crate) fn related_transfers(
        &self,
        asset_transfers: &[DbAssetTransfer],
        batch_transfers: &[DbBatchTransfer],
    ) -> (DbAssetTransfer, DbBatchTransfer) {
        let asset_transfer = asset_transfers
            .iter()
            .find(|t| t.idx == self.asset_transfer_idx)
            .expect("transfer should be connected to an asset transfer");
        let batch_transfer = batch_transfers
            .iter()
            .find(|t| t.idx == asset_transfer.batch_transfer_idx)
            .expect("asset transfer should be connected to a batch transfer");

        (asset_transfer.clone(), batch_transfer.clone())
    }

    #[cfg(feature = "_online")]
    pub(crate) fn uses_out_of_band_exchange(&self) -> bool {
        self.invoice_string
            .as_deref()
            .and_then(|s| RgbInvoice::from_str(s).ok())
            .map(|invoice| invoice.transports == vec![])
            .unwrap_or(false)
    }

    /// Whether this transfer is an invoice requesting a mint right of the asset with ID
    /// `asset_id`, given the asset ID of its asset transfer.
    pub(crate) fn requests_mint_right(
        &self,
        invoice_asset_id: Option<&str>,
        asset_id: &str,
    ) -> bool {
        self.requested_assignment == Some(Assignment::MintRight)
            && invoice_asset_id == Some(asset_id)
    }
}

/// The unpaid blind invoices, with their UTXO and asset transfer: incoming transfers waiting for
/// the counterparty without colorings yet. As an invoice is paid by a single allocation, each one
/// reserves a slot on its UTXO until it's paid (and its coloring counts instead) or fails, which
/// keeps counting it when its consignment's colorings get rolled back after an ACK.
fn unpaid_invoices<'a>(
    transfers: &'a [DbTransfer],
    asset_transfers: &'a [DbAssetTransfer],
    batch_transfers: &'a [DbBatchTransfer],
    colorings: &[DbColoring],
) -> impl Iterator<Item = (&'a Outpoint, &'a DbTransfer, DbAssetTransfer)> {
    let colored: HashSet<i32> = colorings.iter().map(|c| c.asset_transfer_idx).collect();
    transfers
        .iter()
        .filter_map(move |t| match &t.recipient_type {
            Some(RecipientTypeFull::Blind { unblinded_utxo }) => {
                let (at, bt) = t.related_transfers(asset_transfers, batch_transfers);
                (bt.incoming
                    && bt.status.waiting_counterparty()
                    && !colored.contains(&t.asset_transfer_idx))
                .then_some((unblinded_utxo, t, at))
            }
            _ => None,
        })
}

/// The number of unpaid blind invoices on each UTXO (see `unpaid_invoices`).
fn unpaid_invoice_utxos<'a>(
    transfers: &'a [DbTransfer],
    asset_transfers: &'a [DbAssetTransfer],
    batch_transfers: &'a [DbBatchTransfer],
    colorings: &[DbColoring],
) -> HashMap<&'a Outpoint, u32> {
    unpaid_invoices(transfers, asset_transfers, batch_transfers, colorings)
        .map(|(utxo, _, _)| utxo)
        .fold(HashMap::new(), |mut acc, utxo| {
            *acc.entry(utxo).or_insert(0) += 1;
            acc
        })
}

impl DbInvoice {
    /// Whether the reusable invoice can still receive transfers: until its deadline a transfer
    /// created before its expiration can still be discovered on its recipient proxies, so its
    /// blinded UTXO keeps room for it, its witness script stays watched and its proxies are asked
    /// for new transfers.
    pub(crate) fn live(&self, now: i64) -> bool {
        now < self.deadline
    }
}

impl DbTxo {
    pub(crate) fn outpoint(&self) -> Outpoint {
        Outpoint {
            txid: self.txid.to_string(),
            vout: u32::try_from(self.vout).expect("DB should contain a valid vout"),
        }
    }

    fn get_utxo_allocations(
        &self,
        colorings: &[DbColoring],
        asset_transfers: &[DbAssetTransfer],
        batch_transfers: &[DbBatchTransfer],
    ) -> Result<Vec<LocalRgbAllocation>, Error> {
        let utxo_colorings: Vec<&DbColoring> =
            colorings.iter().filter(|c| c.txo_idx == self.idx).collect();

        let mut allocations: Vec<LocalRgbAllocation> = vec![];
        utxo_colorings.iter().for_each(|c| {
            let asset_transfer: &DbAssetTransfer = asset_transfers
                .iter()
                .find(|t| t.idx == c.asset_transfer_idx)
                .expect("coloring should be connected to an asset transfer");
            let batch_transfer: &DbBatchTransfer = batch_transfers
                .iter()
                .find(|t| asset_transfer.batch_transfer_idx == t.idx)
                .expect("asset transfer should be connected to a batch transfer");

            allocations.push(LocalRgbAllocation {
                asset_id: asset_transfer.asset_id.clone(),
                assignment: c.assignment.clone(),
                status: batch_transfer.status,
                incoming: c.incoming(),
                txo_spent: self.spent,
            });
        });

        Ok(allocations)
    }
}

impl From<DbReservedTxo> for BdkOutPoint {
    fn from(r: DbReservedTxo) -> BdkOutPoint {
        BdkOutPoint::from_str(&format!("{}:{}", r.txid, r.vout))
            .expect("DB should contain a valid outpoint")
    }
}

impl From<DbTxo> for BdkOutPoint {
    fn from(x: DbTxo) -> BdkOutPoint {
        BdkOutPoint::from_str(&x.outpoint().to_string())
            .expect("DB should contain a valid outpoint")
    }
}

impl From<LocalOutput> for DbTxoActMod {
    fn from(x: LocalOutput) -> DbTxoActMod {
        DbTxoActMod {
            idx: ActiveValue::NotSet,
            txid: ActiveValue::Set(x.outpoint.txid.to_string()),
            vout: ActiveValue::Set(i64::from(x.outpoint.vout)),
            btc_amount: ActiveValue::Set(x.txout.value.to_sat().to_string()),
            spent: ActiveValue::Set(x.is_spent),
            exists: ActiveValue::Set(true),
            pending_witness: ActiveValue::Set(false),
        }
    }
}

pub struct RgbLibDatabase {
    connection: DatabaseConnection,
}

impl RgbLibDatabase {
    pub(crate) fn new(connection: DatabaseConnection) -> Self {
        Self { connection }
    }

    pub(crate) fn begin_transaction(&self) -> Result<DbTxn, Error> {
        Ok(DbTxn {
            txn: Some(block_on(self.connection.begin())?),
            on_commit: Mutex::new(Vec::new()),
        })
    }
}

pub struct DbTxn {
    txn: Option<DatabaseTransaction>,
    /// Callbacks run only if the transaction commits, to discard the crash-recovery copies of
    /// data the commit has just made durable.
    on_commit: Mutex<Vec<Box<dyn FnOnce() + Send>>>,
}

// required by the rgb-ops `RgbStore` trait (implemented on `&DbTxn`); the inner
// transaction is not `Debug`
impl std::fmt::Debug for DbTxn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DbTxn").finish_non_exhaustive()
    }
}

impl Drop for DbTxn {
    fn drop(&mut self) {
        if let Some(txn) = self.txn.take() {
            // run the rollback inside our runtime so the async
            // release has a tokio context (panics otherwise)
            let _ = block_on(txn.rollback());
        }
    }
}

impl DbTxn {
    fn inner(&self) -> &DatabaseTransaction {
        self.txn.as_ref().expect("txn already consumed")
    }

    /// Register a callback to run once this transaction has been durably committed.
    ///
    /// If the transaction is rolled back instead, the callback is dropped without running.
    pub(crate) fn on_commit(&self, f: impl FnOnce() + Send + 'static) {
        self.on_commit
            .lock()
            .expect("on_commit mutex is never poisoned")
            .push(Box::new(f));
    }

    /// Run `f` inside a savepoint of this transaction.
    ///
    /// If `f` succeeds its changes are kept (and become durable only once this transaction
    /// commits), otherwise they are rolled back without affecting the rest of this transaction.
    /// Callbacks registered by `f` are moved to this transaction on success and dropped otherwise.
    #[cfg(feature = "_online")]
    pub(crate) fn with_savepoint<T>(
        &self,
        f: impl FnOnce(&DbTxn) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let mut savepoint = DbTxn {
            txn: Some(block_on(self.inner().begin())?),
            on_commit: Mutex::new(Vec::new()),
        };
        // on error the savepoint is dropped, which rolls it back
        let res = f(&savepoint)?;
        let txn = savepoint.txn.take().expect("txn already consumed");
        block_on(txn.commit())?;
        let callbacks = std::mem::take(
            &mut *savepoint
                .on_commit
                .lock()
                .expect("on_commit mutex is never poisoned"),
        );
        self.on_commit
            .lock()
            .expect("on_commit mutex is never poisoned")
            .extend(callbacks);
        Ok(res)
    }

    pub(crate) fn commit(mut self) -> Result<(), Error> {
        let txn = self.txn.take().expect("txn already consumed");
        block_on(txn.commit())?;
        let callbacks = std::mem::take(
            &mut *self
                .on_commit
                .lock()
                .expect("on_commit mutex is never poisoned"),
        );
        for callback in callbacks {
            callback();
        }
        Ok(())
    }

    pub(crate) fn set_asset(&self, asset: DbAssetActMod) -> Result<i32, Error> {
        let res = block_on(Asset::insert(asset).exec(self.inner()))?;
        Ok(res.last_insert_id)
    }

    pub(crate) fn set_asset_transfer(
        &self,
        asset_transfer: DbAssetTransferActMod,
    ) -> Result<i32, Error> {
        let res = block_on(AssetTransfer::insert(asset_transfer).exec(self.inner()))?;
        Ok(res.last_insert_id)
    }

    pub(crate) fn set_backup_info(&self, backup_info: DbBackupInfoActMod) -> Result<i32, Error> {
        let res = block_on(BackupInfo::insert(backup_info).exec(self.inner()))?;
        Ok(res.last_insert_id)
    }

    pub(crate) fn set_batch_transfer(
        &self,
        mut batch_transfer: DbBatchTransferActMod,
    ) -> Result<i32, Error> {
        batch_transfer.updated_at = batch_transfer.created_at.clone();
        let res = block_on(BatchTransfer::insert(batch_transfer).exec(self.inner()))?;
        Ok(res.last_insert_id)
    }

    pub(crate) fn set_coloring(&self, coloring: DbColoringActMod) -> Result<i32, Error> {
        let res = block_on(Coloring::insert(coloring).exec(self.inner()))?;
        Ok(res.last_insert_id)
    }

    pub(crate) fn set_media(&self, media: DbMediaActMod) -> Result<i32, Error> {
        let res = block_on(Media::insert(media).exec(self.inner()))?;
        Ok(res.last_insert_id)
    }

    /// Watch a witness receive script, which may already be watched for another transfer to the
    /// same reusable invoice.
    pub(crate) fn set_pending_witness_script(
        &self,
        pending_witness_script: DbPendingWitnessScriptActMod,
    ) -> Result<(), Error> {
        let res = block_on(
            PendingWitnessScript::insert(pending_witness_script)
                .on_conflict(
                    sea_query::OnConflict::column(pending_witness_script::Column::Script)
                        .do_nothing()
                        .to_owned(),
                )
                .exec(self.inner()),
        );
        match res {
            Ok(_) | Err(DbErr::RecordNotInserted) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    pub(crate) fn set_invoice(&self, invoice: DbInvoiceActMod) -> Result<i32, Error> {
        let res = block_on(Invoice::insert(invoice).exec(self.inner()))?;
        Ok(res.last_insert_id)
    }

    #[cfg(feature = "_online")]
    pub(crate) fn set_reserved_txos(
        &self,
        reserved_txos: Vec<DbReservedTxoActMod>,
    ) -> Result<(), Error> {
        block_on(ReservedTxo::insert_many(reserved_txos).exec(self.inner()))?;
        Ok(())
    }

    pub(crate) fn set_token(&self, token: DbTokenActMod) -> Result<i32, Error> {
        let res = block_on(Token::insert(token).exec(self.inner()))?;
        Ok(res.last_insert_id)
    }

    pub(crate) fn set_token_media(&self, token_media: DbTokenMediaActMod) -> Result<i32, Error> {
        let res = block_on(TokenMedia::insert(token_media).exec(self.inner()))?;
        Ok(res.last_insert_id)
    }

    pub(crate) fn set_transport_endpoint(
        &self,
        transport_endpoint: DbTransportEndpointActMod,
    ) -> Result<i32, Error> {
        let res = block_on(TransportEndpoint::insert(transport_endpoint).exec(self.inner()))?;
        Ok(res.last_insert_id)
    }

    pub(crate) fn set_transfer(&self, transfer: DbTransferActMod) -> Result<i32, Error> {
        let res = block_on(Transfer::insert(transfer).exec(self.inner()))?;
        Ok(res.last_insert_id)
    }

    pub(crate) fn set_transfer_transport_endpoint(
        &self,
        transfer_transport_endpoint: DbTransferTransportEndpointActMod,
    ) -> Result<i32, Error> {
        let res = block_on(
            TransferTransportEndpoint::insert(transfer_transport_endpoint).exec(self.inner()),
        )?;
        Ok(res.last_insert_id)
    }

    #[cfg(feature = "_online")]
    pub(crate) fn set_txo(&self, txo: DbTxoActMod) -> Result<i32, Error> {
        let mut on_conflict =
            sea_query::OnConflict::columns([txo::Column::Txid, txo::Column::Vout]);
        let mut update = false;
        if txo.exists.clone().unwrap() {
            update = true;
            // update exists only if updated value is true
            on_conflict.update_column(txo::Column::Exists);
        }
        if txo.btc_amount.clone().unwrap() != "0" {
            update = true;
            // update btc_amount only if updated value is positive
            on_conflict.update_column(txo::Column::BtcAmount);
        }
        if !update {
            on_conflict.do_nothing();
        }
        // this returns RecordNotInserted if the TXO already exists and on_conflict is do_nothing
        let conn = self.inner();
        let res = block_on(
            Txo::insert(txo.clone())
                .on_conflict(on_conflict.to_owned())
                .exec(conn),
        );
        let idx = match res {
            Ok(insert_result) => insert_result.last_insert_id,
            Err(DbErr::RecordNotInserted) => {
                // insert skipped due to ON CONFLICT DO NOTHING -> fetch existing record's idx
                let existing = self.get_txo(&Outpoint {
                    txid: txo.txid.unwrap(),
                    vout: u32_from_db(txo.vout.unwrap(), "vout")?,
                })?;
                match existing {
                    Some(record) => record.idx,
                    None => unreachable!("RecordNotInserted means it already exists"),
                }
            }
            Err(err) => {
                return Err(err.into());
            }
        };
        Ok(idx)
    }

    #[cfg(feature = "_online")]
    pub(crate) fn set_wallet_transaction(
        &self,
        wallet_transaction: DbWalletTransactionActMod,
    ) -> Result<i32, Error> {
        let res = block_on(WalletTransaction::insert(wallet_transaction).exec(self.inner()))?;
        Ok(res.last_insert_id)
    }

    #[cfg(feature = "_online")]
    pub(crate) fn update_transfer(
        &self,
        transfer: &mut DbTransferActMod,
    ) -> Result<DbTransfer, Error> {
        Ok(block_on(
            Transfer::update(transfer.clone()).exec(self.inner()),
        )?)
    }

    #[cfg(feature = "_online")]
    pub(crate) fn update_asset(&self, asset: &mut DbAssetActMod) -> Result<DbAsset, Error> {
        Ok(block_on(Asset::update(asset.clone()).exec(self.inner()))?)
    }

    #[cfg(feature = "_online")]
    pub(crate) fn update_asset_transfer(
        &self,
        asset_transfer: &mut DbAssetTransferActMod,
    ) -> Result<DbAssetTransfer, Error> {
        Ok(block_on(
            AssetTransfer::update(asset_transfer.clone()).exec(self.inner()),
        )?)
    }

    pub(crate) fn update_backup_info(
        &self,
        backup_info: &mut DbBackupInfoActMod,
    ) -> Result<DbBackupInfo, Error> {
        Ok(block_on(
            BackupInfo::update(backup_info.clone()).exec(self.inner()),
        )?)
    }

    #[cfg(feature = "_online")]
    pub(crate) fn update_batch_transfer(
        &self,
        batch_transfer: &mut DbBatchTransferActMod,
    ) -> Result<DbBatchTransfer, Error> {
        let now = now().unix_timestamp();
        batch_transfer.updated_at = ActiveValue::Set(now);
        Ok(block_on(
            BatchTransfer::update(batch_transfer.clone()).exec(self.inner()),
        )?)
    }

    #[cfg(feature = "_online")]
    pub(crate) fn update_transfer_transport_endpoint(
        &self,
        transfer_transport_endpoint: &mut DbTransferTransportEndpointActMod,
    ) -> Result<DbTransferTransportEndpoint, Error> {
        Ok(block_on(
            TransferTransportEndpoint::update(transfer_transport_endpoint.clone())
                .exec(self.inner()),
        )?)
    }

    #[cfg(feature = "_online")]
    pub(crate) fn update_txo(&self, txo: DbTxoActMod) -> Result<(), Error> {
        block_on(Txo::update(txo).exec(self.inner()))?;
        Ok(())
    }

    pub(crate) fn del_backup_info(&self) -> Result<(), Error> {
        block_on(BackupInfo::delete_many().exec(self.inner()))?;
        Ok(())
    }

    pub(crate) fn del_batch_transfer(&self, batch_transfer: &DbBatchTransfer) -> Result<(), Error> {
        block_on(BatchTransfer::delete_by_id(batch_transfer.idx).exec(self.inner()))?;
        Ok(())
    }

    pub(crate) fn del_coloring(&self, asset_transfer_idx: i32) -> Result<(), Error> {
        block_on(
            Coloring::delete_many()
                .filter(coloring::Column::AssetTransferIdx.eq(asset_transfer_idx))
                .exec(self.inner()),
        )?;
        Ok(())
    }

    #[cfg(feature = "_online")]
    pub(crate) fn del_pending_witness_script(&self, script: String) -> Result<(), Error> {
        block_on(
            PendingWitnessScript::delete_many()
                .filter(pending_witness_script::Column::Script.eq(script))
                .exec(self.inner()),
        )?;
        Ok(())
    }

    #[cfg(feature = "_online")]
    pub(crate) fn del_reserved_txos(&self, reserved_txos: &[DbReservedTxo]) -> Result<(), Error> {
        let idxs = reserved_txos.iter().map(|r| r.idx).collect::<Vec<_>>();
        block_on(
            ReservedTxo::delete_many()
                .filter(reserved_txo::Column::Idx.is_in(idxs))
                .exec(self.inner()),
        )?;
        Ok(())
    }

    #[cfg(feature = "_online")]
    pub(crate) fn del_colored_reserved_txos_by_outpoints(
        &self,
        outpoints: &[Outpoint],
    ) -> Result<(), Error> {
        if outpoints.is_empty() {
            return Ok(());
        }
        let mut condition = Condition::any();
        for outpoint in outpoints {
            condition = condition.add(
                Condition::all()
                    .add(reserved_txo::Column::Txid.eq(outpoint.txid.clone()))
                    .add(reserved_txo::Column::Vout.eq(outpoint.vout)),
            );
        }
        block_on(
            ReservedTxo::delete_many()
                .filter(reserved_txo::Column::ReservedForColored.is_not_null())
                .filter(condition)
                .exec(self.inner()),
        )?;
        Ok(())
    }

    #[cfg(feature = "_online")]
    pub(crate) fn del_reserved_txos_for_batch_transfer(
        &self,
        batch_transfer_idx: i32,
    ) -> Result<(), Error> {
        block_on(
            ReservedTxo::delete_many()
                .filter(reserved_txo::Column::ReservedForColored.eq(batch_transfer_idx))
                .exec(self.inner()),
        )?;
        Ok(())
    }

    pub(crate) fn del_txo(&self, idx: i32) -> Result<(), Error> {
        block_on(Txo::delete_by_id(idx).exec(self.inner()))?;
        Ok(())
    }

    pub(crate) fn del_wallet_transaction(&self, idx: i32) -> Result<(), Error> {
        block_on(WalletTransaction::delete_by_id(idx).exec(self.inner()))?;
        Ok(())
    }

    pub(crate) fn get_asset(&self, asset_id: String) -> Result<Option<DbAsset>, Error> {
        Ok(block_on(
            Asset::find()
                .filter(asset::Column::Id.eq(asset_id))
                .one(self.inner()),
        )?)
    }

    pub(crate) fn get_backup_info(&self) -> Result<Option<DbBackupInfo>, Error> {
        Ok(block_on(BackupInfo::find().one(self.inner()))?)
    }

    #[cfg(feature = "_online")]
    pub(crate) fn get_transfer(&self, idx: i32) -> Result<Option<DbTransfer>, Error> {
        Ok(block_on(Transfer::find_by_id(idx).one(self.inner()))?)
    }

    pub(crate) fn get_batch_transfer(&self, idx: i32) -> Result<Option<DbBatchTransfer>, Error> {
        Ok(block_on(BatchTransfer::find_by_id(idx).one(self.inner()))?)
    }

    pub(crate) fn get_batch_transfers_by_txid(
        &self,
        txid: &str,
    ) -> Result<Vec<DbBatchTransfer>, Error> {
        Ok(block_on(
            BatchTransfer::find()
                .filter(batch_transfer::Column::Txid.eq(txid))
                .all(self.inner()),
        )?)
    }

    #[cfg(feature = "_online")]
    pub(crate) fn get_batch_transfer_transfers(
        &self,
        batch_transfer_idx: i32,
    ) -> Result<Vec<DbTransfer>, Error> {
        Ok(block_on(
            Transfer::find()
                .join(JoinType::InnerJoin, transfer::Relation::AssetTransfer.def())
                .filter(asset_transfer::Column::BatchTransferIdx.eq(batch_transfer_idx))
                .all(self.inner()),
        )?)
    }

    /// The transfers of incoming batch transfers that are pending or that have failed after
    /// `failed_since`, each with its batch transfer.
    #[cfg(feature = "_online")]
    pub(crate) fn get_pending_or_recently_failed_incoming_transfers(
        &self,
        failed_since: i64,
    ) -> Result<Vec<(DbTransfer, DbBatchTransfer)>, Error> {
        let pending_statuses: Vec<TransferStatus> =
            TransferStatus::iter().filter(|s| s.pending()).collect();
        Ok(block_on(
            Transfer::find()
                .join(JoinType::InnerJoin, transfer::Relation::AssetTransfer.def())
                .join(
                    JoinType::InnerJoin,
                    asset_transfer::Relation::BatchTransfer.def(),
                )
                .filter(batch_transfer::Column::Incoming.eq(true))
                .filter(
                    Condition::any()
                        .add(batch_transfer::Column::Status.is_in(pending_statuses))
                        .add(
                            Condition::all()
                                .add(batch_transfer::Column::Status.eq(TransferStatus::Failed))
                                .add(batch_transfer::Column::UpdatedAt.gt(failed_since)),
                        ),
                )
                .select_also(BatchTransfer)
                .all(self.inner()),
        )?
        .into_iter()
        .map(|(t, b)| (t, b.expect("should be connected")))
        .collect())
    }

    /// The transfers of incoming batch transfers to the recipient ID `recipient_id`.
    #[cfg(feature = "_online")]
    pub(crate) fn get_incoming_transfers_by_recipient_id(
        &self,
        recipient_id: &str,
    ) -> Result<Vec<DbTransfer>, Error> {
        Ok(block_on(
            Transfer::find()
                .join(JoinType::InnerJoin, transfer::Relation::AssetTransfer.def())
                .join(
                    JoinType::InnerJoin,
                    asset_transfer::Relation::BatchTransfer.def(),
                )
                .filter(transfer::Column::RecipientId.eq(recipient_id))
                .filter(batch_transfer::Column::Incoming.eq(true))
                .all(self.inner()),
        )?)
    }

    pub(crate) fn get_media(&self, media_idx: i32) -> Result<Option<DbMedia>, Error> {
        Ok(block_on(Media::find_by_id(media_idx).one(self.inner()))?)
    }

    pub(crate) fn get_media_by_digest(&self, digest: String) -> Result<Option<DbMedia>, Error> {
        Ok(block_on(
            Media::find()
                .filter(media::Column::Digest.eq(digest))
                .one(self.inner()),
        )?)
    }

    #[cfg(feature = "_online")]
    pub(crate) fn get_receive_colorings_by_txo_idxs(
        &self,
        txo_idxs: Vec<i32>,
    ) -> Result<Vec<DbColoring>, Error> {
        Ok(block_on(
            Coloring::find()
                .filter(coloring::Column::TxoIdx.is_in(txo_idxs))
                .filter(coloring::Column::Type.eq(ColoringType::Receive))
                .all(self.inner()),
        )?)
    }

    pub(crate) fn get_transport_endpoint(
        &self,
        endpoint: String,
    ) -> Result<Option<DbTransportEndpoint>, Error> {
        Ok(block_on(
            TransportEndpoint::find()
                .filter(transport_endpoint::Column::Endpoint.eq(endpoint))
                .one(self.inner()),
        )?)
    }

    /// The colorings of the asset with ID `asset_id`, or of any asset if `None`, assigning the
    /// TXO with index `txo_idx` an allocation it holds or is due to receive (receives, changes and
    /// issuances), from transfers that haven't failed, other than the asset transfer with index
    /// `exclude_asset_transfer_idx`.
    #[cfg(feature = "_online")]
    fn txo_incoming_colorings_query(
        txo_idx: i32,
        asset_id: Option<&str>,
        exclude_asset_transfer_idx: i32,
    ) -> Select<Coloring> {
        let mut query = Coloring::find()
            .join(JoinType::InnerJoin, coloring::Relation::AssetTransfer.def())
            .join(
                JoinType::InnerJoin,
                asset_transfer::Relation::BatchTransfer.def(),
            )
            .filter(coloring::Column::TxoIdx.eq(txo_idx))
            .filter(coloring::Column::Type.is_in(ColoringType::INCOMING))
            .filter(coloring::Column::AssetTransferIdx.ne(exclude_asset_transfer_idx))
            .filter(batch_transfer::Column::Status.ne(TransferStatus::Failed));
        if let Some(asset_id) = asset_id {
            query = query.filter(asset_transfer::Column::AssetId.eq(asset_id));
        }
        query
    }

    /// The number of allocations of the asset with ID `asset_id`, or of any asset if `None`, the
    /// TXO with index `txo_idx` holds or is due to receive (receives, changes and issuances), from
    /// transfers that haven't failed, other than the asset transfer with index
    /// `exclude_asset_transfer_idx`, counted by the DB without loading the colorings.
    #[cfg(feature = "_online")]
    pub(crate) fn count_txo_incoming_colorings(
        &self,
        txo_idx: i32,
        asset_id: Option<&str>,
        exclude_asset_transfer_idx: i32,
    ) -> Result<usize, Error> {
        let query =
            Self::txo_incoming_colorings_query(txo_idx, asset_id, exclude_asset_transfer_idx);
        Ok(block_on(query.count(self.inner()))? as usize)
    }

    /// The total amount of the asset with ID `asset_id` the TXO with index `txo_idx` holds or is
    /// due to receive (receives, changes and issuances), from transfers that haven't failed, other
    /// than the asset transfer with index `exclude_asset_transfer_idx`.
    #[cfg(feature = "_online")]
    pub(crate) fn txo_incoming_amount(
        &self,
        txo_idx: i32,
        asset_id: &str,
        exclude_asset_transfer_idx: i32,
    ) -> Result<u128, Error> {
        let query =
            Self::txo_incoming_colorings_query(txo_idx, Some(asset_id), exclude_asset_transfer_idx);
        // the assignment is stored as JSON, so it's summed here
        Ok(block_on(query.all(self.inner()))?
            .into_iter()
            .map(|c| u128::from(c.assignment.main_amount()))
            .sum())
    }

    /// The number of mint rights of the asset with ID `asset_id` the TXO with index `txo_idx`
    /// holds or is due to receive, from transfers that haven't failed, other than the asset
    /// transfer with index `exclude_asset_transfer_idx`.
    #[cfg(feature = "_online")]
    pub(crate) fn count_txo_incoming_mint_rights(
        &self,
        txo_idx: i32,
        asset_id: &str,
        exclude_asset_transfer_idx: i32,
    ) -> Result<usize, Error> {
        let query =
            Self::txo_incoming_colorings_query(txo_idx, Some(asset_id), exclude_asset_transfer_idx);
        // the assignment is stored as JSON, so it's matched here
        Ok(block_on(query.all(self.inner()))?
            .into_iter()
            .filter(|c| c.assignment == Assignment::MintRight)
            .count())
    }

    /// The UTXOs with an unpaid blind invoice requesting a mint right of the asset with ID
    /// `asset_id` (see `unpaid_invoices`).
    pub(crate) fn get_mint_right_invoice_utxos(
        &self,
        asset_id: &str,
    ) -> Result<HashSet<Outpoint>, Error> {
        let transfers = self.iter_transfers()?;
        let asset_transfers = self.iter_asset_transfers()?;
        let batch_transfers = self.iter_batch_transfers()?;
        let colorings = self.iter_colorings()?;
        Ok(
            unpaid_invoices(&transfers, &asset_transfers, &batch_transfers, &colorings)
                .filter(|(_, t, at)| t.requests_mint_right(at.asset_id.as_deref(), asset_id))
                .map(|(utxo, _, _)| utxo.clone())
                .collect(),
        )
    }

    /// The unpaid blind invoices on the UTXO at `outpoint`, other than the one of the transfer
    /// with index `exclude_transfer_idx`, with the asset ID of their asset transfer: incoming
    /// transfers waiting for the counterparty without colorings yet, each reserving the slot of
    /// the single allocation that pays it (see `unpaid_invoices`).
    #[cfg(feature = "_online")]
    pub(crate) fn get_utxo_unpaid_invoices(
        &self,
        outpoint: &Outpoint,
        exclude_transfer_idx: i32,
    ) -> Result<Vec<(DbTransfer, Option<String>)>, Error> {
        let waiting: Vec<(DbTransfer, Option<DbAssetTransfer>)> = block_on(
            Transfer::find()
                .find_also_related(AssetTransfer)
                .join(
                    JoinType::InnerJoin,
                    asset_transfer::Relation::BatchTransfer.def(),
                )
                .filter(batch_transfer::Column::Incoming.eq(true))
                .filter(batch_transfer::Column::Status.eq(TransferStatus::WaitingCounterparty))
                .filter(transfer::Column::Idx.ne(exclude_transfer_idx))
                .all(self.inner()),
        )?;
        // the recipient type is stored as JSON, so the UTXO is matched here
        let on_utxo: Vec<(DbTransfer, Option<String>)> = waiting
            .into_iter()
            .filter(|(t, _)| {
                matches!(&t.recipient_type,
                    Some(RecipientTypeFull::Blind { unblinded_utxo }) if unblinded_utxo == outpoint)
            })
            .map(|(t, at)| (t, at.and_then(|at| at.asset_id)))
            .collect();
        if on_utxo.is_empty() {
            return Ok(vec![]);
        }
        let colored: HashSet<i32> = block_on(
            Coloring::find()
                .filter(
                    coloring::Column::AssetTransferIdx
                        .is_in(on_utxo.iter().map(|(t, _)| t.asset_transfer_idx)),
                )
                .all(self.inner()),
        )?
        .into_iter()
        .map(|c| c.asset_transfer_idx)
        .collect();
        Ok(on_utxo
            .into_iter()
            .filter(|(t, _)| !colored.contains(&t.asset_transfer_idx))
            .collect())
    }

    pub(crate) fn get_txo(&self, outpoint: &Outpoint) -> Result<Option<DbTxo>, Error> {
        Ok(block_on(
            Txo::find()
                .filter(txo::Column::Txid.eq(outpoint.txid.clone()))
                .filter(txo::Column::Vout.eq(outpoint.vout))
                .one(self.inner()),
        )?)
    }

    pub(crate) fn get_wallet_transactions_by_idxs(
        &self,
        idxs: &[i32],
    ) -> Result<Vec<DbWalletTransaction>, Error> {
        Ok(block_on(
            WalletTransaction::find()
                .filter(wallet_transaction::Column::Idx.is_in(idxs.to_vec()))
                .all(self.inner()),
        )?)
    }

    pub(crate) fn get_wallet_transaction_with_reserved_txos_by_txid(
        &self,
        txid: &str,
    ) -> Result<Option<(DbWalletTransaction, Vec<DbReservedTxo>)>, Error> {
        Ok(block_on(
            WalletTransaction::find()
                .filter(wallet_transaction::Column::Txid.eq(txid))
                .find_with_related(ReservedTxo)
                .all(self.inner()),
        )?
        .into_iter()
        .next())
    }

    pub(crate) fn iter_assets(&self) -> Result<Vec<DbAsset>, Error> {
        Ok(block_on(Asset::find().all(self.inner()))?)
    }

    pub(crate) fn iter_asset_transfers(&self) -> Result<Vec<DbAssetTransfer>, Error> {
        Ok(block_on(AssetTransfer::find().all(self.inner()))?)
    }

    pub(crate) fn iter_batch_transfers(&self) -> Result<Vec<DbBatchTransfer>, Error> {
        Ok(block_on(BatchTransfer::find().all(self.inner()))?)
    }

    pub(crate) fn iter_colorings(&self) -> Result<Vec<DbColoring>, Error> {
        Ok(block_on(Coloring::find().all(self.inner()))?)
    }

    pub(crate) fn iter_media(&self) -> Result<Vec<DbMedia>, Error> {
        Ok(block_on(Media::find().all(self.inner()))?)
    }

    pub(crate) fn iter_invoices(&self) -> Result<Vec<DbInvoice>, Error> {
        Ok(block_on(Invoice::find().all(self.inner()))?)
    }

    #[cfg(feature = "_online")]
    pub(crate) fn iter_pending_witness_scripts(
        &self,
    ) -> Result<Vec<DbPendingWitnessScript>, Error> {
        Ok(block_on(PendingWitnessScript::find().all(self.inner()))?)
    }

    #[cfg(feature = "_online")]
    pub(crate) fn iter_pending_witness_txos(&self) -> Result<Vec<DbTxo>, Error> {
        Ok(block_on(
            Txo::find()
                .filter(txo::Column::PendingWitness.eq(true))
                .all(self.inner()),
        )?)
    }

    pub(crate) fn iter_reserved_txos(&self) -> Result<Vec<DbReservedTxo>, Error> {
        Ok(block_on(ReservedTxo::find().all(self.inner()))?)
    }

    pub(crate) fn iter_token_medias(&self) -> Result<Vec<DbTokenMedia>, Error> {
        Ok(block_on(TokenMedia::find().all(self.inner()))?)
    }

    pub(crate) fn iter_tokens(&self) -> Result<Vec<DbToken>, Error> {
        Ok(block_on(Token::find().all(self.inner()))?)
    }

    /// The transfers to a reusable invoice.
    #[cfg(feature = "_online")]
    pub(crate) fn get_invoice_transfers(&self, invoice_idx: i32) -> Result<Vec<DbTransfer>, Error> {
        Ok(block_on(
            Transfer::find()
                .filter(transfer::Column::InvoiceIdx.eq(invoice_idx))
                .all(self.inner()),
        )?)
    }

    pub(crate) fn iter_transfers(&self) -> Result<Vec<DbTransfer>, Error> {
        Ok(block_on(Transfer::find().all(self.inner()))?)
    }

    pub(crate) fn iter_txos(&self) -> Result<Vec<DbTxo>, Error> {
        Ok(block_on(Txo::find().all(self.inner()))?)
    }

    pub(crate) fn iter_wallet_transactions(&self) -> Result<Vec<DbWalletTransaction>, Error> {
        Ok(block_on(WalletTransaction::find().all(self.inner()))?)
    }

    // helper to retrieve transfers for an asset without scanning the full tables
    #[cfg(feature = "_online")]
    pub(crate) fn get_transfers_for_asset(
        &self,
        batch_transfer_idx: i32,
        asset_id: &str,
    ) -> Result<Vec<DbTransfer>, Error> {
        let Some(asset_transfer) = block_on(
            AssetTransfer::find()
                .filter(asset_transfer::Column::BatchTransferIdx.eq(batch_transfer_idx))
                .filter(asset_transfer::Column::AssetId.eq(asset_id))
                .one(self.inner()),
        )?
        else {
            return Ok(vec![]);
        };
        Ok(block_on(
            Transfer::find()
                .filter(transfer::Column::AssetTransferIdx.eq(asset_transfer.idx))
                .all(self.inner()),
        )?)
    }

    #[cfg(feature = "_online")]
    pub(crate) fn get_transfer_transport_endpoints_data(
        &self,
        transfer_idx: i32,
    ) -> Result<Vec<(DbTransferTransportEndpoint, DbTransportEndpoint)>, Error> {
        Ok(block_on(
            TransferTransportEndpoint::find()
                .filter(transfer_transport_endpoint::Column::TransferIdx.eq(transfer_idx))
                .find_also_related(TransportEndpoint)
                .order_by_asc(transfer_transport_endpoint::Column::Idx)
                .all(self.inner()),
        )?
        .into_iter()
        .map(|(tte, ce)| (tte, ce.expect("should be connected")))
        .collect())
    }

    /// Get the transport endpoints of the given transfers, grouped by transfer index and ordered
    /// by transfer transport endpoint index.
    pub(crate) fn get_transport_endpoints_by_transfer(
        &self,
        transfer_idxs: &[i32],
    ) -> Result<TransportEndpointsByTransfer, Error> {
        let rows = select_in_chunks(transfer_idxs, |chunk| {
            block_on(
                TransferTransportEndpoint::find()
                    .filter(
                        transfer_transport_endpoint::Column::TransferIdx
                            .is_in(chunk.iter().copied()),
                    )
                    .find_also_related(TransportEndpoint)
                    .order_by_asc(transfer_transport_endpoint::Column::Idx)
                    .all(self.inner()),
            )
        })?;
        let mut tte_data: HashMap<i32, Vec<_>> = HashMap::new();
        for (tte, ce) in rows {
            tte_data
                .entry(tte.transfer_idx)
                .or_default()
                .push((tte, ce.expect("should be connected")));
        }
        Ok(tte_data)
    }

    /// Get the DB rows (and transport endpoints) needed to build the user-driven transfers
    /// matching `asset_filter`, restricted to the given batch transfers if provided.
    pub(crate) fn get_transfers_db_data(
        &self,
        batch_transfer_idxs: Option<&[i32]>,
        asset_filter: &AssetFilter,
    ) -> Result<(DbData, TransportEndpointsByTransfer), Error> {
        let select = AssetTransfer::find().filter(asset_transfer::Column::UserDriven.eq(true));
        let select = match asset_filter {
            AssetFilter::AnyOrNone => select,
            AssetFilter::None => select.filter(asset_transfer::Column::AssetId.is_null()),
            AssetFilter::Id(asset_id) => {
                select.filter(asset_transfer::Column::AssetId.eq(asset_id.as_str()))
            }
        };
        let asset_transfers = match batch_transfer_idxs {
            None => block_on(select.all(self.inner()))?,
            Some(idxs) => select_in_chunks(idxs, |chunk| {
                block_on(
                    select
                        .clone()
                        .filter(
                            asset_transfer::Column::BatchTransferIdx.is_in(chunk.iter().copied()),
                        )
                        .all(self.inner()),
                )
            })?,
        };
        let mut batch_transfer_idxs: Vec<i32> = asset_transfers
            .iter()
            .map(|a| a.batch_transfer_idx)
            .collect();
        batch_transfer_idxs.sort_unstable();
        batch_transfer_idxs.dedup();
        let batch_transfers = select_in_chunks(&batch_transfer_idxs, |chunk| {
            block_on(
                BatchTransfer::find()
                    .filter(batch_transfer::Column::Idx.is_in(chunk.iter().copied()))
                    .all(self.inner()),
            )
        })?;
        let asset_transfer_idxs: Vec<i32> = asset_transfers.iter().map(|a| a.idx).collect();
        let transfers = select_in_chunks(&asset_transfer_idxs, |chunk| {
            block_on(
                Transfer::find()
                    .filter(transfer::Column::AssetTransferIdx.is_in(chunk.iter().copied()))
                    .all(self.inner()),
            )
        })?;
        let colorings = select_in_chunks(&asset_transfer_idxs, |chunk| {
            block_on(
                Coloring::find()
                    .filter(coloring::Column::AssetTransferIdx.is_in(chunk.iter().copied()))
                    .all(self.inner()),
            )
        })?;
        let mut txo_idxs: Vec<i32> = colorings.iter().map(|c| c.txo_idx).collect();
        txo_idxs.sort_unstable();
        txo_idxs.dedup();
        let txos = select_in_chunks(&txo_idxs, |chunk| {
            block_on(
                Txo::find()
                    .filter(txo::Column::Idx.is_in(chunk.iter().copied()))
                    .all(self.inner()),
            )
        })?;
        let transfer_idxs: Vec<i32> = transfers.iter().map(|t| t.idx).collect();
        let tte_data = self.get_transport_endpoints_by_transfer(&transfer_idxs)?;
        Ok((
            DbData {
                batch_transfers,
                asset_transfers,
                transfers,
                colorings,
                txos,
            },
            tte_data,
        ))
    }

    pub(crate) fn get_db_data(&self, empty_transfers: bool) -> Result<DbData, Error> {
        let batch_transfers = self.iter_batch_transfers()?;
        let asset_transfers = self.iter_asset_transfers()?;
        let colorings = self.iter_colorings()?;
        let transfers = if empty_transfers {
            vec![]
        } else {
            self.iter_transfers()?
        };
        let txos = self.iter_txos()?;
        Ok(DbData {
            batch_transfers,
            asset_transfers,
            transfers,
            colorings,
            txos,
        })
    }

    pub(crate) fn get_unspent_txos(&self, txos: Vec<DbTxo>) -> Result<Vec<DbTxo>, Error> {
        let txos = if txos.is_empty() {
            self.iter_txos()?
        } else {
            txos
        };
        Ok(txos.into_iter().filter(|t| !t.spent).collect())
    }

    pub(crate) fn get_asset_balance(
        &self,
        asset_id: String,
        transfers: Option<Vec<DbTransfer>>,
        asset_transfers: Option<Vec<DbAssetTransfer>>,
        batch_transfers: Option<Vec<DbBatchTransfer>>,
        colorings: Option<Vec<DbColoring>>,
        txos: Option<Vec<DbTxo>>,
    ) -> Result<Balance, Error> {
        let batch_transfers = batch_transfers
            .map(Ok)
            .unwrap_or_else(|| self.iter_batch_transfers())?;
        let asset_transfers = asset_transfers
            .map(Ok)
            .unwrap_or_else(|| self.iter_asset_transfers())?;
        let transfers = transfers.map(Ok).unwrap_or_else(|| self.iter_transfers())?;
        let colorings = colorings.map(Ok).unwrap_or_else(|| self.iter_colorings())?;
        let txos = txos.map(Ok).unwrap_or_else(|| self.iter_txos())?;

        let txos_allocations = self.get_rgb_allocations(
            txos,
            Some(colorings),
            Some(batch_transfers.clone()),
            Some(asset_transfers.clone()),
            Some(transfers.clone()),
        )?;

        let mut allocations: Vec<LocalRgbAllocation> = vec![];
        txos_allocations
            .iter()
            .for_each(|u| allocations.extend(u.rgb_allocations.clone()));
        let ass_allocations: Vec<LocalRgbAllocation> = allocations
            .into_iter()
            .filter(|a| a.asset_id == Some(asset_id.clone()))
            .collect();

        // the amounts are summed as u128, as pending transfers may double-spend each other (e.g.
        // incoming ones with conflicting TXs not broadcast yet) and allocations of assets with no
        // fixed supply may exceed a u64 together (but not a u128); balances are then capped to
        // u64::MAX
        let settled: u128 = ass_allocations
            .iter()
            .filter(|a| a.settled())
            .map(|a| u128::from(a.assignment.main_amount()))
            .sum();

        let allocations_pending_incoming: u128 = ass_allocations
            .iter()
            .filter(|a| !a.txo_spent && a.incoming && a.status.pending())
            .map(|a| u128::from(a.assignment.main_amount()))
            .sum();
        let witness_pending: u128 = transfers
            .iter()
            .filter(|t| matches!(t.recipient_type, Some(RecipientTypeFull::Witness { .. })))
            .filter_map(|t| {
                let (at, bt) = t.related_transfers(&asset_transfers, &batch_transfers);
                if bt.incoming && bt.status.waiting_confirmations() {
                    // filter for asset ID (always present in WaitingConfirmations status)
                    if at.asset_id.unwrap() != asset_id {
                        return None;
                    }
                    Some(u128::from(
                        t.requested_assignment
                            .as_ref()
                            .map(|a| a.main_amount())
                            .unwrap_or(0),
                    ))
                } else {
                    None
                }
            })
            .sum();
        let ass_pending_incoming = allocations_pending_incoming + witness_pending;
        let ass_pending_outgoing: u128 = ass_allocations
            .iter()
            .filter(|a| !a.incoming && a.status.pending())
            .map(|a| u128::from(a.assignment.main_amount()))
            .sum();

        let future = (settled + ass_pending_incoming)
            .checked_sub(ass_pending_outgoing)
            .expect("pending outgoing cannot exceed available balance");

        let unspendable: u128 = txos_allocations
            .into_iter()
            .filter(|u| {
                // unspent
                (!u.utxo.spent
                    // and with transfers either outgoing and not failed or incoming and pending
                    && (u.rgb_allocations.iter().any(|a| {
                        (!a.incoming && !a.status.failed()) || (a.incoming && a.status.pending())
                    })
                    // or with pending blinded incoming transfers
                    || u.pending_blinded > 0
                    ))
                    // spent
                    || (u.utxo.spent
                    // and with transfers outgoing and in WaitingConfirmations
                        && u.rgb_allocations
                            .iter()
                            .any(|a| !a.incoming && a.status.waiting_confirmations()))
            })
            .collect::<Vec<LocalUnspent>>()
            .iter()
            .flat_map(|u| {
                u.rgb_allocations
                    .iter()
                    .filter(|a| a.asset_id == Some(asset_id.clone()) && a.settled())
                    .map(|a| u128::from(a.assignment.main_amount()))
            })
            .sum();

        let spendable = settled
            .checked_sub(unspendable)
            .expect("unspendable allocations are a subset of settled ones");

        let capped = |amount: u128| u64::try_from(amount).unwrap_or(u64::MAX);
        Ok(Balance {
            settled: capped(settled),
            future: capped(future),
            spendable: capped(spendable),
        })
    }

    pub(crate) fn check_asset_exists(&self, asset_id: String) -> Result<DbAsset, Error> {
        match self.get_asset(asset_id.clone())? {
            Some(a) => Ok(a),
            None => Err(Error::AssetNotFound { asset_id }),
        }
    }

    pub(crate) fn get_batch_transfer_or_fail(
        &self,
        idx: i32,
        batch_transfers: &[DbBatchTransfer],
    ) -> Result<DbBatchTransfer, Error> {
        if let Some(batch_transfer) = batch_transfers.iter().find(|t| t.idx == idx) {
            Ok(batch_transfer.clone())
        } else {
            Err(Error::BatchTransferNotFound { idx })
        }
    }

    pub(crate) fn get_or_insert_media(&self, digest: String, mime: String) -> Result<i32, Error> {
        Ok(match self.get_media_by_digest(digest.clone())? {
            Some(media) => media.idx,
            None => self.set_media(DbMediaActMod {
                digest: ActiveValue::Set(digest),
                mime: ActiveValue::Set(mime),
                ..Default::default()
            })?,
        })
    }

    pub(crate) fn get_rgb_allocations(
        &self,
        utxos: Vec<DbTxo>,
        colorings: Option<Vec<DbColoring>>,
        batch_transfers: Option<Vec<DbBatchTransfer>>,
        asset_transfers: Option<Vec<DbAssetTransfer>>,
        transfers: Option<Vec<DbTransfer>>,
    ) -> Result<Vec<LocalUnspent>, Error> {
        let batch_transfers = batch_transfers
            .map(Ok)
            .unwrap_or_else(|| self.iter_batch_transfers())?;
        let asset_transfers = asset_transfers
            .map(Ok)
            .unwrap_or_else(|| self.iter_asset_transfers())?;
        let colorings = colorings.map(Ok).unwrap_or_else(|| self.iter_colorings())?;
        let transfers = transfers.map(Ok).unwrap_or_else(|| self.iter_transfers())?;

        let mut pending_blinded_utxos =
            unpaid_invoice_utxos(&transfers, &asset_transfers, &batch_transfers, &colorings);
        // a reusable blind invoice can still receive transfers (each one assigning to its blinded
        // UTXO) until its deadline, so its UTXO is kept, with room for the transfers it can still
        // receive
        let now = now().unix_timestamp();
        for invoice in self.iter_invoices()?.iter().filter(|i| i.live(now)) {
            let Some(Some(RecipientTypeFull::Blind { unblinded_utxo })) = transfers
                .iter()
                .find(|t| t.invoice_idx == Some(invoice.idx))
                .map(|t| &t.recipient_type)
            else {
                continue;
            };
            let received = transfers
                .iter()
                .filter(|t| t.invoice_idx == Some(invoice.idx))
                .filter(|t| {
                    let (_, bt) = t.related_transfers(&asset_transfers, &batch_transfers);
                    !bt.failed()
                })
                .count() as u32;
            let quota = u32_from_db(invoice.quota, "invoice quota")?;
            *pending_blinded_utxos.entry(unblinded_utxo).or_insert(0) +=
                quota.saturating_sub(received);
        }

        utxos
            .iter()
            .map(|t| {
                Ok(LocalUnspent {
                    utxo: t.clone(),
                    rgb_allocations: t.get_utxo_allocations(
                        &colorings,
                        &asset_transfers,
                        &batch_transfers,
                    )?,
                    pending_blinded: *pending_blinded_utxos.get(&t.outpoint()).unwrap_or(&0),
                })
            })
            .collect()
    }
}

pub(crate) mod enums;
