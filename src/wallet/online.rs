//! Online functionality.
//!
//! This module defines the online wallet methods.

use super::*;

/// Signed PSBT of an outgoing transfer, saved instead of its TX by previous versions
const SIGNED_PSBT_FILE: &str = "signed.psbt";
/// Signed TX released to a recipient, saved to broadcast it again until the broadcast deadline
const RECEIVED_SIGNED_TX_FILE: &str = "rcv_signed.tx";
/// Mark of an outgoing transfer cancelled while ending it, saved to tell so when it's ended again
pub(crate) const SEND_CANCELLED_FILE: &str = "send_cancelled";

const MIN_FEE_RATE: u64 = 1;

pub(crate) const UTXO_SIZE: u32 = 1000;
pub(crate) const UTXO_NUM: u8 = 5;

pub(crate) const MIN_BLOCK_ESTIMATION: u16 = 1;
pub(crate) const MAX_BLOCK_ESTIMATION: u16 = 1008;

/// Return the indexer protocol for the provided URL.
/// An error is raised if the provided indexer URL is invalid or if the service is for the wrong
/// network or doesn't have the required functionality.
///
/// A Bitcoin Core node is only detected when `bitcoind_auth` is provided, otherwise the URL is
/// probed for an electrum server first and assumed to be an esplora one if that fails. See
/// [`IndexerConfig`] for the meaning of the returned protocol.
pub fn check_indexer_url(
    indexer_url: &str,
    bitcoind_auth: Option<&BitcoindAuth>,
    bitcoin_network: BitcoinNetwork,
) -> Result<IndexerProtocol, Error> {
    let indexer_config =
        detect_indexer(indexer_url, bitcoind_auth).ok_or_else(|| Error::InvalidIndexer {
            details: if bitcoind_auth.is_some() {
                s!("bitcoind support is not enabled (requires the `bitcoind` feature)")
            } else {
                s!("not a valid electrum nor esplora server")
            },
        })?;
    get_indexer_and_resolver(&indexer_config, bitcoin_network).map_err(|e| {
        // the esplora config is a blind fallback guess (see detect_indexer), so an unreachable
        // esplora server means neither probed protocol answered
        match (&indexer_config, &e) {
            (IndexerConfig::Esplora { .. }, Error::InvalidIndexer { details })
                if details == "not a valid esplora server" =>
            {
                Error::InvalidIndexer {
                    details: s!("not a valid electrum nor esplora server"),
                }
            }
            _ => e,
        }
    })?;

    Ok(indexer_config.protocol())
}

/// Parse and validate the [`OnlineOptions::proxy_auth_keys`], keying them by proxy URL.
fn parse_proxy_auth_keys(
    proxy_auth_keys: &HashMap<String, String>,
) -> Result<HashMap<String, ed25519_dalek::SigningKey>, Error> {
    let mut keys = HashMap::new();
    for (endpoint, seed) in proxy_auth_keys {
        let proxy_url = TransportEndpoint::new(endpoint.clone())?.endpoint;
        let seed: [u8; 32] = hex::decode(seed)
            .ok()
            .and_then(|bytes| bytes.try_into().ok())
            .ok_or_else(|| Error::InvalidProxyAuthKey {
                details: format!(
                    "expected a hex-encoded 32-byte Ed25519 seed for endpoint {endpoint}"
                ),
            })?;
        let signing_key = ed25519_from_seed(&seed);
        if keys.insert(proxy_url.clone(), signing_key).is_some() {
            return Err(Error::DuplicateProxyAuthKey {
                details: format!(
                    "endpoint {endpoint} resolves to a proxy URL ({proxy_url}) already covered by another entry"
                ),
            });
        }
    }
    Ok(keys)
}

/// Request the ACKs of the operation of `transfer_ids` from the sender proxy (`ack.get`), signing
/// the request with the operation (sender) key.
fn get_ack_signed(
    proxy_client: &ProxyClient,
    transfer_ids: &[String],
    sender_sk: &ed25519_dalek::SigningKey,
) -> Result<JsonRpcResponse<GetAckResponse>, Error> {
    let timestamp = now().unix_timestamp().to_string();
    let digest = sha256_digest(get_ack_message(transfer_ids, &timestamp).as_bytes());
    let signature = hex::encode(sign_ed25519(sender_sk, &digest));
    proxy_client.get_ack(transfer_ids, &signature, &timestamp)
}

/// Revoke the signed TXs of the operation of `transfer_ids` on the sender proxy (`ack.clean`),
/// signing the request with the operation (sender) key.
fn clean_ack_signed(
    proxy_client: &ProxyClient,
    transfer_ids: &[String],
    sender_sk: &ed25519_dalek::SigningKey,
) -> Result<CleanAckOutcome, Error> {
    let mut transfer_ids = transfer_ids.to_vec();
    transfer_ids.sort();
    let digest = sha256_digest(transfer_ids.concat().as_bytes());
    let sig = hex::encode(sign_ed25519(sender_sk, &digest));
    let res = proxy_client.clean_ack(&transfer_ids, &sig)?;
    clean_ack_outcome(res.error)
}

/// List the transfers to an invoice on a recipient proxy (`transfer.list`), signing the request
/// with the recipient key.
fn list_invoice_transfers(
    proxy_url: &str,
    invoice_id: &str,
    recipient_seed: &[u8],
) -> Result<JsonRpcResponse<HashMap<String, ProxyTransferState>>, Error> {
    let seed: [u8; 32] = recipient_seed.try_into().map_err(|_| Error::Internal {
        details: s!("invalid recipient secret key"),
    })?;
    let sk = ed25519_from_seed(&seed);
    let timestamp = now().unix_timestamp().to_string();
    let digest = sha256_digest(list_transfers_message(invoice_id, &timestamp).as_bytes());
    let signature = hex::encode(sign_ed25519(&sk, &digest));
    ProxyClient::new(proxy_url)?.list_transfers(invoice_id, &signature, &timestamp)
}

/// Whether the sender proxy knows the operation of `transfer_ids`, registered with the operation
/// (sender) key, i.e. whether an earlier `ack.prepare` for it succeeded.
fn sender_proxy_knows_operation(
    proxy_client: &ProxyClient,
    transfer_ids: &[String],
    sender_sk: &ed25519_dalek::SigningKey,
) -> Result<bool, Error> {
    match get_ack_signed(proxy_client, transfer_ids, sender_sk)?.error {
        None => Ok(true),
        Some(err) => match map_proxy_error(err) {
            Error::OperationNotFound => Ok(false),
            e => Err(e),
        },
    }
}

/// Interpret the sender proxy's response to `ack.clean`, requested before deliberately failing
/// an outgoing operation.
///
/// Any proxy response other than the ones mapped to a [`CleanAckOutcome`] cannot be unambiguously
/// interpreted safely and is surfaced as an error.
fn clean_ack_outcome(error: Option<JsonRpcError>) -> Result<CleanAckOutcome, Error> {
    match error {
        None => Ok(CleanAckOutcome::Revoked),
        Some(err) => match map_proxy_error(err) {
            Error::ProxyTxAlreadyReleased => Ok(CleanAckOutcome::Released),
            Error::OperationNotFound => Ok(CleanAckOutcome::Unknown),
            e => Err(e),
        },
    }
}

/// Whether the expiration of an outgoing operation has passed on the local clock by more than the
/// clock skew margin, so it has passed on the sender proxy's clock as well and the proxy can no
/// longer release the signed TX, whatever it knows about the operation.
fn expired_beyond_skew_margin(batch_transfer: &DbBatchTransfer) -> bool {
    batch_transfer.is_expired_with_margin(now().unix_timestamp(), clock_skew_margin())
}

/// Whether the broadcast deadline of an outgoing operation (its expiration plus the sender proxy
/// retention grace, or just its expiration if unknown) has passed on the local clock by more than
/// the clock skew margin, so the sender proxy can no longer hand out the signed TX, not even to
/// recipients that already obtained it, and recipients stopped broadcasting it
/// (`v1.0-changes-spec.md` 6.2).
fn broadcast_deadline_passed_beyond_skew_margin(batch_transfer: &DbBatchTransfer) -> bool {
    batch_transfer
        .broadcast_deadline
        .or(batch_transfer.expiration)
        .is_some_and(|deadline| {
            deadline.saturating_add(i64::from(clock_skew_margin())) < now().unix_timestamp()
        })
}

/// Whether the broadcast deadline of an incoming transfer plus the confirmation margin has passed,
/// after which a transfer whose TX is not confirmed is failed (`v1.0-changes-spec.md` 6.4). A
/// transfer with no known broadcast deadline is never considered past it.
fn confirmation_deadline_passed(batch_transfer: &DbBatchTransfer) -> bool {
    #[cfg(test)]
    let margin = mock_confirmation_margin().unwrap_or(CONFIRMATION_MARGIN_SECS);
    #[cfg(not(test))]
    let margin = CONFIRMATION_MARGIN_SECS;
    batch_transfer
        .broadcast_deadline
        .is_some_and(|deadline| deadline.saturating_add(i64::from(margin)) < now().unix_timestamp())
}

/// Whether an incoming transfer is expired, so it can be failed: a transfer waiting for the
/// broadcast of a TX the sender proxy may still release to it (it has a broadcast deadline) only
/// once past the broadcast deadline plus the confirmation margin, a blind receive reserved on
/// proxies (it has a retention deadline) still waiting for the counterparty only once the invoice
/// expiration has passed on the proxies' clocks too, as they accept transfers until then, any
/// other once past the invoice expiration.
fn incoming_expired(batch_transfer: &DbBatchTransfer, now: i64) -> bool {
    if batch_transfer.status == TransferStatus::WaitingBroadcast
        && batch_transfer.broadcast_deadline.is_some()
    {
        return confirmation_deadline_passed(batch_transfer);
    }
    if batch_transfer.status == TransferStatus::WaitingCounterparty
        && batch_transfer.retention_deadline.is_some()
    {
        return batch_transfer.is_expired_with_margin(now, clock_skew_margin());
    }
    batch_transfer.is_expired(now)
}

/// The retention grace advertised by a sender proxy (`retention_grace_secs`), i.e. how long
/// after an operation expiration it keeps a released signed TX available to the recipients. A
/// proxy not advertising it is considered to grant none.
fn sender_proxy_retention_grace(proxy_url: &str) -> Result<u32, Error> {
    #[cfg(test)]
    if let Some(grace) = mock_retention_grace() {
        return Ok(grace);
    }
    let res = ProxyClient::new(proxy_url)?.get_info()?;
    if let Some(err) = res.error {
        return Err(map_proxy_error(err));
    }
    let info = res.result.ok_or_else(|| Error::Proxy {
        details: s!("missing server.info result"),
    })?;
    Ok(proxy_retention_grace(&info))
}

/// The minimum sender proxy retention grace a recipient requires to ACK a transfer.
fn min_sender_retention_grace() -> u32 {
    #[cfg(test)]
    if let Some(grace) = mock_min_retention_grace() {
        return grace;
    }
    MIN_SENDER_RETENTION_GRACE_SECS
}

/// The broadcast deadline of an operation from the `expires_at` returned by `ack.post` and the
/// sender proxy retention grace, `None` if the proxy didn't return a usable expiration.
///
/// The sender picks its proxy, so the returned expiration is not to be trusted: one in the past,
/// or beyond the expiration of the invoice being paid (an operation has to expire before it, so
/// its TX can only be released while the recipient is still waiting for it, see
/// `v1.0-changes-spec.md` 6.1), is refused rather than turned into a deadline that has already
/// passed or is arbitrarily far in the future (which would also overflow the margins added to it
/// by the deadline checks). Such a transfer gets no broadcast deadline, like one ACKed via a proxy
/// not returning the expiration at all, so it expires with the invoice.
fn broadcast_deadline(
    expires_at: Option<&str>,
    retention_grace: u32,
    invoice_expiration: Option<i64>,
) -> Option<i64> {
    let expiration = expires_at.and_then(|exp| exp.parse::<i64>().ok())?;
    let invoice_expiration = invoice_expiration?;
    if expiration < now().unix_timestamp() || expiration > invoice_expiration {
        return None;
    }
    Some(expiration.saturating_add(i64::from(retention_grace)))
}

/// Minimum time between the expiration of an outgoing operation and the earliest invoice
/// expiration among its recipients (see [`INVOICE_EXPIRATION_MARGIN_SECS`]), following the clock
/// skew margin it accounts for.
fn invoice_expiration_margin() -> u32 {
    #[cfg(test)]
    if let Some(skew_margin) = mock_clock_skew_margin() {
        return 2 * skew_margin;
    }
    INVOICE_EXPIRATION_MARGIN_SECS
}

/// The RPC URLs of the given EVM chains, by chain ID.
fn evm_rpc_urls(evm_chains: &HashMap<u64, EvmChain>) -> HashMap<u64, String> {
    evm_chains
        .iter()
        .map(|(chain_id, evm_chain)| (*chain_id, evm_chain.rpc_url.clone()))
        .collect()
}

/// Check the expiration of an outgoing operation: it must be at least the clock skew margin in
/// the future, since one expiring sooner could already be expired on the sender proxy's clock,
/// and at most [`MAX_EXPIRATION_SECS`] in the future. For a proxy recipient the invoice
/// expiration bounds it further, but a donation has none.
fn check_operation_expiration(expiration_timestamp: i64) -> Result<(), Error> {
    let now_ts = now().unix_timestamp();
    if expiration_timestamp < now_ts + i64::from(clock_skew_margin())
        || expiration_timestamp > now_ts + i64::from(MAX_EXPIRATION_SECS)
    {
        return Err(Error::InvalidExpiration);
    }
    Ok(())
}

/// The assignments of a type an operation moves with a transition of the type's default type,
/// beside its main transition (see [`add_or_side_output`]).
#[derive(Default)]
struct SideTransfer {
    /// The inputs to spend
    inputs: Vec<(Opout, AllocatedState)>,
    /// The outputs to assign
    outputs: Vec<(BuilderSeal<GraphSeal>, AllocatedState)>,
    /// Set when the main transition can't assign this type but still spends it (a burn), and there
    /// is change: the output of this transition that the main transition then spends, as its seal
    /// and amount. The other outputs are the change.
    split: Option<(GraphSeal, u64)>,
}

/// The amount of `state`, 0 for a state that isn't an amount (e.g. a UDA token).
fn state_amount(state: &AllocatedState) -> u64 {
    match state {
        AllocatedState::Amount(amt) => amt.as_u64(),
        _ => 0,
    }
}

/// Assign `state` of type `ty` to `seal` with the main transition built by `builder`, if it can
/// assign the type, otherwise with the transition of the type's default type in `side_transfers`.
///
/// `main_assignment_types` are all the types the main transition can assign: one for a transfer,
/// two for an inflation (assets and inflation rights), none for a burn, whose change is assigned by
/// side transitions. `main_used` is set when the main transition assigns the state.
fn add_or_side_output(
    builder: TransitionBuilder,
    main_assignment_types: &HashSet<AssignmentType>,
    main_used: &mut bool,
    side_transfers: &mut BTreeMap<AssignmentType, SideTransfer>,
    ty: AssignmentType,
    seal: BuilderSeal<GraphSeal>,
    state: AllocatedState,
) -> Result<TransitionBuilder, Error> {
    if main_assignment_types.contains(&ty) {
        *main_used = true;
        return Ok(builder.add_owned_state_raw(ty, seal, state)?);
    }
    side_transfers
        .entry(ty)
        .or_default()
        .outputs
        .push((seal, state));
    Ok(builder)
}

/// The operation ID of the mint paying a recipient, if any: the mint transition of
/// `paying_bundle` that created any of the allocations received, `receiving_ops` being the
/// operations those allocations come from, as opposed to the other mints a consignment may carry
/// (in the paying bundle or in the history).
fn paying_mint_opid(
    asset_schema: AssetSchema,
    paying_bundle: &WitnessBundle,
    receiving_ops: impl IntoIterator<Item = OpId>,
) -> Option<OpId> {
    if !asset_schema.supports_mint() {
        return None;
    }
    let receiving_ops: HashSet<OpId> = receiving_ops.into_iter().collect();
    paying_bundle
        .bundle
        .known_transitions
        .iter()
        .find(|kt| kt.transition.transition_type == TS_MINT && receiving_ops.contains(&kt.opid))
        .map(|kt| kt.opid)
}

/// Interpret an error returned by the sender proxy to `ack.get`, requested while waiting for the
/// recipients' ACKs.
///
/// The only error with a safe interpretation is the proxy no longer knowing the operation (e.g.
/// it dropped its data): the ACKs cannot be retrieved anymore, so the caller falls back to
/// checking whether the TX was broadcast. That case returns `Ok(())`. Any other proxy response
/// cannot be unambiguously interpreted safely and is surfaced as an error.
///
/// An invalid content signature is not a valid answer to `ack.get`, which carries no content, so
/// it's surfaced as a generic proxy error: [`Error::InvalidContentSignature`] is only returned
/// for a batch settled as untrusted (see `settle_untrusted_batch`), which is what denying its
/// fail relies upon.
fn check_get_ack_error(err: JsonRpcError) -> Result<(), Error> {
    let details = err.details();
    match map_proxy_error(err) {
        Error::OperationNotFound => Ok(()),
        Error::InvalidContentSignature => Err(Error::Proxy { details }),
        e => Err(e),
    }
}

pub trait WalletOnline: WalletOffline {
    fn blockchain_resolver(&self) -> ChainResolver<'_> {
        ChainResolver {
            inner: &self.online_data().as_ref().unwrap().resolver,
        }
    }

    fn check_fee_rate(&self, fee_rate: u64) -> Result<FeeRate, Error> {
        #[cfg(test)]
        if skip_check_fee_rate() {
            return Ok(FeeRate::from_sat_per_vb(fee_rate).unwrap());
        };
        if fee_rate < MIN_FEE_RATE {
            return Err(Error::InvalidFeeRate {
                details: format!("value under minimum {MIN_FEE_RATE}"),
            });
        }
        let Some(fee_rate) = FeeRate::from_sat_per_vb(fee_rate) else {
            return Err(Error::InvalidFeeRate {
                details: s!("value overflows"),
            });
        };
        Ok(fee_rate)
    }

    fn sync_impl(&mut self, txn: &DbTxn, options: SyncOptions) -> Result<(), Error> {
        self.sync_bdk_and_db_txos(txn, options, false)
    }

    fn broadcast_tx(&self, tx: BdkTransaction) -> Result<BdkTransaction, Error> {
        let txid = tx.compute_txid().to_string();
        #[cfg(test)]
        if mock_broadcast_fail() {
            return Err(Error::FailedBroadcast {
                details: s!("mocked broadcast failure"),
            });
        }
        let indexer = self.indexer();
        match indexer.broadcast(&tx) {
            Ok(_) => {
                debug!(self.logger(), "Broadcasted TX with ID '{}'", txid);
                Ok(tx)
            }
            Err(e) => {
                match e {
                    #[cfg(feature = "bitcoind")]
                    IndexerError::Bitcoind(ref e) => {
                        let err_str = e.to_string();
                        if err_str.contains("min relay fee not met")
                            || err_str.contains("mempool min fee not met")
                        {
                            return Err(Error::MinFeeNotMet { txid: txid.clone() });
                        } else if err_str.contains("Fee exceeds maximum configured")
                            || err_str.contains("max-fee-exceeded")
                        {
                            return Err(Error::MaxFeeExceeded { txid: txid.clone() });
                        }
                    }
                    #[cfg(feature = "electrum")]
                    IndexerError::Electrum(ref e) => {
                        let err_str = e.to_string();
                        if err_str.contains("min relay fee not met")
                            || err_str.contains("mempool min fee not met")
                        {
                            return Err(Error::MinFeeNotMet { txid: txid.clone() });
                        } else if err_str.contains("Fee exceeds maximum configured") {
                            return Err(Error::MaxFeeExceeded { txid: txid.clone() });
                        }
                    }
                    #[cfg(feature = "esplora")]
                    IndexerError::Esplora(ref e) => {
                        if let EsploraError::HttpResponse { message, .. } = e {
                            if message.contains("min relay fee not met") {
                                return Err(Error::MinFeeNotMet { txid: txid.clone() });
                            } else if message.contains("Fee exceeds maximum configured") {
                                return Err(Error::MaxFeeExceeded { txid: txid.clone() });
                            }
                        }
                    }
                }
                if indexer.get_tx_confirmations(&txid)?.is_none() {
                    return Err(Error::FailedBroadcast {
                        details: e.to_string(),
                    });
                }
                Ok(tx)
            }
        }
    }

    fn broadcast_psbt(&mut self, txn: &DbTxn, signed_psbt: &Psbt) -> Result<BdkTransaction, Error> {
        let tx = signed_psbt
            .clone()
            .extract_tx()
            .map_err(InternalError::from)?;
        self.broadcast_signed_tx(txn, tx)
    }

    fn broadcast_signed_tx(
        &mut self,
        txn: &DbTxn,
        tx: BdkTransaction,
    ) -> Result<BdkTransaction, Error> {
        let tx = self.broadcast_tx(tx)?;

        // apply the broadcast TX into BDK directly so its outputs are immediately visible
        // (revealed change SPKs match without needing a wallet sync)
        let seen_at = now().unix_timestamp() as u64;
        self.bdk_wallet_mut()
            .apply_unconfirmed_txs([(tx.clone(), seen_at)]);
        // the TX is on the network now and the enclosing transaction may still fail or take a
        // while to commit: keep a copy on disk so a crash cannot lose it
        self.flush_bdk_pending()?;

        // promote any newly-known colored UTXOs (e.g. the change output) from
        // exists=false to exists=true in the rgb_lib DB
        let pending_witness_scripts = self.reconcile_pending_witness(txn)?;
        self.update_db_colored_txos_from_bdk(txn, false, &pending_witness_scripts)?;

        let input_outpoints: Vec<Outpoint> = tx
            .input
            .iter()
            .map(|i| Outpoint::from(i.previous_output))
            .collect();
        for outpoint in &input_outpoints {
            if let Some(db_txo) = txn.get_txo(outpoint)? {
                let mut db_txo: DbTxoActMod = db_txo.into();
                db_txo.spent = ActiveValue::Set(true);
                txn.update_txo(db_txo)?;
            }
        }
        // the inputs are spent now, release the reservations of the pending transfer
        txn.del_colored_reserved_txos_by_outpoints(&input_outpoints)?;

        Ok(tx)
    }

    fn reserve_vanilla_txos(
        &self,
        txn: &DbTxn,
        psbt: &Psbt,
        r#type: WalletTransactionType,
    ) -> Result<(), Error> {
        let txid = psbt.unsigned_tx.compute_txid().to_string();
        let wt_idx = txn.set_wallet_transaction(DbWalletTransactionActMod {
            txid: ActiveValue::Set(txid),
            r#type: ActiveValue::Set(r#type),
            ..Default::default()
        })?;
        // an input already reserved by another operation keeps that reservation: only a drain,
        // which spends all the UTXOs of the wallet, selects one
        let reserved: HashSet<BdkOutPoint> = txn
            .iter_reserved_txos()?
            .into_iter()
            .map(BdkOutPoint::from)
            .collect();
        let reservations: Vec<DbReservedTxoActMod> = psbt
            .unsigned_tx
            .input
            .iter()
            .filter(|i| !reserved.contains(&i.previous_output))
            .map(|i| DbReservedTxoActMod {
                txid: ActiveValue::Set(i.previous_output.txid.to_string()),
                vout: ActiveValue::Set(i.previous_output.vout),
                reserved_for_vanilla: ActiveValue::Set(Some(wt_idx)),
                ..Default::default()
            })
            .collect();
        txn.set_reserved_txos(reservations)?;
        Ok(())
    }

    fn reserve_colored_txos(
        &self,
        txn: &DbTxn,
        psbt: &Psbt,
        batch_transfer_idx: i32,
    ) -> Result<(), Error> {
        let reservations: Vec<DbReservedTxoActMod> = psbt
            .unsigned_tx
            .input
            .iter()
            .map(|i| DbReservedTxoActMod {
                txid: ActiveValue::Set(i.previous_output.txid.to_string()),
                vout: ActiveValue::Set(i.previous_output.vout),
                reserved_for_colored: ActiveValue::Set(Some(batch_transfer_idx)),
                ..Default::default()
            })
            .collect();
        txn.set_reserved_txos(reservations)?;
        Ok(())
    }

    /// Check that the PSBT being ended is of the given vanilla operation, as recorded when it
    /// was begun: an RGB operation (which has a transfer directory) or another vanilla one would
    /// be completed skipping its checks and steps.
    ///
    /// A PSBT of no operation the wallet has begun, which includes the one of a dry run, is
    /// refused, unless the wallet shares its operations: it then ends the ones other wallets
    /// have begun, which it has no record of.
    fn check_vanilla_end(
        &self,
        txn: &DbTxn,
        psbt: &Psbt,
        r#type: WalletTransactionType,
    ) -> Result<(), Error> {
        let txid = psbt.unsigned_tx.compute_txid().to_string();
        if self.get_transfer_dir(&txid).exists() {
            return Err(Error::WrongOperation { txid });
        }
        match txn.get_wallet_transaction_with_reserved_txos_by_txid(&txid)? {
            Some((wallet_transaction, _)) if wallet_transaction.r#type != r#type => {
                Err(Error::WrongOperation { txid })
            }
            Some(_) => Ok(()),
            None if self.shares_operations() => Ok(()),
            None => Err(Error::UnknownTransfer { txid }),
        }
    }

    fn finalize_vanilla_wallet_transaction(
        &self,
        txn: &DbTxn,
        psbt: &Psbt,
        r#type: WalletTransactionType,
    ) -> Result<(), Error> {
        let txid = psbt.unsigned_tx.compute_txid().to_string();
        match txn.get_wallet_transaction_with_reserved_txos_by_txid(&txid)? {
            Some((_wt, reservations)) => {
                txn.del_reserved_txos(&reservations)?;
            }
            None => {
                txn.set_wallet_transaction(DbWalletTransactionActMod {
                    txid: ActiveValue::Set(txid),
                    r#type: ActiveValue::Set(r#type),
                    ..Default::default()
                })?;
            }
        }
        Ok(())
    }

    fn broadcast_and_update_rgb(
        &mut self,
        txn: &DbTxn,
        stock: &mut RgbStock<'_>,
        signed_tx: BdkTransaction,
        fascia: Fascia,
    ) -> Result<BdkTransaction, Error> {
        let tx = self.broadcast_signed_tx(txn, signed_tx)?;
        stock.consume_fascia(fascia, None)?;
        Ok(tx)
    }

    fn create_split_tx(
        &mut self,
        inputs: &[BdkOutPoint],
        addresses: &Vec<ScriptBuf>,
        size: u32,
        fee_rate: FeeRate,
    ) -> Result<Psbt, bdk_wallet::error::CreateTxError> {
        let change = self.reuses_address(KeychainKind::Internal).then(|| {
            self.get_first_address(KeychainKind::Internal)
                .script_pubkey()
        });
        let mut tx_builder = self.bdk_wallet_mut().build_tx();
        tx_builder
            .add_utxos(inputs)
            .map_err(|_| bdk_wallet::error::CreateTxError::UnknownUtxo)?
            .manually_selected_only()
            .fee_rate(fee_rate);
        for address in addresses {
            tx_builder.add_recipient(address.clone(), BdkAmount::from_sat(size as u64));
        }
        if let Some(change) = change {
            tx_builder.drain_to(change);
        }
        let mut psbt = tx_builder.finish()?;
        self.add_non_witness_utxos(&mut psbt);
        Ok(psbt)
    }

    fn create_utxos_begin_impl(
        &mut self,
        txn: &DbTxn,
        up_to: bool,
        num: Option<u8>,
        size: Option<u32>,
        fee_rate: u64,
        skip_sync: bool,
        dry_run: bool,
    ) -> Result<Psbt, Error> {
        let fee_rate_checked = self.check_fee_rate(fee_rate)?;

        if !skip_sync {
            self.sync_wallet(
                txn,
                SyncOptions {
                    keychain: SyncKeychain::Vanilla {
                        lookback: self.vanilla_sync_lookback(),
                    },
                    strategy: SyncStrategy::FastSync,
                },
                false,
            )?;
        }

        let unspent_txos = txn.get_unspent_txos(vec![])?;
        let unspents = txn.get_rgb_allocations(unspent_txos, None, None, None, None)?;

        let mut utxos_to_create = num.unwrap_or(UTXO_NUM);
        if up_to {
            let reserved = self.get_reserved_colored_outpoints(txn)?;
            let allocatable = self
                .get_available_allocations(unspents, &reserved, None)?
                .len();
            // compare in usize since the count of allocatable UTXOs can exceed u8::MAX
            if allocatable >= utxos_to_create as usize {
                return Err(Error::AllocationsAlreadyAvailable);
            }
            // allocatable < utxos_to_create <= u8::MAX, so the conversion cannot fail
            utxos_to_create -=
                u8::try_from(allocatable).expect("allocatable count cannot exceed u8::MAX");
        }
        debug!(
            self.logger(),
            "Will try to create {} UTXOs", utxos_to_create
        );

        let reserved: HashSet<BdkOutPoint> = self
            .get_reserved_vanilla_outpoints(txn)?
            .into_iter()
            .collect();
        let (inputs, usable_btc_amount) = self.internal_unspents().fold(
            (Vec::new(), 0u64),
            |(mut inputs, usable_btc_amount), u| {
                let outpoint = u.outpoint;
                let value = u.txout.value.to_sat();
                if reserved.contains(&outpoint) {
                    (inputs, usable_btc_amount)
                } else {
                    inputs.push(outpoint);
                    let usable_btc_amount = usable_btc_amount
                        .checked_add(value)
                        .expect("total UTXO value cannot exceed u64::MAX");
                    (inputs, usable_btc_amount)
                }
            },
        );
        let utxo_size = size.unwrap_or(UTXO_SIZE);
        if utxo_size == 0 {
            return Err(Error::InvalidAmountZero);
        }
        let possible_utxos = usable_btc_amount / utxo_size as u64;
        let max_possible_utxos: u8 = if possible_utxos > u8::MAX as u64 {
            u8::MAX
        } else {
            possible_utxos as u8
        };
        let mut btc_needed: u64 = (utxo_size as u64 * utxos_to_create as u64) + 1000;
        let mut btc_available: u64 = 0;
        let num_try_creating = min(utxos_to_create, max_possible_utxos);
        let mut addresses = vec![];
        for _i in 0..num_try_creating {
            addresses.push(
                self.get_output_address(KeychainKind::External)?
                    .script_pubkey(),
            );
        }
        while !addresses.is_empty() {
            match self.create_split_tx(&inputs, &addresses, utxo_size, fee_rate_checked) {
                Ok(psbt) => {
                    if !dry_run {
                        self.reserve_vanilla_txos(txn, &psbt, WalletTransactionType::CreateUtxos)?;
                    }
                    return Ok(psbt);
                }
                Err(e) => {
                    (btc_needed, btc_available) = match e {
                        bdk_wallet::error::CreateTxError::CoinSelection(InsufficientFunds {
                            needed,
                            available,
                        }) => (needed.to_sat(), available.to_sat()),
                        bdk_wallet::error::CreateTxError::OutputBelowDustLimit(_) => {
                            return Err(Error::OutputBelowDustLimit);
                        }
                        _ => {
                            return Err(Error::Internal {
                                details: e.to_string(),
                            });
                        }
                    };
                    addresses.pop()
                }
            };
        }
        Err(Error::InsufficientBitcoins {
            needed: btc_needed,
            available: btc_available,
        })
    }

    fn create_utxos_end_impl(&mut self, txn: &DbTxn, signed_psbt: &Psbt) -> Result<u8, Error> {
        self.check_vanilla_end(txn, signed_psbt, WalletTransactionType::CreateUtxos)?;
        self.finalize_vanilla_wallet_transaction(
            txn,
            signed_psbt,
            WalletTransactionType::CreateUtxos,
        )?;

        // the created UTXOs are registered before broadcasting, so that one on an address that also
        // receives transfers (see WalletData::address_reuse_colored_auto) isn't taken for a payment
        // that is still waiting for its transfer to be accepted
        let unsigned_tx = &signed_psbt.unsigned_tx;
        let txid = unsigned_tx.compute_txid().to_string();
        for (vout, output) in unsigned_tx.output.iter().enumerate() {
            if matches!(
                self.bdk_wallet()
                    .spk_index()
                    .index_of_spk(output.script_pubkey.clone()),
                Some((KeychainKind::External, _))
            ) {
                txn.set_txo(DbTxoActMod {
                    txid: ActiveValue::Set(txid.clone()),
                    vout: ActiveValue::Set(vout as u32),
                    btc_amount: ActiveValue::Set(output.value.to_sat().to_string()),
                    spent: ActiveValue::Set(false),
                    exists: ActiveValue::Set(false),
                    pending_witness: ActiveValue::Set(false),
                    ..Default::default()
                })?;
            }
        }

        let tx = self.broadcast_psbt(txn, signed_psbt)?;

        let mut num_utxos_created = 0;
        let bdk_utxos: Vec<LocalOutput> = self.bdk_wallet().list_unspent().collect();
        let txid = tx.compute_txid();
        for utxo in bdk_utxos.into_iter() {
            if utxo.outpoint.txid == txid && utxo.keychain == KeychainKind::External {
                num_utxos_created += 1
            }
        }

        Ok(num_utxos_created)
    }

    fn drain_to_begin_impl(
        &mut self,
        txn: &DbTxn,
        address: String,
        fee_rate: u64,
        dry_run: bool,
    ) -> Result<Psbt, Error> {
        let fee_rate_checked = self.check_fee_rate(fee_rate)?;

        self.sync_wallet(
            txn,
            SyncOptions {
                keychain: SyncKeychain::Colored,
                strategy: SyncStrategy::FastSync,
            },
            false,
        )?;
        self.sync_wallet(
            txn,
            SyncOptions {
                keychain: SyncKeychain::Vanilla {
                    lookback: self.vanilla_sync_lookback(),
                },
                strategy: SyncStrategy::FastSync,
            },
            false,
        )?;

        let script_pubkey = self.get_script_pubkey(&address)?;

        let mut tx_builder = self.bdk_wallet_mut().build_tx();
        tx_builder
            .drain_wallet()
            .drain_to(script_pubkey)
            .fee_rate(fee_rate_checked);

        let mut psbt = tx_builder.finish().map_err(|e| match e {
            bdk_wallet::error::CreateTxError::CoinSelection(InsufficientFunds {
                needed,
                available,
            }) => Error::InsufficientBitcoins {
                needed: needed.to_sat(),
                available: available.to_sat(),
            },
            bdk_wallet::error::CreateTxError::OutputBelowDustLimit(_) => {
                Error::OutputBelowDustLimit
            }
            _ => Error::Internal {
                details: e.to_string(),
            },
        })?;
        self.add_non_witness_utxos(&mut psbt);

        if !dry_run {
            self.reserve_vanilla_txos(txn, &psbt, WalletTransactionType::Drain)?;
        }

        Ok(psbt)
    }

    fn drain_to_end_impl(
        &mut self,
        txn: &DbTxn,
        signed_psbt: &Psbt,
    ) -> Result<BdkTransaction, Error> {
        self.check_vanilla_end(txn, signed_psbt, WalletTransactionType::Drain)?;
        self.finalize_vanilla_wallet_transaction(txn, signed_psbt, WalletTransactionType::Drain)?;
        let tx = self.broadcast_psbt(txn, signed_psbt)?;
        Ok(tx)
    }

    fn supports_out_of_band_exchange(&self) -> bool {
        true
    }

    /// Whether the outgoing operations of the wallet are shared with other wallets (e.g. multisig
    /// cosigners), each ending them on its own, so that one may find the signed TX of an
    /// operation it's ending already revoked on the sender proxy by another.
    fn shares_operations(&self) -> bool {
        false
    }

    /// Whether the data of a handled incoming transfer can be deleted from the recipient proxy
    /// (`transfer.retrieved`), which is not the case when other wallets sharing the invoice (e.g.
    /// multisig cosigners) still need to download it.
    fn releases_received_transfer_data(&self) -> bool {
        true
    }

    /// Whether the wallet accepts mints of bridged assets paying it (see
    /// [`get_received_mint`](RgbWalletOpsOffline::get_received_mint)).
    fn accepts_received_mints(&self) -> bool {
        true
    }

    fn get_hub_fail_status(&self, _batch_transfer_idx: i32) -> Result<bool, Error> {
        Ok(false)
    }

    fn set_hub_accept_status(&self, _batch_transfer_idx: i32) -> Result<Option<bool>, Error> {
        #[cfg(test)]
        if mock_hub_accept_pending() {
            return Ok(None);
        }
        Ok(Some(true))
    }

    fn set_hub_fail_status(&self, _batch_transfer_idx: i32) -> Result<(), Error> {
        Ok(())
    }

    /// Clear the pending witness flag of the TXOs flagged for witness receives that are not pending
    /// anymore, as they would otherwise never become spendable. The TXOs are identified by their
    /// outpoint (the one registered when accepting the consignment) or by the script they pay (one
    /// detected by a sync, e.g. when the counterparty broadcasts before its consignment gets
    /// refused). Pending witness scripts are left to [`WalletCore::reconcile_pending_witness`],
    /// which keeps watching them for a grace time in case the counterparty broadcasts anyway.
    fn unflag_pending_witness_txos(
        &self,
        txn: &DbTxn,
        outpoints: &HashSet<Outpoint>,
        scripts: &HashSet<ScriptBuf>,
    ) -> Result<(), Error> {
        for txo in txn.iter_pending_witness_txos()? {
            let outpoint = txo.outpoint();
            let pays_script = || {
                self.bdk_wallet()
                    .tx_graph()
                    .get_txout(outpoint.clone().into())
                    .is_some_and(|txout| scripts.contains(&txout.script_pubkey))
            };
            if !outpoints.contains(&outpoint) && !pays_script() {
                continue;
            }
            let mut txo: DbTxoActMod = txo.into();
            txo.pending_witness = ActiveValue::Set(false);
            txn.update_txo(txo)?;
        }
        Ok(())
    }

    /// Clear the pending witness flag of the TXOs flagged for the witness receives of a batch
    /// transfer being failed.
    fn clean_failed_witness_receives(
        &self,
        txn: &DbTxn,
        batch_transfer: &DbBatchTransfer,
    ) -> Result<(), Error> {
        if !batch_transfer.incoming {
            return Ok(());
        }
        let mut outpoints = HashSet::new();
        let mut scripts = HashSet::new();
        for transfer in txn.get_batch_transfer_transfers(batch_transfer.idx)? {
            let vout = match transfer.recipient_type {
                Some(RecipientTypeFull::Witness { vout }) => vout,
                _ => continue,
            };
            if let (Some(txid), Some(vout)) = (&batch_transfer.txid, vout) {
                outpoints.insert(Outpoint {
                    txid: txid.clone(),
                    vout,
                });
            }
            // a script shared with other transfers (reusable invoice or reused address) is left to
            // the pending witness reconciliation, as its other TXOs may belong to transfers that are
            // still pending
            if transfer.receive_dir.is_none()
                && let Some(recipient_id) = transfer.recipient_id
                && let Some(script) = script_buf_from_recipient_id(recipient_id)?
            {
                scripts.insert(script);
            }
        }
        if outpoints.is_empty() && scripts.is_empty() {
            return Ok(());
        }
        self.unflag_pending_witness_txos(txn, &outpoints, &scripts)
    }

    fn fail_batch_transfer(
        &self,
        txn: &DbTxn,
        batch_transfer: &DbBatchTransfer,
    ) -> Result<DbBatchTransfer, Error> {
        self.set_hub_fail_status(batch_transfer.idx)?;
        self.clean_failed_witness_receives(txn, batch_transfer)?;
        txn.del_reserved_txos_for_batch_transfer(batch_transfer.idx)?;
        let mut updated_batch_transfer: DbBatchTransferActMod = batch_transfer.clone().into();
        updated_batch_transfer.status = ActiveValue::Set(TransferStatus::Failed);
        txn.update_batch_transfer(&mut updated_batch_transfer)
    }

    /// Revoke the stored signed TXs for an outgoing operation on the sender proxy (`ack.clean`).
    /// An operation with nothing registered on a sender proxy (legacy, or whose recipients are
    /// all out-of-band) has nothing to revoke and is reported as [`CleanAckOutcome::Revoked`].
    fn clean_sender_ack(
        &self,
        txn: &DbTxn,
        batch_transfer: &DbBatchTransfer,
        db_data: &DbData,
    ) -> Result<CleanAckOutcome, Error> {
        let Some(seed) = &batch_transfer.operation_secret_key else {
            // legacy: nothing to clean
            return Ok(CleanAckOutcome::Revoked);
        };
        let bt_data = batch_transfer.get_transfers(&db_data.asset_transfers, &db_data.transfers)?;
        // only the transfers registered on the sender proxy (out-of-band ones are not)
        let mut transfer_ids: Vec<String> = vec![];
        let mut sender_proxy = None;
        for atd in &bt_data.asset_transfers_data {
            for t in &atd.transfers {
                let transfer_sender_proxy = txn
                    .get_transfer_transport_endpoints_data(t.idx)?
                    .into_iter()
                    .find(|(tte, _)| tte.kind == TransportEndpointKind::SenderProxy)
                    .map(|(_, ce)| ce.endpoint);
                let Some(transfer_sender_proxy) = transfer_sender_proxy else {
                    continue;
                };
                if let Some(tid) = &t.proxy_transfer_id {
                    transfer_ids.push(tid.clone());
                }
                if sender_proxy.is_none() {
                    sender_proxy = Some(transfer_sender_proxy);
                }
            }
        }
        let Some(sender_proxy) = sender_proxy else {
            // no sender proxy (all recipients out-of-band): nothing to clean
            return Ok(CleanAckOutcome::Revoked);
        };
        let seed: [u8; 32] = seed.clone().try_into().map_err(|_| Error::Internal {
            details: s!("invalid operation secret key"),
        })?;
        let sk = ed25519_from_seed(&seed);
        clean_ack_signed(&ProxyClient::new(&sender_proxy)?, &transfer_ids, &sk)
    }

    fn try_fail_batch_transfer(
        &mut self,
        txn: &DbTxn,
        batch_transfer: &DbBatchTransfer,
        db_data: &DbData,
        revoke_released: bool,
    ) -> Result<TryFailBatchTransferOutcome, Error> {
        // an outgoing transfer is expired once its expiration has passed on the sender proxy's
        // clock too, as the proxy may release its TX until then
        let expired = if batch_transfer.incoming {
            incoming_expired(batch_transfer, now().unix_timestamp())
        } else {
            expired_beyond_skew_margin(batch_transfer)
        };
        let updated_batch_transfer = match self.refresh_transfer(
            txn,
            batch_transfer,
            db_data,
            &[],
            true,
        ) {
            // our own broadcast of an outgoing TX was refused for its fee. An incoming TX may
            // still be broadcast by others (released by the sender proxy, or carried by a
            // donation's consignment): it's handled below, failing the transfer only once expired
            Err(Error::MinFeeNotMet { txid: _ }) | Err(Error::MaxFeeExceeded { txid: _ })
                if !batch_transfer.incoming =>
            {
                Ok(None)
            }
            // the sender proxy lost the operation or serves an invalid ACK signature: the
            // refresh fails the transfer itself once its broadcast deadline has passed, until
            // then the signed TX may still be broadcast by a recipient, so the fail is denied
            Err(Error::OperationNotFound) | Err(Error::InvalidContentSignature)
                if !batch_transfer.incoming =>
            {
                info!(
                    self.logger(),
                    "Sender proxy cannot be relied upon, fail denied until the broadcast deadline"
                );
                return Ok(TryFailBatchTransferOutcome::Denied);
            }
            // a transfer that keeps failing to refresh (e.g. its ACK can't be posted or
            // retrieved) would otherwise never be failed; once expired its TX should no longer
            // be broadcast by the sender, so it's safe to fail it, while before that the
            // error could be transient and the transfer could still complete
            Err(e) if expired => {
                warn!(
                    self.logger(),
                    "Failing expired transfer that failed to refresh: {e}"
                );
                Ok(None)
            }
            Err(e) => Err(e),
            Ok(v) => Ok(v),
        }?;
        // if the status changed after the refresh, the transfer progressed
        if let Some(updated) = updated_batch_transfer {
            // the refresh may have failed the batch itself (e.g. it discovered a recipient NACK);
            // that is exactly the outcome a deliberate fail wanted, so report it as failed
            if updated.status == TransferStatus::Failed {
                return Ok(TryFailBatchTransferOutcome::Failed);
            }
            return Ok(TryFailBatchTransferOutcome::Refreshed);
        }
        // the refresh above may have been the first to check a received mint (see `is_mint`): the
        // fail is denied, as a mint expires only by its lock, which may have been made already, in
        // which case the mint completes whatever the recipient does, on an output the failed
        // receive would no longer track
        if batch_transfer.incoming && self.is_mint(batch_transfer, db_data)? {
            return Ok(TryFailBatchTransferOutcome::Denied);
        }
        // the status didn't change: before failing an outgoing transfer make sure its TX is not
        // on-chain already (a recipient holding the TX may have broadcast it), in which case the
        // transfer progresses instead
        if !batch_transfer.incoming
            && batch_transfer.status == TransferStatus::WaitingCounterparty
            && self
                .complete_batch_if_tx_on_chain(txn, batch_transfer)?
                .is_some()
        {
            return Ok(TryFailBatchTransferOutcome::Refreshed);
        }
        let send_cancelled = self.is_send_cancelled(batch_transfer);
        // an outgoing transfer every recipient ACKed has had its TX released: if it's still waiting
        // for the counterparty (e.g. its TX is not broadcast as an invoice has expired) it can only
        // be failed after spending one of the TX inputs (v1.0-changes-spec.md 6.1), which is not
        // supported, or once one of them has been spent by another confirmed transaction, which the
        // refresh above detects. A send cancelled when it was ended (see `is_send_cancelled`) is an
        // exception: its signed TX was revoked before any recipient could obtain it. Only a send
        // cancelled by an earlier version of the wallet can be waiting for the counterparty, as a
        // send is no longer ended again once saved as such
        if !batch_transfer.incoming
            && batch_transfer.status == TransferStatus::WaitingCounterparty
            && !send_cancelled
        {
            // read from the DB, as the refresh above may have just stored the ACKs
            let transfers = txn.get_batch_transfer_transfers(batch_transfer.idx)?;
            if !transfers.is_empty() && transfers.iter().all(|t| t.ack == Some(true)) {
                info!(
                    self.logger(),
                    "Every recipient ACKed the transfer, fail denied"
                );
                return Ok(TryFailBatchTransferOutcome::Denied);
            }
        }
        // for a deliberate fail of an outgoing non-donation operation, revoke the released signed
        // TXs on the sender proxy first
        if revoke_released && !batch_transfer.incoming {
            match self.clean_sender_ack(txn, batch_transfer, db_data)? {
                CleanAckOutcome::Revoked => {}
                // once every recipient has ACKed the sender proxy no longer tells an operation
                // whose signed TX was revoked apart from one whose signed TX was released. A send
                // cancelled when it was ended had it revoked then, before any recipient could
                // obtain it, so it's failed. The proxy is still asked, as it may have restored its
                // data from before the revocation (e.g. from a backup): it's then revoked again,
                // unless a recipient ACKed and obtained it meanwhile, a risk that is accepted
                CleanAckOutcome::Released if send_cancelled => {
                    info!(
                        self.logger(),
                        "Every recipient ACKed the send cancelled when it was ended, failing it"
                    );
                }
                // the TX was already released to a recipient, who may still broadcast it: deny
                CleanAckOutcome::Released => return Ok(TryFailBatchTransferOutcome::Denied),
                // the proxy no longer knows the operation (e.g. it dropped its data), so whether
                // the TX was released cannot be known. Only an operation that completed send_end
                // had a signed TX registered: as recommended by v1.0-changes-spec.md 6.2, it is
                // failed only once its broadcast deadline (expiration plus the proxy retention
                // grace) has passed on the proxy's clock too, since until then the proxy may
                // recover the operation (e.g. from a backup) and hand out the TX, while recipients
                // that obtained the TX have time to broadcast it, which the chain check above
                // detects. The residual risk of a TX broadcast after that is accepted
                CleanAckOutcome::Unknown
                    if batch_transfer.status == TransferStatus::WaitingCounterparty =>
                {
                    if !broadcast_deadline_passed_beyond_skew_margin(batch_transfer) {
                        info!(
                            self.logger(),
                            "Operation unknown to the sender proxy, fail denied until its broadcast deadline"
                        );
                        return Ok(TryFailBatchTransferOutcome::Denied);
                    }
                    warn!(
                        self.logger(),
                        "Failing an operation unknown to the sender proxy past its broadcast deadline: its TX can still be broadcast if it was released before the proxy lost the operation"
                    );
                }
                // an operation that didn't complete send_end (still Initiated) never had a signed
                // TX registered, so the proxy is expected not to know it and nothing can have
                // been released
                CleanAckOutcome::Unknown => {}
            }
        }
        // a blind receive keeps its blinded UTXO reserved while a transfer to the invoice can
        // still be downloaded
        if batch_transfer.incoming
            && batch_transfer.status == TransferStatus::WaitingCounterparty
            && !self.blind_receive_may_be_failed(txn, batch_transfer, db_data)?
        {
            info!(
                self.logger(),
                "A transfer to the blind invoice may still be downloaded, fail denied"
            );
            return Ok(TryFailBatchTransferOutcome::Denied);
        }
        self.fail_batch_transfer(txn, batch_transfer)?;
        Ok(TryFailBatchTransferOutcome::Failed)
    }

    /// Whether the given batch transfer is a send cancelled when it was ended: its signed TX was
    /// revoked on the sender proxy after a post error, before any recipient could obtain it, so
    /// the send can no longer complete (see `send_end_impl`).
    fn is_send_cancelled(&self, batch_transfer: &DbBatchTransfer) -> bool {
        !batch_transfer.incoming
            && batch_transfer.txid.as_ref().is_some_and(|txid| {
                self.get_transfer_dir(txid)
                    .join(SEND_CANCELLED_FILE)
                    .exists()
            })
    }

    /// Whether the given batch transfer is a mint that has not reached mint_end yet.
    ///
    /// A mint batch carries a single main transition, the mint of one asset (the allocations of
    /// other assets moved along are not among its transfers), so a mint is never mixed with other
    /// transitions. Were it ever, the whole batch would still follow the mint flow (posted before
    /// signing, never registered on the sender proxy, broadcast by mint_end), so any mint
    /// transition makes the batch a mint.
    fn is_pending_mint(batch_transfer: &DbBatchTransfer, db_data: &DbData) -> bool {
        if batch_transfer.incoming
            || batch_transfer.status != TransferStatus::Initiated
            || batch_transfer.txid.is_none()
        {
            return false;
        }
        db_data.asset_transfers.iter().any(|at| {
            at.batch_transfer_idx == batch_transfer.idx
                && at.transition_type == Some(TypeOfTransition::Mint)
        })
    }

    fn fail_transfers_impl(
        &mut self,
        txn: &DbTxn,
        batch_transfer_idx: Option<i32>,
        no_asset_only: bool,
        skip_sync: bool,
    ) -> Result<FailTransfersOutcome, Error> {
        if !skip_sync {
            self.sync_wallet(
                txn,
                SyncOptions {
                    keychain: SyncKeychain::Colored,
                    strategy: SyncStrategy::FastSync,
                },
                false,
            )?;
        }

        let db_data = txn.get_db_data(false)?;
        let mut transfers_changed = false;
        let mut cannot_fail = false;

        if let Some(batch_transfer_idx) = batch_transfer_idx {
            let batch_transfer =
                txn.get_batch_transfer_or_fail(batch_transfer_idx, &db_data.batch_transfers)?;

            if !batch_transfer.is_fallible() {
                return Ok(FailTransfersOutcome {
                    transfers_changed: false,
                    cannot_fail: true,
                });
            }

            // a mint doesn't expire by a timestamp but by its lock
            if self.is_mint(&batch_transfer, &db_data)? {
                let failed = !batch_transfer.incoming
                    && !no_asset_only
                    && self.fail_expired_mint(txn, &batch_transfer)?;
                return Ok(FailTransfersOutcome {
                    transfers_changed: failed,
                    cannot_fail: !failed,
                });
            }

            // a transfer waiting for the counterparty's broadcast can only be failed once it has
            // expired, since the TX may still be broadcast before then
            if batch_transfer.status == TransferStatus::WaitingBroadcast {
                let expired = incoming_expired(&batch_transfer, now().unix_timestamp());
                if !expired {
                    return Ok(FailTransfersOutcome {
                        transfers_changed: false,
                        cannot_fail: true,
                    });
                }
            }

            if no_asset_only {
                let asset_transfers = batch_transfer.get_asset_transfers(&db_data.asset_transfers);
                let connected_assets = asset_transfers.iter().any(|t| t.asset_id.is_some());
                if connected_assets {
                    return Ok(FailTransfersOutcome {
                        transfers_changed: false,
                        cannot_fail: true,
                    });
                }
            }

            transfers_changed = true;
            // a deliberate fail (explicit batch idx) revokes any released signed TXs first
            if !matches!(
                self.try_fail_batch_transfer(txn, &batch_transfer, &db_data, true)?,
                TryFailBatchTransferOutcome::Failed
            ) {
                cannot_fail = true;
            }
        } else {
            // fail all expired transfers that are in a fallible status; an outgoing one is expired
            // once its expiration has passed on the sender proxy's clock too (ack.get reports no
            // expiration), as the proxy may release its TX until then. A mint never expires by a
            // timestamp: its recipient fails it at refresh once its lock has expired, its sender
            // once its lock is found expired below
            let now = now().unix_timestamp();
            let mut expired_transfers = vec![];
            let mut sent_mints = vec![];
            for t in db_data.batch_transfers.iter().filter(|t| t.is_fallible()) {
                if self.is_mint(t, &db_data)? {
                    if !t.incoming {
                        sent_mints.push(t);
                    }
                    continue;
                }
                let expired = if t.incoming {
                    incoming_expired(t, now)
                } else {
                    expired_beyond_skew_margin(t)
                };
                if expired {
                    expired_transfers.push(t);
                }
            }
            for batch_transfer in expired_transfers {
                if no_asset_only {
                    let connected_assets = batch_transfer
                        .get_asset_transfers(&db_data.asset_transfers)
                        .iter()
                        .any(|t| t.asset_id.is_some());
                    if connected_assets {
                        continue;
                    }
                }
                // expired transfers: the proxy operation has lapsed, no need to revoke released TXs
                if !matches!(
                    self.try_fail_batch_transfer(txn, batch_transfer, &db_data, false)?,
                    TryFailBatchTransferOutcome::Denied
                ) {
                    transfers_changed = true;
                }
            }
            // a mint whose lock can't be checked now (e.g. no EVM RPC URL is configured for its
            // chain) is left for a later call, not to block the others
            if !no_asset_only {
                for batch_transfer in sent_mints {
                    match self.fail_expired_mint(txn, batch_transfer) {
                        Ok(failed) => transfers_changed |= failed,
                        Err(e) => warn!(
                            self.logger(),
                            "Cannot check the lock of mint {}: {e}", batch_transfer.idx
                        ),
                    }
                }
            }
        }

        Ok(FailTransfersOutcome {
            transfers_changed,
            cannot_fail,
        })
    }

    fn wallet_specific_consistency_checks(&mut self, _txn: &DbTxn) -> Result<(), Error>;

    fn check_consistency(&mut self, txn: &DbTxn) -> Result<(), Error> {
        info!(self.logger(), "Doing a consistency check...");

        self.wallet_specific_consistency_checks(txn)?;

        let medias = txn.iter_media()?;
        let media_dir = self.media_dir();
        for media in medias {
            if !media_dir.join(media.digest).exists() {
                return Err(Error::Inconsistency {
                    details: s!("DB media do not match with the ones stored in media directory"),
                });
            }
        }

        info!(self.logger(), "Consistency check completed");
        Ok(())
    }

    fn get_fee_estimation_impl(&self, blocks: u16) -> Result<f64, Error> {
        if !(MIN_BLOCK_ESTIMATION..=MAX_BLOCK_ESTIMATION).contains(&blocks) {
            return Err(Error::InvalidEstimationBlocks);
        }
        self.indexer().fee_estimation(blocks)
    }

    /// The EVM chains to go online with, by chain ID, if the wallet supports bridged assets.
    ///
    /// Each endpoint is checked to be a working EVM JSON-RPC server on the chain it is
    /// configured for: one on another chain would report meaningless block numbers and locks
    /// for the bridges living on the configured one. It is also checked to serve what confirming
    /// mint locks needs (see [`EvmClient::check_mint_support`]).
    fn check_evm_chains(
        &self,
        online_options: &OnlineOptions,
    ) -> Result<HashMap<u64, EvmChain>, Error> {
        if !self.supports_schema(&AssetSchema::Bfa) {
            return Ok(HashMap::new());
        }
        for (chain_id, evm_chain) in &online_options.evm_chains {
            // with a higher minimum than maximum, no block could be committed to when minting
            if evm_chain.min_mint_lock_blocks > evm_chain.max_mint_lock_blocks {
                return Err(Error::InvalidEvmChain {
                    details: format!(
                        "chain ID {chain_id}: min_mint_lock_blocks ({}) is greater than \
                         max_mint_lock_blocks ({})",
                        evm_chain.min_mint_lock_blocks, evm_chain.max_mint_lock_blocks
                    ),
                });
            }
            let evm_rpc_url = &evm_chain.rpc_url;
            let evm_client = EvmClient::new(evm_rpc_url)?;
            let actual = evm_client.chain_id().map_err(|e| Error::InvalidEvmRpcUrl {
                details: e.to_string(),
            })?;
            if actual != *chain_id {
                return Err(Error::EvmChainIdMismatch {
                    expected: *chain_id,
                    actual,
                });
            }
            evm_client.check_mint_support()?;
            debug!(
                self.logger(),
                "EVM RPC endpoint for chain ID {chain_id}: {}",
                evm_client.endpoint()
            );
        }
        Ok(online_options.evm_chains.clone())
    }

    fn get_online_data(
        &self,
        online_options: &OnlineOptions,
    ) -> Result<(Online, OnlineData), Error> {
        let id = now().unix_timestamp_nanos() as u64;
        let online = Online { id };
        let proxy_auth_keys = parse_proxy_auth_keys(&online_options.proxy_auth_keys)?;

        let (indexer, resolver) =
            get_indexer_and_resolver(&online_options.indexer_config, self.bitcoin_network())?;
        indexer.populate_tx_cache(self.bdk_wallet());

        let evm_chains = self.check_evm_chains(online_options)?;

        let online_data = OnlineData {
            id: online.id,
            indexer_config: online_options.indexer_config.clone(),
            indexer,
            resolver,
            evm_rpc_urls: evm_rpc_urls(&evm_chains),
            evm_chains,
            hub_client: None,
            user_role: None,
            vanilla_sync_lookback: online_options.vanilla_sync_lookback,
            failed_witness_receive_grace_secs: online_options.failed_witness_receive_grace_secs,
            proxy_auth_keys,
        };

        Ok((online, online_data))
    }

    fn go_online_impl(&mut self, online_options: &OnlineOptions) -> Result<Online, Error> {
        let online = if let Some(online_data) = self.online_data().as_ref() {
            let online = Online { id: online_data.id };
            if online_data.indexer_config != online_options.indexer_config {
                let (online, online_data) = self.get_online_data(online_options)?;
                *self.online_data_mut() = Some(online_data);
                info!(self.logger(), "Went online with new indexer");
                online
            } else {
                self.check_online(online)?;
                // the indexer is unchanged but the other options may have changed. No `..` on
                // purpose: a new option doesn't compile until it's handled here
                let OnlineOptions {
                    indexer_config: _,         // a new indexer goes online from scratch, see above
                    skip_consistency_check: _, // only used during this call, not stored
                    vanilla_sync_lookback,
                    failed_witness_receive_grace_secs,
                    proxy_auth_keys,
                    evm_chains: _, // checked and returned by check_evm_chains below
                } = online_options;
                let proxy_auth_keys = parse_proxy_auth_keys(proxy_auth_keys)?;
                let evm_chains = self.check_evm_chains(online_options)?;
                let online_data = self.online_data_mut().as_mut().unwrap();
                online_data.vanilla_sync_lookback = *vanilla_sync_lookback;
                online_data.failed_witness_receive_grace_secs = *failed_witness_receive_grace_secs;
                online_data.proxy_auth_keys = proxy_auth_keys;
                online_data.evm_rpc_urls = evm_rpc_urls(&evm_chains);
                online_data.evm_chains = evm_chains;
                online
            }
        } else {
            let (online, online_data) = self.get_online_data(online_options)?;
            *self.online_data_mut() = Some(online_data);
            online
        };

        if !online_options.skip_consistency_check {
            let txn = self.database().begin_transaction()?;
            self.check_consistency(&txn)?;
            self.persist_and_commit(txn)?;
        }

        Ok(online)
    }

    /// Whether one of the inputs of the TX of an outgoing transfer has been spent by another
    /// confirmed transaction, so that the TX can never confirm.
    fn tx_inputs_spent_elsewhere(&self, batch_transfer: &DbBatchTransfer) -> Result<bool, Error> {
        let Some(txid) = &batch_transfer.txid else {
            return Ok(false);
        };
        let tx = self.get_signed_tx(&self.get_transfer_dir(txid))?;
        let inputs: HashSet<BdkOutPoint> = tx.input.iter().map(|i| i.previous_output).collect();
        Ok(self.bdk_wallet().transactions().any(|wallet_tx| {
            wallet_tx.chain_position.is_confirmed()
                && wallet_tx.tx_node.txid.to_string() != *txid
                && wallet_tx
                    .tx_node
                    .tx
                    .input
                    .iter()
                    .any(|i| inputs.contains(&i.previous_output))
        }))
    }

    /// Whether one of the inputs of the TX of the mint received by the given transfer has been
    /// spent by another confirmed transaction, so that the TX can never confirm.
    fn received_mint_tx_inputs_spent_elsewhere(
        &self,
        batch_transfer: &DbBatchTransfer,
        transfer: &DbTransfer,
    ) -> Result<bool, Error> {
        let txid = batch_transfer
            .txid
            .as_deref()
            .expect("an accepted receive has a TXID");
        let valid_consignment = self.load_received_valid_transfer(batch_transfer, transfer)?;
        let Some(witness_bundle) = valid_consignment
            .bundles
            .iter()
            .find(|wb| wb.witness_id().to_string() == txid)
        else {
            return Ok(false);
        };
        for input in &witness_bundle.tx.input {
            if self
                .indexer()
                .output_spent_on_chain(&input.previous_output)?
            {
                // the mint TX itself spends it if it has been confirmed meanwhile
                return Ok(self
                    .indexer()
                    .get_tx_confirmations(txid)?
                    .is_none_or(|confirmations| confirmations == 0));
            }
        }
        Ok(false)
    }

    /// The signed TX of an outgoing transfer, read from its signed PSBT for a transfer created by
    /// a previous version.
    fn get_signed_tx(&self, transfer_dir: &Path) -> Result<BdkTransaction, Error> {
        let tx_file = transfer_dir.join(SIGNED_TX_FILE);
        if tx_file.exists() {
            let invalid = |e: String| Error::Internal {
                details: format!("invalid signed TX: {e}"),
            };
            let tx_bytes = hex::decode(fs::read_to_string(tx_file)?.trim())
                .map_err(|e| invalid(e.to_string()))?;
            return bdk_wallet::bitcoin::consensus::encode::deserialize(&tx_bytes)
                .map_err(|e| invalid(e.to_string()));
        }
        let psbt_str = fs::read_to_string(transfer_dir.join(SIGNED_PSBT_FILE))?;
        Ok(Psbt::from_str(&psbt_str)?
            .extract_tx()
            .map_err(InternalError::from)?)
    }

    /// Verify a downloaded blob against its expected plaintext hash, first decrypting it with the
    /// key shared with the counterparty as dictated by `encryption`, the mode the payload is
    /// expected in: the recipient's invoice preference for consignments and media, always
    /// `Required` for the signed TX. For `Optional` the encrypted form is tried first, falling back
    /// to cleartext; for `Unsupported` the blob is taken as cleartext. Anything that doesn't match
    /// the hash afterwards (e.g. a blob encrypted despite `Unsupported`) is rejected.
    fn decrypt_blob_with_shared_key(
        &self,
        raw: Vec<u8>,
        encryption: Encryption,
        own_seed: &[u8],
        counterparty_pubkey_hex: &str,
        hash_hex: &str,
    ) -> Result<Vec<u8>, Error> {
        let (sym_key, hash_raw) =
            Self::shared_key_and_hash(own_seed, counterparty_pubkey_hex, hash_hex)?;

        // When `raw` is returned unmodified it might still be encrypted.
        // The plaintext hash check below catches these cases as well.
        let plaintext = match encryption {
            Encryption::Unsupported => raw,
            Encryption::Required => decrypt_blob(&raw, &sym_key, &hash_raw)?,
            Encryption::Optional => match decrypt_blob(&raw, &sym_key, &hash_raw) {
                Ok(p) => p,
                Err(_) => raw,
            },
        };
        if hex::encode(sha256_digest(&plaintext)) != hash_hex {
            return Err(Error::HashMismatch);
        }
        Ok(plaintext)
    }

    /// Symmetric key shared with the counterparty, derived from the own operation seed and the
    /// counterparty's hex-encoded Ed25519 pubkey.
    fn shared_key(own_seed: &[u8], counterparty_pubkey_hex: &str) -> Result<[u8; 32], Error> {
        let seed: [u8; 32] = own_seed.try_into().map_err(|_| Error::Internal {
            details: s!("invalid own secret key"),
        })?;
        let own_sk = ed25519_from_seed(&seed);
        let counterparty_vk =
            verifying_key_from_bytes(&hex::decode(counterparty_pubkey_hex).map_err(|_| {
                Error::Internal {
                    details: s!("invalid counterparty pubkey"),
                }
            })?)?;
        Ok(derive_shared(&own_sk, &counterparty_vk)?.sym_key)
    }

    /// Shared key and raw bytes of the expected plaintext hash, as the encryption primitives take
    /// them.
    fn shared_key_and_hash(
        own_seed: &[u8],
        counterparty_pubkey_hex: &str,
        hash_hex: &str,
    ) -> Result<([u8; 32], [u8; 32]), Error> {
        Ok((
            Self::shared_key(own_seed, counterparty_pubkey_hex)?,
            decode_hash_hex(hash_hex)?,
        ))
    }

    /// File counterpart of [`decrypt_blob_with_shared_key`](Self::decrypt_blob_with_shared_key)
    /// for the (potentially big) consignment and media, taking the payload as the proxy delivers
    /// it: base64-encoded in its JSON-RPC response, so the ciphertext is already in memory and
    /// will stay that way until the proxy supports streaming it. The payload is decoded and
    /// decrypted on the fly, the plaintext is streamed into `dest` one chunk at a time and written
    /// atomically, then the file is verified against the expected plaintext hash before being
    /// made visible.
    fn decrypt_blob_with_shared_key_to_file(
        &self,
        payload_b64: &str,
        encryption: Encryption,
        own_seed: &[u8],
        counterparty_pubkey_hex: &str,
        hash_hex: &str,
        dest: &Path,
    ) -> Result<(), Error> {
        let (sym_key, hash_raw) =
            Self::shared_key_and_hash(own_seed, counterparty_pubkey_hex, hash_hex)?;
        let decoded =
            || base64::read::DecoderReader::new(payload_b64.as_bytes(), &general_purpose::STANDARD);
        atomic_write_with(dest, |tmp| {
            let decrypt_to = |tmp: &Path| -> Result<(), Error> {
                let mut file = fs::File::create(tmp)?;
                decrypt_stream(decoded(), &mut file, &sym_key, &hash_raw)
            };
            let copy_to = |tmp: &Path| -> Result<(), Error> {
                let mut file = fs::File::create(tmp)?;
                io::copy(&mut decoded(), &mut file).map_err(|e| match e.kind() {
                    // malformed base64 is a malformed payload, not an I/O failure
                    io::ErrorKind::InvalidData => Error::InvalidEncryptedBlob {
                        details: e.to_string(),
                    },
                    _ => e.into(),
                })?;
                Ok(())
            };
            // When the payload is written unmodified it might still be encrypted.
            // The plaintext hash check below catches these cases as well.
            match encryption {
                Encryption::Unsupported => copy_to(tmp)?,
                Encryption::Required => decrypt_to(tmp)?,
                Encryption::Optional => {
                    if decrypt_to(tmp).is_err() {
                        copy_to(tmp)?;
                    }
                }
            }
            if hash_file(tmp)? != hash_hex {
                return Err(Error::HashMismatch);
            }
            Ok(())
        })
    }

    /// Sign an ACK/NACK with the recipient's operation key and post it to the sender's proxy.
    fn sign_and_post_ack(
        &self,
        sender_proxy: &str,
        transfer_id: &str,
        ack: bool,
        consignment_hash: &str,
        recipient_seed: &[u8],
    ) -> Result<PostAckResponse, Error> {
        let seed: [u8; 32] = recipient_seed.try_into().map_err(|_| Error::Internal {
            details: s!("invalid recipient secret key"),
        })?;
        let sk = ed25519_from_seed(&seed);
        let digest = Self::ack_digest(transfer_id, ack, consignment_hash);
        let sig = hex::encode(sign_ed25519(&sk, &digest));
        let proxy_client = ProxyClient::new(sender_proxy)?;
        let res = proxy_client.post_ack(transfer_id, ack, &sig)?;
        if let Some(err) = res.error {
            return Err(map_proxy_error(err));
        }
        res.result.ok_or_else(|| Error::Proxy {
            details: s!("missing ack.post result"),
        })
    }

    fn get_received_signed_tx_path(&self, transfer: &DbTransfer) -> PathBuf {
        self.get_receive_dir(transfer).join(RECEIVED_SIGNED_TX_FILE)
    }

    /// Decrypt the released signed TX, verify it, save it so it can be broadcast again until the
    /// broadcast deadline (v1.0-changes-spec.md 6.4) and broadcast it.
    ///
    /// With a broadcast deadline, a failed broadcast doesn't fail the refresh: the ACK released the
    /// TX, which the sender may still broadcast, and `wait_confirmations` broadcasts it again until
    /// the deadline, failing the transfer if it isn't confirmed by then. Without one, the error is
    /// returned and the transfer can only be failed once expired (see `try_fail_batch_transfer`).
    ///
    /// An invalid payload or a TX other than the expected one is neither saved nor broadcast and
    /// `false` is returned for the caller to handle it as not released: the ACK has been posted and
    /// the sender may still broadcast the expected TX, so the transfer keeps waiting for it.
    fn broadcast_received_tx(
        &self,
        transfer: &DbTransfer,
        expected_txid: &str,
        signed_tx_b64: &str,
        signed_tx_hash: &str,
        sender_pubkey_hex: &str,
        recipient_seed: &[u8],
        has_broadcast_deadline: bool,
    ) -> Result<bool, Error> {
        // these keys are local transfer state, so invalid keys must fail the refresh instead of
        // being treated as an invalid payload from the proxy
        let sym_key = Self::shared_key(recipient_seed, sender_pubkey_hex)?;
        let decoded_tx = || -> Result<(BdkTransaction, Vec<u8>), Error> {
            let enc = general_purpose::STANDARD
                .decode(signed_tx_b64)
                .map_err(InternalError::from)?;
            let hash_raw = decode_hash_hex(signed_tx_hash)?;
            let tx_bytes = decrypt_blob(&enc, &sym_key, &hash_raw)?;
            if hex::encode(sha256_digest(&tx_bytes)) != signed_tx_hash {
                return Err(Error::HashMismatch);
            }
            let tx = bdk_wallet::bitcoin::consensus::encode::deserialize(&tx_bytes)
                .map_err(InternalError::from)?;
            Ok((tx, tx_bytes))
        };
        let (tx, tx_bytes) = match decoded_tx() {
            Ok(decoded) => decoded,
            Err(e) => {
                warn!(self.logger(), "Ignoring invalid released TX: {e}");
                return Ok(false);
            }
        };
        let txid = tx.compute_txid().to_string();
        if txid != expected_txid {
            warn!(
                self.logger(),
                "Ignoring the released TX {txid}, expected {expected_txid}"
            );
            return Ok(false);
        }
        atomic_write(&self.get_received_signed_tx_path(transfer), &tx_bytes)?;
        match self.broadcast_tx(tx) {
            Ok(_) => Ok(true),
            Err(e) if has_broadcast_deadline => {
                warn!(
                    self.logger(),
                    "Failed to broadcast the released TX, will retry until the broadcast deadline: {e}"
                );
                Ok(true)
            }
            Err(e) => Err(e),
        }
    }

    /// Broadcast again the signed TX released to a recipient, if saved, e.g. after it was evicted
    /// from the mempool. Failures are only logged, as the TX may e.g. have been replaced.
    fn rebroadcast_received_tx(&self, transfer: &DbTransfer) {
        let path = self.get_received_signed_tx_path(transfer);
        let Ok(tx_bytes) = fs::read(&path) else {
            return;
        };
        let tx: BdkTransaction =
            match bdk_wallet::bitcoin::consensus::encode::deserialize(&tx_bytes) {
                Ok(tx) => tx,
                Err(e) => {
                    warn!(self.logger(), "Cannot load saved signed TX: {e}");
                    return;
                }
            };
        debug!(self.logger(), "Broadcasting the saved signed TX again");
        if let Err(e) = self.broadcast_tx(tx) {
            warn!(
                self.logger(),
                "Failed to broadcast the saved signed TX again: {e}"
            );
        }
    }

    fn refuse_consignment(
        &self,
        txn: &DbTxn,
        mode: &ReceiveMode,
        transfer: &DbTransfer,
        recipient_seed: &[u8],
        updated_batch_transfer: &mut DbBatchTransferActMod,
        // whether the consignment is a mint paying the recipient, posted before its TX is signed
        mint_consignment: bool,
    ) -> Result<Option<DbBatchTransfer>, Error> {
        let recipient_id = transfer
            .recipient_id
            .as_deref()
            .expect("transfer should have a recipient ID");
        debug!(
            self.logger(),
            "Refusing invalid consignment for {recipient_id}"
        );

        // only the proxy exchange has an operation to NACK; out-of-band just fails locally, and a
        // mint has its own ACK/NACK logic (see ack_consignment)
        if let ReceiveMode::Proxy(data) = mode
            && !mint_consignment
        {
            match self.sign_and_post_ack(
                &data.sender_proxy,
                &data.transfer_id,
                false,
                &data.consignment_hash,
                recipient_seed,
            ) {
                Ok(r) => debug!(self.logger(), "Consignment NACK response: {:?}", r),
                Err(Error::ProxyCannotChange { .. }) => {
                    warn!(self.logger(), "Found an ACK when trying NACK");
                }
                // the sender proxy may have no operation (e.g. donation): just fail locally
                Err(Error::OperationNotFound) => {}
                Err(e) => {
                    error!(self.logger(), "Failed to post NACK: {e}");
                    return Err(e);
                }
            };
        }

        // a refused receive has no TXO registered, but a sync may have detected one paying its
        // script if the counterparty has already broadcast. A script shared with other transfers
        // (reusable invoice or reused address) is instead left to the pending witness
        // reconciliation, as its other TXOs may belong to transfers that are still pending
        if transfer.receive_dir.is_none() {
            let scripts = script_buf_from_recipient_id(recipient_id.to_string())?
                .into_iter()
                .collect();
            self.unflag_pending_witness_txos(txn, &HashSet::new(), &scripts)?;
        }
        self.delete_valid_consignment(transfer)?;
        updated_batch_transfer.status = ActiveValue::Set(TransferStatus::Failed);
        Ok(Some(txn.update_batch_transfer(updated_batch_transfer)?))
    }

    fn fetch_and_save_attachments(
        &self,
        attachments: Vec<Attachment>,
        mode: &ReceiveMode,
        recipient_seed: &[u8],
    ) -> Result<bool, Error> {
        let data = match mode {
            ReceiveMode::OutOfBand { media_file_paths } => {
                return Ok(self
                    .save_provided_attachments(attachments, media_file_paths)?
                    .is_some());
            }
            ReceiveMode::Proxy(data) => data,
        };

        // for the proxy exchange the media is stored under an id derived from the shared secret (not
        // the plaintext digest); derive the secret once so we can locate each attachment
        let seed: [u8; 32] = recipient_seed.try_into().map_err(|_| Error::Internal {
            details: s!("invalid recipient secret key"),
        })?;
        let recipient_sk = ed25519_from_seed(&seed);
        let sender_vk =
            verifying_key_from_bytes(&hex::decode(&data.sender_pubkey).map_err(|_| {
                Error::Internal {
                    details: s!("invalid sender pubkey"),
                }
            })?)?;
        let proxy_derived = derive_shared(&recipient_sk, &sender_vk)?;

        let saved_media_paths = self.save_media_files(|saved_media_paths| {
            for attachment in attachments {
                let digest = hex::encode(attachment.digest);
                let media_path = self.media_dir().join(&digest);
                // resolve media only if the file is not already present
                if media_path.exists() {
                    continue;
                }
                let proxy_client = ProxyClient::new(&data.proxy_url)?;
                let media_id = proxy_derived.media_id(&digest);
                let media_res = proxy_client.get_media(&data.transfer_id, &media_id)?;
                #[cfg(test)]
                debug!(self.logger(), "Media GET response: {:?}", media_res);
                match media_res.result {
                    Some(media_res) => {
                        // also checks the plaintext against the digest in the contract
                        self.decrypt_blob_with_shared_key_to_file(
                            &media_res,
                            data.recipient_encryption,
                            recipient_seed,
                            &data.sender_pubkey,
                            &digest,
                            &media_path,
                        )?;
                    }
                    None => {
                        error!(
                            self.logger(),
                            "Cannot find the media file but the contract defines one"
                        );
                        return Ok(false);
                    }
                }
                saved_media_paths.push(media_path);
            }
            Ok(true)
        })?;

        Ok(saved_media_paths.is_some())
    }

    fn get_consignment(
        &self,
        proxy_url: &str,
        transfer_id: String,
    ) -> Result<GetConsignmentResponse, Error> {
        let proxy_client = ProxyClient::new(proxy_url)?;
        let consignment_res = proxy_client.get_consignment(&transfer_id);
        if consignment_res.is_err() || consignment_res.as_ref().unwrap().result.as_ref().is_none() {
            debug!(
                self.logger(),
                "Consignment GET response error: {:?}", &consignment_res
            );
            return Err(Error::NoConsignment);
        }

        let consignment_res = consignment_res.unwrap().result.unwrap();
        #[cfg(test)]
        debug!(
            self.logger(),
            "Consignment GET response: {:?}", consignment_res
        );

        Ok(consignment_res)
    }

    fn extract_received_assignments(
        &self,
        consignment: &RgbTransfer,
        witness_id: RgbTxid,
        payment_seal: PaymentSeal,
    ) -> HashMap<Opout, Assignment> {
        match consignment
            .bundles
            .iter()
            .find(|bundle| bundle.witness_id() == witness_id)
        {
            Some(bundle) => self.assignments_for_bundle(bundle, payment_seal),
            None => HashMap::new(),
        }
    }

    /// The outputs spent within the consignment by its known transitions. The bundle input maps
    /// can't be used instead: the validation only checks their entries for the known transitions,
    /// so a sender could list as spent by a transition missing from the consignment any output,
    /// e.g. to hide assignments paying this recipient. The inputs of a known transition are
    /// checked by the validation instead, which also requires the witness TX to close their seals,
    /// so only this wallet can spend an output paying it.
    fn known_spent_opouts(consignment: &RgbTransfer) -> BTreeSet<Opout> {
        consignment
            .bundles
            .iter()
            .flat_map(|wb| wb.bundle.known_transitions.iter())
            .flat_map(|kt| kt.transition.inputs.iter().copied())
            .collect()
    }

    /// Locate the destinations at which the consignment pays this recipient: each is a bundle and,
    /// for witness receives, a vout of its witness TX, with the assignments to the recipient's seal
    /// that are unspent within the consignment. What is received must be unspent within the
    /// consignment: only this wallet can spend it, so a consignment spending it is not paying this
    /// wallet.
    ///
    /// The spent outputs are the inputs of the known transitions (see `known_spent_opouts`), which
    /// only the deterministic validation checks, so the result can be trusted only for a
    /// consignment that went through it.
    ///
    /// Several assignments to the same vout of the same bundle are one destination paid more than
    /// once (e.g. two assignment types paying this recipient, differing only by blinding). Callers
    /// refuse a consignment paying this recipient at more than one destination - a different
    /// witness TXID (so a different bundle), or a different vout of the same TXID - as a transfer
    /// waits on and credits from a single one.
    ///
    /// `spent` are the consignment's spent outputs (see `known_spent_opouts`), which callers
    /// matching several transfers against a consignment compute once.
    fn find_payments<'c, 'a>(
        &'a self,
        consignment: &'c RgbTransfer,
        matcher: &'a ReceiveMatcher,
        spent: &'a BTreeSet<Opout>,
    ) -> impl Iterator<Item = ConsignmentPayment<'c>> + 'a
    where
        'c: 'a,
    {
        consignment.bundles.iter().flat_map(move |witness_bundle| {
            // the seals at which this bundle pays the recipient
            let mut payment_seals: Vec<PaymentSeal> = vec![];
            let mut push_payment_seal = |payment_seal: PaymentSeal| {
                if !payment_seals.contains(&payment_seal) {
                    payment_seals.push(payment_seal);
                }
            };
            let seals = witness_bundle
                .bundle
                .known_transitions
                .iter()
                .flat_map(|kt| kt.transition.assignments.values())
                .flat_map(|typed_assigns| typed_assigns.seals());
            match matcher {
                ReceiveMatcher::Blind(secret_seal) => {
                    let payment_seal = PaymentSeal::Concealed(*secret_seal);
                    if seals.into_iter().any(|seal| payment_seal.matches(seal)) {
                        push_payment_seal(payment_seal);
                    }
                }
                ReceiveMatcher::Witness(script_pubkey, blinding) => {
                    let tx = &witness_bundle.tx;
                    for seal in seals {
                        // a witness receive is matched by the scriptPubKey at the vout the seal
                        // names, which a concealed seal does not expose - it belongs to the blind
                        // arm above
                        let BuilderSeal::Revealed(seal) = *seal else {
                            continue;
                        };
                        // only a seal closed by this bundle's own witness TX is a payment made by
                        // it: one naming an explicit TXID points at another transaction, so its
                        // vout would be looked up against the wrong `tx` below
                        if seal.txid != TxPtr::WitnessTx {
                            continue;
                        }
                        // with the proxy exchange the blinding is derived from the keys of both
                        // parties, so a seal with a different one doesn't pay this transfer
                        if blinding.is_some_and(|b| b != seal.blinding) {
                            continue;
                        }
                        let vout = seal.vout.into_u32();
                        if tx
                            .output
                            .get(vout as usize)
                            .is_some_and(|out| out.script_pubkey == *script_pubkey)
                        {
                            push_payment_seal(PaymentSeal::WitnessVout(vout));
                        }
                    }
                }
            }

            payment_seals.into_iter().filter_map(move |payment_seal| {
                let mut receiving = self.assignments_for_bundle(witness_bundle, payment_seal);
                receiving.retain(|opout, _| !spent.contains(opout));
                (!receiving.is_empty()).then_some(ConsignmentPayment {
                    bundle: witness_bundle,
                    payment_seal,
                    receiving,
                })
            })
        })
    }

    /// The slots taken on the TXO at `outpoint`, if known and unspent, besides the ones of the
    /// transfer with index `transfer_idx` (of the asset transfer with index `asset_transfer_idx`):
    /// the allocations of the asset with ID `asset_id` and of all assets it holds or is due to
    /// receive from transfers that haven't failed, and its other unpaid invoices, each due to
    /// receive an allocation of any asset. The mint rights of the asset are counted apart,
    /// together with the other unpaid invoices requesting one. The allocations of the transfer
    /// itself are excluded, as its consignment can be processed again once they're saved (e.g. by
    /// a watch-only multisig wallet, which waits for the cosigners to decide before ACKing it).
    fn count_utxo_taken_slots(
        &self,
        txn: &DbTxn,
        outpoint: &Outpoint,
        asset_id: &str,
        transfer_idx: i32,
        asset_transfer_idx: i32,
    ) -> Result<TakenSlots, Error> {
        let Some(txo) = txn.get_txo(outpoint)? else {
            return Ok(TakenSlots::default());
        };
        if txo.spent {
            return Ok(TakenSlots::default());
        }
        let invoices = txn.get_utxo_unpaid_invoices(outpoint, transfer_idx)?;
        let mint_right_invoices = invoices
            .iter()
            .filter(|(t, aid)| t.requests_mint_right(aid.as_deref(), asset_id))
            .count();
        Ok(TakenSlots {
            asset: txn.count_txo_incoming_colorings(txo.idx, Some(asset_id), asset_transfer_idx)?,
            asset_amount: txn.txo_incoming_amount(txo.idx, asset_id, asset_transfer_idx)?,
            all: txn.count_txo_incoming_colorings(txo.idx, None, asset_transfer_idx)?,
            invoices: invoices.len(),
            mint_rights: txn.count_txo_incoming_mint_rights(
                txo.idx,
                asset_id,
                asset_transfer_idx,
            )? + mint_right_invoices,
        })
    }

    // check that the assignment received is of the type requested by the invoice, which is a
    // concrete one (not `Assignment::Any`), and that its amount satisfies the receive amount policy
    // (a zero amount means any amount)
    fn received_matches_requested(
        requested: &Assignment,
        receive_amount_policy: ReceiveAmountPolicy,
        received: &Assignment,
    ) -> bool {
        if std::mem::discriminant(received) != std::mem::discriminant(requested) {
            return false;
        }
        let Some(requested_amt) = requested.requested_amount() else {
            return true;
        };
        match receive_amount_policy {
            ReceiveAmountPolicy::Whatever => true,
            ReceiveAmountPolicy::Exact => received.amount() == Some(requested_amt),
            ReceiveAmountPolicy::AtLeast => received.amount().is_some_and(|a| a >= requested_amt),
        }
    }

    // extract the assignments in a single bundle that pay the recipient at `payment_seal`
    fn assignments_for_bundle(
        &self,
        bundle: &WitnessBundle,
        payment_seal: PaymentSeal,
    ) -> HashMap<Opout, Assignment> {
        let mut received = HashMap::new();
        for KnownTransition { transition, opid } in bundle.bundle.known_transitions.iter() {
            for (ass_type, typed_assigns) in transition.assignments.iter() {
                // the seals of the assignments, whatever kind they are: a TypedAssigns holds a
                // single kind, so only one of these is not empty
                let seals = typed_assigns
                    .as_fungible()
                    .iter()
                    .map(|a| &a.seal)
                    .chain(typed_assigns.as_structured().iter().map(|a| &a.seal))
                    .chain(typed_assigns.as_declarative().iter().map(|a| &a.seal));
                for (no, seal) in seals.enumerate() {
                    if !payment_seal.matches(seal) {
                        continue;
                    }
                    let no = no as u16;
                    if let Some(assignment) =
                        Assignment::from_typed_assigns(*ass_type, typed_assigns, no)
                    {
                        received.insert(Opout::new(*opid, *ass_type, no), assignment);
                    }
                }
            }
        }

        received
    }

    /// The reject list published at the given source, read with the resolver of the standalone
    /// validation, logging what the user may need to act on.
    fn reject_list(&self, source: &RejectListSource) -> Result<RejectList, Error> {
        let resolver = RemoteRejectListResolver {
            evm_rpc_urls: self.evm_rpc_urls(),
            // going online checks the chain of every configured EVM RPC endpoint
            evm_chains_checked: true,
        };
        let (reject_list, invalid) = RejectList::resolve(&resolver, source).inspect_err(|e| {
            if let Error::NoEvmRpcUrl { chain_id } = e {
                error!(
                    self.logger(),
                    "No EVM RPC URL configured for chain ID {chain_id}"
                );
            }
        })?;
        // invalid lines are counted and reported once, as a list can contain many
        if invalid > 0 {
            warn!(
                self.logger(),
                "Ignoring {invalid} invalid opout(s) in reject list"
            );
        }
        Ok(reject_list)
    }

    fn list_rejected_allocations_impl(
        &self,
        txn: &DbTxn,
        asset: DbAsset,
    ) -> Result<Vec<RejectedAllocation>, Error> {
        let contract_id = ContractId::from_str(&asset.id).expect("invalid contract ID");
        let stock = self.rgb_stock(txn)?;
        let Some(source) =
            genesis_reject_list_source_validated(asset.schema, &stock.genesis(contract_id)?)?
        else {
            return Ok(vec![]);
        };
        let reject_list = self.reject_list(&source)?;

        // the stock also holds pending allocations, so keep only those of a settled transfer
        let db_data = txn.get_db_data(true)?;
        let settled_batches: HashMap<i32, Option<String>> = db_data
            .batch_transfers
            .into_iter()
            .filter(|b| b.status.settled())
            .map(|b| (b.idx, b.txid))
            .collect();
        let settled_txids: HashMap<i32, &Option<String>> = db_data
            .asset_transfers
            .iter()
            .filter(|t| t.asset_id.as_ref() == Some(&asset.id))
            .filter_map(|t| Some((t.idx, settled_batches.get(&t.batch_transfer_idx)?)))
            .collect();
        let unspent_txos: HashMap<i32, Outpoint> = db_data
            .txos
            .iter()
            .filter(|t| !t.spent)
            .map(|t| (t.idx, t.outpoint()))
            .collect();
        let mut settled: HashMap<Outpoint, HashSet<(Assignment, Option<String>)>> = HashMap::new();
        for c in db_data.colorings.iter().filter(|c| c.incoming()) {
            if let Some(txid) = settled_txids.get(&c.asset_transfer_idx)
                && let Some(outpoint) = unspent_txos.get(&c.txo_idx)
            {
                settled
                    .entry(outpoint.clone())
                    .or_default()
                    .insert((c.assignment.clone(), (*txid).clone()));
            }
        }

        let outpoints = settled.keys().cloned().map(OutPoint::from);
        let mut held = HashMap::new();
        for (seal, states) in stock.contract_assignments_for(contract_id, outpoints)? {
            for (opout, state) in states {
                held.insert(opout, (Outpoint::from(seal.to_outpoint()), state));
            }
        }
        let (history, ops_dag, _) =
            stock.transfer_with_dag(contract_id, held.keys().map(|o| o.op))?;
        // the genesis has no TX
        let mut txids = HashMap::new();
        for wb in &history.bundles {
            let txid = wb.witness_id().to_string();
            for kt in wb.bundle.known_transitions.iter() {
                txids.insert(kt.opid, txid.clone());
            }
        }

        let opouts = held.keys().copied().collect();
        Ok(rejected_opouts(&ops_dag, &reject_list, &opouts)?
            .into_iter()
            .filter_map(|opout| {
                let (outpoint, state) = &held[&opout];
                let assignment = Assignment::from_opout_and_state(opout, state);
                let source = (assignment, txids.get(&opout.op).cloned());
                settled[outpoint]
                    .contains(&source)
                    .then(|| RejectedAllocation {
                        outpoint: outpoint.clone(),
                        assignment: source.0,
                    })
            })
            .collect())
    }

    fn safe_height(&self, min_confirmations: u8) -> Result<u32, Error> {
        Ok(self
            .indexer()
            .get_latest_block_height()?
            .saturating_sub(min_confirmations as u32)
            + 1)
    }

    /// Load the validated consignment of a received transfer.
    ///
    /// The validated copy is kept while the transfer is pending, to avoid validating again on
    /// every refresh. When missing (e.g. a transfer migrated from the legacy format, whose
    /// validated copy cannot be carried over), the consignment is validated again and the copy
    /// saved.
    fn load_received_valid_transfer(
        &self,
        batch_transfer: &DbBatchTransfer,
        transfer: &DbTransfer,
    ) -> Result<ValidTransfer, Error> {
        let recipient_id = transfer
            .recipient_id
            .as_deref()
            .expect("transfer should have a recipient ID");
        let consignment_path = self.get_receive_consignment_path(transfer);
        let valid_consignment_path = self.get_receive_valid_consignment_path(&consignment_path);
        if valid_consignment_path.exists() {
            return ValidTransfer::load_file(&valid_consignment_path)
                .map_err(|e| InternalError::from(e).into());
        }

        debug!(
            self.logger(),
            "No validated consignment for {recipient_id}, validating consignment"
        );
        let consignment = RgbTransfer::load_file(&consignment_path).map_err(InternalError::from)?;
        let txid = batch_transfer
            .txid
            .as_deref()
            .expect("received batch_transfer with a consignment must have a txid");
        let witness_id = RgbTxid::from_str(txid).map_err(InternalError::from)?;
        let safe_height = NonZeroU32::new(self.safe_height(batch_transfer.min_confirmations)?);
        let validation_config = ValidationConfig {
            chain_net: self.chain_net(),
            // the reject list has already been checked when the consignment was received, so no
            // caller of this method needs the operations DAG, which would only bloat the saved file
            build_ops_dag: false,
            safe_height,
        };
        let valid_consignment = validate_consignment_internal(
            &consignment,
            Some(witness_id),
            &self.blockchain_resolver(),
            ClaimResolution::Evm(self.evm_rpc_urls()),
            &validation_config,
        )
        .map_err(|e| match e {
            Error::ConsignmentValidationFailed { details } => Error::Internal {
                details: format!("received consignment failed re-validation: {details}"),
            },
            e => e,
        })?;
        atomic_write_with(&valid_consignment_path, |tmp| {
            Ok(valid_consignment.save_file(tmp)?)
        })?;
        Ok(valid_consignment)
    }

    /// Delete the validated copy of a received consignment
    fn delete_valid_consignment(&self, transfer: &DbTransfer) -> Result<(), Error> {
        let consignment_path = self.get_receive_consignment_path(transfer);
        match fs::remove_file(self.get_receive_valid_consignment_path(&consignment_path)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    fn collect_unsafe_history_txids(warnings: &[Warning], exclude_txid: &str) -> HashSet<String> {
        let mut txids = HashSet::new();
        for warning in warnings {
            if let Warning::UnsafeHistory(unsafe_history) = warning {
                for other_txids in unsafe_history.values() {
                    for txid in other_txids {
                        let txid = txid.to_string();
                        if txid != *exclude_txid {
                            txids.insert(txid);
                        }
                    }
                }
            }
        }
        txids
    }

    // return the signed witness tx embedded in the consignment, if present
    fn donation_signed_tx(tx: &BdkTransaction) -> Option<BdkTransaction> {
        Some(tx)
            .filter(|tx| {
                !tx.input.is_empty()
                    && tx
                        .input
                        .iter()
                        .all(|i| !i.witness.is_empty() || !i.script_sig.is_empty())
            })
            .cloned()
    }

    // the `RecipientProxy` transport endpoint marked used, if any
    fn used_recipient_proxy_endpoint(
        tte_data: &[(DbTransferTransportEndpoint, DbTransportEndpoint)],
    ) -> Option<String> {
        tte_data
            .iter()
            .find(|(tte, _)| tte.kind == TransportEndpointKind::RecipientProxy && tte.used)
            .map(|(_, te)| te.endpoint.clone())
    }

    fn ack_consignment(
        &self,
        txn: &DbTxn,
        batch_transfer: &DbBatchTransfer,
        transfer: &DbTransfer,
        updated_batch_transfer: &mut DbBatchTransferActMod,
        mode: &ReceiveMode,
        recipient_seed: &[u8],
        // signed TX embedded in the consignment (donation flow), broadcast directly if present
        donation_tx: Option<BdkTransaction>,
        // whether the consignment is a mint paying the recipient, posted before its TX is signed
        mint_consignment: bool,
    ) -> Result<Option<DbBatchTransfer>, Error> {
        debug!(self.logger(), "ACKing consignment...");

        // the sender proxy retention grace is how long after the operation expiration a released
        // signed TX can still be retrieved: a non-donation, non-mint transfer whose sender proxy
        // grants less than the acceptable minimum is NACKed (v1.0-changes-spec.md 6.4)
        let mut retention_grace = None;
        if let ReceiveMode::Proxy(data) = mode
            && donation_tx.is_none()
            && !mint_consignment
        {
            let grace = sender_proxy_retention_grace(&data.sender_proxy)?;
            if grace < min_sender_retention_grace() {
                warn!(
                    self.logger(),
                    "Sender proxy retention grace ({grace}s) is below the acceptable minimum"
                );
                return self.refuse_consignment(
                    txn,
                    mode,
                    transfer,
                    recipient_seed,
                    updated_batch_transfer,
                    mint_consignment,
                );
            }
            retention_grace = Some(grace);
        }

        match self.set_hub_accept_status(batch_transfer.idx)? {
            Some(true) => {}
            Some(false) => return Ok(Some(self.fail_batch_transfer(txn, batch_transfer)?)),
            None => return Ok(None),
        }

        // record our own ACK on the transfer
        let record_own_ack = |txn: &DbTxn| -> Result<(), Error> {
            let mut updated_transfer: DbTransferActMod = transfer.clone().into();
            updated_transfer.ack = ActiveValue::Set(Some(true));
            txn.update_transfer(&mut updated_transfer)?;
            Ok(())
        };

        match mode {
            ReceiveMode::Proxy(_) if mint_consignment => {
                // a mint consignment is posted before its TX is signed, so the sender cannot
                // have registered the operation on its proxy (ack.prepare needs the signed TX):
                // there is nothing to ACK, the sender broadcasts the TX on its own once signed
                debug!(
                    self.logger(),
                    "Mint consignment, no ACK expected: waiting for the broadcast"
                );
                record_own_ack(txn)?;
                updated_batch_transfer.status = ActiveValue::Set(TransferStatus::WaitingBroadcast);
            }
            ReceiveMode::Proxy(data) => {
                let res = match self.sign_and_post_ack(
                    &data.sender_proxy,
                    &data.transfer_id,
                    true,
                    &data.consignment_hash,
                    recipient_seed,
                ) {
                    Ok(r) => r,
                    // the sender proxy may have no operation (e.g. donation): broadcast locally
                    Err(Error::OperationNotFound) if donation_tx.is_some() => {
                        record_own_ack(txn)?;
                        self.broadcast_tx(donation_tx.expect("checked to be some"))?;
                        updated_batch_transfer.status =
                            ActiveValue::Set(TransferStatus::WaitingConfirmations);
                        return Ok(Some(txn.update_batch_transfer(updated_batch_transfer)?));
                    }
                    // a NACK is already recorded for this recipient (only this wallet could have
                    // posted it, as ACKs are signed with its operation key): the sender fails the
                    // operation on seeing it, so there is nothing left to wait for
                    Err(Error::ProxyCannotChange { .. }) => {
                        warn!(
                            self.logger(),
                            "A NACK was already posted for this recipient, failing the transfer"
                        );
                        return Ok(Some(self.fail_batch_transfer(txn, batch_transfer)?));
                    }
                    Err(e) => return Err(e),
                };
                debug!(self.logger(), "Consignment ACK response: {:?}", res);

                record_own_ack(txn)?;

                // the shared deadline for broadcasting the TX, after which (plus a confirmation
                // margin) the transfer is failed if the TX is not confirmed
                let mut has_broadcast_deadline = false;
                if let Some(grace) = retention_grace {
                    let deadline = broadcast_deadline(
                        res.expires_at.as_deref(),
                        grace,
                        batch_transfer.expiration,
                    );
                    has_broadcast_deadline = deadline.is_some();
                    updated_batch_transfer.broadcast_deadline = ActiveValue::Set(deadline);
                }

                let released = match (res.signed_tx, res.signed_tx_hash) {
                    (Some(signed_tx), Some(signed_tx_hash)) => {
                        let expected_txid = updated_batch_transfer
                            .txid
                            .try_as_ref()
                            .and_then(|txid| txid.as_deref())
                            .ok_or(InternalError::Unexpected)?;
                        // authenticate with the sender key bound to the consignment, never a key
                        // supplied by the proxy in the ACK response (the txid excludes witnesses)
                        self.broadcast_received_tx(
                            transfer,
                            expected_txid,
                            &signed_tx,
                            &signed_tx_hash,
                            &data.sender_pubkey,
                            recipient_seed,
                            has_broadcast_deadline,
                        )?
                    }
                    _ => false,
                };
                updated_batch_transfer.status = ActiveValue::Set(if released {
                    TransferStatus::WaitingConfirmations
                } else if let Some(tx) = donation_tx {
                    // donation: fall back to the signed TX inside the consignment, also when the
                    // proxy released an invalid payload
                    self.broadcast_tx(tx)?;
                    TransferStatus::WaitingConfirmations
                } else {
                    // the TX has not been released (yet): for a batch operation not all
                    // recipients have ACKed yet, for a non-batch one the proxy is not
                    // compliant. Either way wait for the broadcast, posting the ACK again until
                    // the TX is returned or the operation expires (v1.0-changes-spec.md 6.4)
                    if !data.batch {
                        warn!(
                            self.logger(),
                            "No signed TX released for a non-batch operation"
                        );
                    }
                    TransferStatus::WaitingBroadcast
                });
            }
            ReceiveMode::OutOfBand { .. } => {
                // out-of-band: no proxy operation to ACK; the counterparty ACK is exchanged out of
                // band. Broadcast the donation TX if present, otherwise wait for the broadcast.
                record_own_ack(txn)?;
                updated_batch_transfer.status = if let Some(tx) = donation_tx {
                    debug!(
                        self.logger(),
                        "Consignment contains the signed TX, broadcasting it"
                    );
                    self.broadcast_tx(tx)?;
                    ActiveValue::Set(TransferStatus::WaitingConfirmations)
                } else {
                    debug!(
                        self.logger(),
                        "Consignment doesn't contain the signed TX, waiting for broadcast"
                    );
                    ActiveValue::Set(TransferStatus::WaitingBroadcast)
                };
            }
        }

        Ok(Some(txn.update_batch_transfer(updated_batch_transfer)?))
    }

    /// the canonical ACK/NACK content message digest used both when signing (recipient) and
    /// verifying (sender) an ACK (SHA-256 of `recipient_id || true|false || consignment_hash`)
    fn ack_digest(transfer_id: &str, ack: bool, consignment_hash: &str) -> [u8; 32] {
        let msg = format!(
            "{transfer_id}{}{consignment_hash}",
            if ack { "true" } else { "false" }
        );
        sha256_digest(msg.as_bytes())
    }

    fn wait_consignment(
        &self,
        txn: &DbTxn,
        batch_transfer: &DbBatchTransfer,
        db_data: &DbData,
    ) -> Result<Option<DbBatchTransfer>, Error> {
        debug!(self.logger(), "Waiting consignment...");

        let (asset_transfer, transfer) =
            batch_transfer.get_incoming_transfer(&db_data.asset_transfers, &db_data.transfers)?;
        let recipient_id = transfer
            .recipient_id
            .clone()
            .expect("transfer should have a recipient ID");
        debug!(self.logger(), "Recipient ID: {recipient_id}");

        if transfer.uses_out_of_band_exchange() {
            debug!(self.logger(), "Skipping consignment exchange out-of-band");
            return Ok(None);
        }

        let tte_data = txn.get_transfer_transport_endpoints_data(transfer.idx)?;

        let mut updated_batch_transfer: DbBatchTransferActMod = batch_transfer.clone().into();

        // the recipient's per-operation Ed25519 secret seed (used to derive the shared secret)
        let recipient_seed = batch_transfer
            .operation_secret_key
            .clone()
            .unwrap_or_default();

        // if we already downloaded the consignment and its metadata in a previous attempt that
        // failed for a transient reason (e.g. network error), reuse them instead of hitting the
        // proxy again; the endpoint we used is recorded in the metadata, since a failed refresh
        // rolls back the `used` flag on the transfer transport endpoint
        let consignment_path = self.get_receive_consignment_path(&transfer);
        let consignment_meta_path = self.get_receive_consignment_meta_path(&transfer);
        let data = if consignment_path.exists()
            && consignment_meta_path.exists()
            && let Ok(meta_str) = fs::read_to_string(&consignment_meta_path)
            && let Ok(meta) = serde_json::from_str::<ReceivedConsignmentMeta>(&meta_str)
            && let Some(cached_transfer_id) = meta.transfer_id.clone()
            && let Some((cached_tte, cached_te)) = tte_data.iter().find(|(tte, te)| {
                tte.kind == TransportEndpointKind::RecipientProxy
                    && meta
                        .proxy_url
                        .as_ref()
                        .map_or(tte.used, |url| url == &te.endpoint)
            }) {
            debug!(
                self.logger(),
                "Reusing previously-downloaded consignment for {recipient_id}"
            );
            let data = ProxyReceiveData {
                proxy_url: cached_te.endpoint.clone(),
                transfer_id: cached_transfer_id,
                sender_proxy: meta.sender_transport_endpoint,
                sender_pubkey: meta.sender_pubkey,
                consignment_hash: meta.consignment_hash,
                recipient_encryption: transfer.recipient_encryption,
                batch: meta.batch,
            };
            // a failed refresh also rolls back what was saved along with the download
            if !cached_tte.used {
                let mut updated_transfer_transport_endpoint: DbTransferTransportEndpointActMod =
                    cached_tte.clone().into();
                updated_transfer_transport_endpoint.used = ActiveValue::Set(true);
                txn.update_transfer_transport_endpoint(&mut updated_transfer_transport_endpoint)?;
            }
            if transfer.consignment_hash.is_none() || transfer.proxy_transfer_id.is_none() {
                let mut ut: DbTransferActMod = transfer.clone().into();
                ut.consignment_hash = ActiveValue::Set(Some(data.consignment_hash.clone()));
                ut.proxy_transfer_id = ActiveValue::Set(Some(data.transfer_id.clone()));
                txn.update_transfer(&mut ut)?;
            }
            if !tte_data
                .iter()
                .any(|(tte, _)| tte.kind == TransportEndpointKind::SenderProxy)
            {
                self.save_sender_transport_endpoint(txn, transfer.idx, &data.sender_proxy)?;
            }
            data
        } else {
            // discover the transfer to the invoice and download its consignment
            let recipient_pk = hex::encode(transfer.recipient_pubkey.as_ref().ok_or_else(
                || Error::Internal {
                    details: s!("missing recipient pubkey"),
                },
            )?);
            let invoice_id = invoice_id(&recipient_id, &recipient_pk);
            // the transfers to a reusable invoice are discovered (and assigned their transfer ID)
            // by discover_invoice_transfers
            if transfer.invoice_idx.is_some() && transfer.proxy_transfer_id.is_none() {
                return Ok(None);
            }
            let mut proxy_res = None;
            for (transfer_transport_endpoint, transport_endpoint) in tte_data {
                if transfer_transport_endpoint.kind != TransportEndpointKind::RecipientProxy {
                    continue;
                }
                let found = match &transfer.proxy_transfer_id {
                    // a transfer already discovered is downloaded from the endpoint it was found on
                    Some(transfer_id) if transfer_transport_endpoint.used => self
                        .fetch_invoice_transfer(
                            &transport_endpoint.endpoint,
                            &invoice_id,
                            transfer_id,
                        )?
                        .map(|res| (transfer_id.clone(), res)),
                    Some(_) => None,
                    None => self.find_invoice_transfer(
                        &transport_endpoint.endpoint,
                        &invoice_id,
                        &recipient_seed,
                    )?,
                };
                let Some(found) = found else {
                    info!(
                        self.logger(),
                        "Skipping transport endpoint: {:?}", &transport_endpoint
                    );
                    continue;
                };

                proxy_res = Some((transport_endpoint.endpoint, found));
                let mut updated_transfer_transport_endpoint: DbTransferTransportEndpointActMod =
                    transfer_transport_endpoint.into();
                updated_transfer_transport_endpoint.used = ActiveValue::Set(true);
                txn.update_transfer_transport_endpoint(&mut updated_transfer_transport_endpoint)?;
                break;
            }
            let Some((proxy_url, (transfer_id, result))) = proxy_res else {
                return Ok(None);
            };
            match self.save_received_consignment(
                txn,
                batch_transfer,
                &transfer,
                proxy_url,
                transfer_id,
                result,
            )? {
                SavedConsignment::Saved(data) => data,
                SavedConsignment::Refused(res) => return Ok(res),
            }
        };

        let proxy_url = data.proxy_url.clone();
        let transfer_id = data.transfer_id.clone();
        let mode = ReceiveMode::Proxy(data);
        let res = self.process_received_consignment(
            txn,
            batch_transfer,
            &asset_transfer,
            &transfer,
            &consignment_path,
            mode,
            &mut updated_batch_transfer,
        )?;
        self.release_handled_transfer(
            txn,
            &transfer,
            &proxy_url,
            &transfer_id,
            &recipient_seed,
            res.as_ref(),
        );
        Ok(res)
    }

    /// The data of a transfer downloaded from a recipient proxy for `transfer`.
    fn proxy_receive_data(
        &self,
        transfer: &DbTransfer,
        proxy_url: String,
        transfer_id: String,
        result: &GetConsignmentResponse,
    ) -> Result<ProxyReceiveData, Error> {
        Ok(ProxyReceiveData {
            proxy_url,
            transfer_id,
            // the sender endpoint arrives in RgbTransport (rpc://) format; convert to an HTTP URL
            sender_proxy: self.convert_transport_endpoint_url(&result.sender_transport_endpoint)?,
            sender_pubkey: result.sender_pk.clone(),
            consignment_hash: result.consignment_hash.clone(),
            recipient_encryption: transfer.recipient_encryption,
            batch: result.batch,
        })
    }

    /// Decode and (if needed) decrypt the consignment downloaded from a recipient proxy to
    /// `receive_dir`, returning whether it could be (a malformed payload counts as one that
    /// fails decryption or verification).
    fn decrypt_received_consignment(
        &self,
        consignment: &str,
        data: &ProxyReceiveData,
        recipient_seed: &[u8],
        receive_dir: &Path,
    ) -> Result<bool, Error> {
        // prepare the receive directory before storing any payload or metadata, also on retries
        create_dir_synced(receive_dir)?;
        let consignment_path = Self::receive_consignment_path_in(receive_dir);
        match self.decrypt_blob_with_shared_key_to_file(
            consignment,
            data.recipient_encryption,
            recipient_seed,
            &data.sender_pubkey,
            &data.consignment_hash,
            &consignment_path,
        ) {
            Ok(()) => Ok(true),
            Err(e @ Error::IO { .. }) => Err(e),
            Err(_) => {
                error!(self.logger(), "Failed to decrypt/verify consignment");
                Ok(false)
            }
        }
    }

    /// Save the metadata of the consignment of a transfer downloaded from a recipient proxy along
    /// with it, so that it can be processed by [`Self::wait_consignment`] without downloading it
    /// again, and persist the transfer ID, the consignment hash and the sender proxy endpoint
    /// (for the ACK).
    fn record_received_consignment(
        &self,
        txn: &DbTxn,
        transfer: &DbTransfer,
        data: &ProxyReceiveData,
    ) -> Result<(), Error> {
        let meta = ReceivedConsignmentMeta {
            proxy_url: Some(data.proxy_url.clone()),
            transfer_id: Some(data.transfer_id.clone()),
            sender_transport_endpoint: data.sender_proxy.clone(),
            sender_pubkey: data.sender_pubkey.clone(),
            consignment_hash: data.consignment_hash.clone(),
            batch: data.batch,
        };
        let meta_str = serde_json::to_string(&meta).map_err(InternalError::from)?;
        atomic_write(
            &self.get_receive_consignment_meta_path(transfer),
            meta_str.as_bytes(),
        )?;
        let mut ut: DbTransferActMod = transfer.clone().into();
        ut.consignment_hash = ActiveValue::Set(Some(data.consignment_hash.clone()));
        ut.proxy_transfer_id = ActiveValue::Set(Some(data.transfer_id.clone()));
        txn.update_transfer(&mut ut)?;
        self.save_sender_transport_endpoint(txn, transfer.idx, &data.sender_proxy)?;
        Ok(())
    }

    /// Decrypt the consignment of a transfer downloaded from a recipient proxy to its receive
    /// path and record it (see [`Self::record_received_consignment`]). A consignment that can't be
    /// decrypted or verified is refused instead.
    fn save_received_consignment(
        &self,
        txn: &DbTxn,
        batch_transfer: &DbBatchTransfer,
        transfer: &DbTransfer,
        proxy_url: String,
        transfer_id: String,
        result: GetConsignmentResponse,
    ) -> Result<SavedConsignment, Error> {
        // the recipient's per-operation Ed25519 secret seed (used to derive the shared secret)
        let recipient_seed = batch_transfer
            .operation_secret_key
            .clone()
            .unwrap_or_default();
        let data = self.proxy_receive_data(transfer, proxy_url, transfer_id, &result)?;
        if !self.decrypt_received_consignment(
            &result.consignment,
            &data,
            &recipient_seed,
            &self.get_receive_dir(transfer),
        )? {
            let (proxy_url, transfer_id) = (data.proxy_url.clone(), data.transfer_id.clone());
            let mut updated_batch_transfer: DbBatchTransferActMod = batch_transfer.clone().into();
            // refused as a regular transfer, posting a NACK (a mint consignment leaves it to
            // ack_consignment): being unreadable, the consignment can't be known to be a mint.
            // Even if it is one, its transfer still fails when the invoice expires should the NACK
            // keep failing, as only a checked mint is exempt from failing (see is_mint)
            let res = self.refuse_consignment(
                txn,
                &ReceiveMode::Proxy(data),
                transfer,
                &recipient_seed,
                &mut updated_batch_transfer,
                false,
            )?;
            self.release_handled_transfer(
                txn,
                transfer,
                &proxy_url,
                &transfer_id,
                &recipient_seed,
                res.as_ref(),
            );
            return Ok(SavedConsignment::Refused(res));
        }
        self.record_received_consignment(txn, transfer, &data)?;
        Ok(SavedConsignment::Saved(data))
    }

    /// Once the consignment of a transfer downloaded from a recipient proxy has been handled
    /// (ACKed or refused, `handled` being the updated batch transfer), its data is saved locally
    /// and the proxy can delete it, while the transfer keeps counting towards the invoice quota,
    /// unless it is a refused transfer to a reusable invoice, which is deleted to free its quota
    /// slot.
    fn release_handled_transfer(
        &self,
        txn: &DbTxn,
        transfer: &DbTransfer,
        proxy_url: &str,
        transfer_id: &str,
        recipient_seed: &[u8],
        handled: Option<&DbBatchTransfer>,
    ) {
        let Some(updated) = handled else {
            return;
        };
        if !self.releases_received_transfer_data() {
            return;
        }
        let delete = transfer.invoice_idx.is_some() && updated.status == TransferStatus::Failed;
        self.release_transfer_data_on_commit(txn, proxy_url, transfer_id, recipient_seed, delete);
    }

    /// The payments (see `find_payments`) to `transfer` that no transfer other than `except` has
    /// received yet, and whether any was left out as received. A payer spending the change of an
    /// earlier payment to a reusable blind invoice carries it, to the same seal, in the
    /// consignment history.
    fn new_payments<'c>(
        &self,
        txn: &DbTxn,
        consignment: &'c RgbTransfer,
        matcher: &ReceiveMatcher,
        transfer: &DbTransfer,
        except: Option<i32>,
    ) -> Result<(Vec<ConsignmentPayment<'c>>, bool), Error> {
        let spent = Self::known_spent_opouts(consignment);
        let payments: Vec<_> = self.find_payments(consignment, matcher, &spent).collect();
        if payments.is_empty() {
            return Ok((payments, false));
        }
        let recipient_id = transfer
            .recipient_id
            .as_deref()
            .expect("transfer should have a recipient ID");
        let received: Vec<_> = txn
            .get_incoming_transfers_by_recipient_id(recipient_id)?
            .into_iter()
            .filter(|(t, b)| Some(t.idx) != except && !b.failed())
            .collect();
        let (already, payments): (Vec<_>, Vec<_>) = payments.into_iter().partition(|p| {
            let txid = p.bundle.witness_id().to_string();
            let vout = p.payment_seal.vout();
            received.iter().any(|(t, b)| {
                b.txid.as_deref() == Some(txid.as_str())
                    && match t.recipient_type {
                        Some(RecipientTypeFull::Witness { vout: t_vout }) => t_vout == vout,
                        _ => true,
                    }
            })
        });
        Ok((payments, !already.is_empty()))
    }

    /// Discover the transfers to the reusable invoices that can still receive them (see
    /// [`DbInvoice::live`]), asking their recipient proxies; an asset-filtered refresh only asks
    /// for the ones to the invoices of that asset. The first transfer to an invoice is assigned to
    /// the receive created along with the invoice, each following one gets an incoming transfer of
    /// its own (a copy of the first one), until the invoice quota is reached.
    ///
    /// A transfer gets a local one only once its consignment has been downloaded, checked (see
    /// [`Self::check_discovered_transfer`]) and saved, to be handled by
    /// [`Self::wait_consignment`], so that one that can't be downloaded doesn't take a quota slot.
    /// One that wasn't posted by its sender or doesn't pass the check (e.g. spam) is deleted from
    /// the proxy, leaving nothing behind, so a failed deletion is retried by discovering it again.
    /// A transfer that failed locally is deleted from the proxy too (see
    /// [`Self::release_handled_transfer`]), which is retried while the proxy still lists it, so
    /// that it frees its quota slot there as well.
    fn discover_invoice_transfers(&self, txn: &DbTxn, asset_id: Option<&str>) -> Result<(), Error> {
        let now = now().unix_timestamp();
        let invoices: Vec<DbInvoice> = txn
            .iter_invoices()?
            .into_iter()
            .filter(|i| i.live(now))
            .filter(|i| asset_id.is_none() || i.asset_id.as_deref() == asset_id)
            .collect();
        if invoices.is_empty() {
            return Ok(());
        }
        let db_data = txn.get_db_data(false)?;
        for invoice in invoices {
            let mut invoice_transfers: Vec<(&DbTransfer, DbBatchTransfer)> = db_data
                .transfers
                .iter()
                .filter(|t| t.invoice_idx == Some(invoice.idx))
                .map(|t| {
                    let (_, bt) =
                        t.related_transfers(&db_data.asset_transfers, &db_data.batch_transfers);
                    (t, bt)
                })
                .collect();
            invoice_transfers.sort_by_key(|(t, _)| t.idx);
            // the first transfer was created along with the invoice and holds its data
            let Some((first, first_batch)) = invoice_transfers.first().cloned() else {
                continue;
            };
            let mut known: HashSet<String> = invoice_transfers
                .iter()
                .filter_map(|(t, _)| t.proxy_transfer_id.clone())
                .collect();
            let failed: HashSet<String> = invoice_transfers
                .iter()
                .filter(|(_, bt)| bt.failed())
                .filter_map(|(t, _)| t.proxy_transfer_id.clone())
                .collect();
            let mut active = invoice_transfers
                .iter()
                .filter(|(t, bt)| t.proxy_transfer_id.is_some() && !bt.failed())
                .count() as u32;
            let mut first_free = first.proxy_transfer_id.is_none()
                && first_batch.status == TransferStatus::WaitingCounterparty;
            if active >= invoice.quota && failed.is_empty() {
                continue;
            }
            let recipient_id = first
                .recipient_id
                .clone()
                .expect("transfer should have a recipient ID");
            let recipient_pk = hex::encode(first.recipient_pubkey.clone().unwrap_or_default());
            let invoice_id = invoice_id(&recipient_id, &recipient_pk);
            let recipient_seed = first_batch.operation_secret_key.clone().unwrap_or_default();
            let tte_data: Vec<_> = txn
                .get_transfer_transport_endpoints_data(first.idx)?
                .into_iter()
                .filter(|(tte, _)| tte.kind == TransportEndpointKind::RecipientProxy)
                .collect();
            for (tte, te) in &tte_data {
                let Some(listed) =
                    self.list_proxy_invoice_transfers(&te.endpoint, &invoice_id, &recipient_seed)
                else {
                    continue;
                };
                for (transfer_id, state) in listed {
                    if failed.contains(&transfer_id) {
                        self.release_transfer_data_on_commit(
                            txn,
                            &te.endpoint,
                            &transfer_id,
                            &recipient_seed,
                            true,
                        );
                        continue;
                    }
                    if state != ProxyTransferState::Pending
                        || active >= invoice.quota
                        || known.contains(&transfer_id)
                    {
                        continue;
                    }
                    #[cfg(test)]
                    if mock_get_consignment_fail() {
                        continue;
                    }
                    let Ok(result) = self.get_consignment(&te.endpoint, transfer_id.clone()) else {
                        continue;
                    };
                    if !Self::posted_by_sender(&invoice_id, &transfer_id, &result) {
                        warn!(
                            self.logger(),
                            "Deleting transfer {transfer_id}, which doesn't match its sender pubkey"
                        );
                        Self::release_transfer_data(
                            self.logger(),
                            &te.endpoint,
                            &transfer_id,
                            &recipient_seed,
                            true,
                        );
                        continue;
                    }
                    debug!(
                        self.logger(),
                        "Discovered transfer {transfer_id} to invoice {}", invoice.idx
                    );
                    let assign_first = first_free;
                    // the receive dir the transfer gets (see add_invoice_transfer)
                    let receive_dir = if assign_first {
                        self.get_receive_dir(first)
                    } else {
                        self.get_transfers_dir()
                            .join(self.invoice_transfer_receive_dir(&recipient_id, &transfer_id))
                    };
                    let checked = self.check_discovered_transfer(
                        txn,
                        first,
                        &invoice,
                        &te.endpoint,
                        &transfer_id,
                        &result,
                        &recipient_seed,
                        &receive_dir,
                    );
                    // a transfer that can't be saved is discovered again on a later refresh
                    let saved = checked.and_then(|data| {
                        let Some(data) = data else {
                            return Ok(false);
                        };
                        txn.with_savepoint(|txn| {
                            let transfer = if assign_first {
                                let mut updated_tte: DbTransferTransportEndpointActMod =
                                    tte.clone().into();
                                updated_tte.used = ActiveValue::Set(true);
                                txn.update_transfer_transport_endpoint(&mut updated_tte)?;
                                first.clone()
                            } else {
                                self.add_invoice_transfer(
                                    txn,
                                    first,
                                    &first_batch,
                                    &invoice,
                                    &tte_data,
                                    &te.endpoint,
                                    &transfer_id,
                                )?
                            };
                            self.record_received_consignment(txn, &transfer, &data)
                        })?;
                        Ok(true)
                    });
                    match saved {
                        Ok(true) => {
                            first_free &= !assign_first;
                            known.insert(transfer_id);
                            active += 1;
                        }
                        // refused: NACKed (best-effort, as its sender endpoint may never take it)
                        // and deleted from the proxy, freeing its quota slot. As it has no local
                        // transfer, a failed deletion is retried by discovering it again
                        Ok(false) => {
                            warn!(
                                self.logger(),
                                "Refusing transfer {transfer_id}, which can't be paying invoice {}",
                                invoice.idx
                            );
                            self.remove_receive_dir(&receive_dir);
                            if let Ok(sender_proxy) = self
                                .convert_transport_endpoint_url(&result.sender_transport_endpoint)
                                && let Err(e) = self.sign_and_post_ack(
                                    &sender_proxy,
                                    &transfer_id,
                                    false,
                                    &result.consignment_hash,
                                    &recipient_seed,
                                )
                            {
                                warn!(self.logger(), "Failed to post NACK: {e}");
                            }
                            Self::release_transfer_data(
                                self.logger(),
                                &te.endpoint,
                                &transfer_id,
                                &recipient_seed,
                                true,
                            );
                        }
                        Err(e) => {
                            warn!(
                                self.logger(),
                                "Failed to save discovered transfer {transfer_id}: {e}"
                            );
                            self.remove_receive_dir(&receive_dir);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Add an incoming transfer to a reusable invoice, copying the data of the `first` transfer
    /// created along with the invoice, returning it.
    #[allow(clippy::too_many_arguments)]
    fn add_invoice_transfer(
        &self,
        txn: &DbTxn,
        first: &DbTransfer,
        first_batch: &DbBatchTransfer,
        invoice: &DbInvoice,
        tte_data: &[(DbTransferTransportEndpoint, DbTransportEndpoint)],
        proxy_url: &str,
        transfer_id: &str,
    ) -> Result<DbTransfer, Error> {
        let batch_transfer_idx = txn.set_batch_transfer(DbBatchTransferActMod {
            status: ActiveValue::Set(TransferStatus::WaitingCounterparty),
            expiration: ActiveValue::Set(first_batch.expiration),
            created_at: ActiveValue::Set(now().unix_timestamp()),
            min_confirmations: ActiveValue::Set(first_batch.min_confirmations),
            incoming: ActiveValue::Set(true),
            operation_secret_key: ActiveValue::Set(first_batch.operation_secret_key.clone()),
            retention_deadline: ActiveValue::Set(first_batch.retention_deadline),
            ..Default::default()
        })?;
        // the asset of the invoice, as the first transfer to an invoice without one gets the
        // asset it receives
        let asset_transfer_idx = txn.set_asset_transfer(DbAssetTransferActMod {
            user_driven: ActiveValue::Set(true),
            batch_transfer_idx: ActiveValue::Set(batch_transfer_idx),
            asset_id: ActiveValue::Set(invoice.asset_id.clone()),
            ..Default::default()
        })?;
        let recipient_id = first
            .recipient_id
            .clone()
            .expect("transfer should have a recipient ID");
        // the recipient type of a witness receive gets its vout once the consignment is accepted
        let recipient_type = match &first.recipient_type {
            Some(RecipientTypeFull::Witness { .. }) => RecipientTypeFull::Witness { vout: None },
            other => other
                .clone()
                .expect("transfer should have a recipient type"),
        };
        let transfer_idx = txn.set_transfer(DbTransferActMod {
            asset_transfer_idx: ActiveValue::Set(asset_transfer_idx),
            requested_assignment: ActiveValue::Set(first.requested_assignment.clone()),
            receive_amount_policy: ActiveValue::Set(first.receive_amount_policy),
            recipient_id: ActiveValue::Set(Some(recipient_id.clone())),
            recipient_type: ActiveValue::Set(Some(recipient_type)),
            invoice_string: ActiveValue::Set(first.invoice_string.clone()),
            recipient_pubkey: ActiveValue::Set(first.recipient_pubkey.clone()),
            recipient_encryption: ActiveValue::Set(first.recipient_encryption),
            invoice_idx: ActiveValue::Set(first.invoice_idx),
            proxy_transfer_id: ActiveValue::Set(Some(transfer_id.to_string())),
            receive_dir: ActiveValue::Set(Some(
                self.invoice_transfer_receive_dir(&recipient_id, transfer_id),
            )),
            ..Default::default()
        })?;
        for (_, te) in tte_data {
            self.save_transfer_transport_endpoint(
                txn,
                transfer_idx,
                &LocalTransportEndpoint {
                    endpoint: te.endpoint.clone(),
                    transport_type: te.transport_type,
                    used: te.endpoint == proxy_url,
                    usable: true,
                },
            )?;
        }
        Ok(txn
            .get_transfer(transfer_idx)?
            .expect("transfer should exist"))
    }

    /// The name of the receive dir of a transfer to a reusable invoice other than the first one.
    fn invoice_transfer_receive_dir(&self, recipient_id: &str, transfer_id: &str) -> String {
        // the transfer ID has been checked to be a hex digest (see list_proxy_invoice_transfers)
        format!(
            "{}_{}",
            self.normalize_recipient_id(recipient_id),
            &transfer_id[..16]
        )
    }

    /// Remove the receive dir of a discovered transfer that didn't get a local one (best-effort).
    fn remove_receive_dir(&self, receive_dir: &Path) {
        match fs::remove_dir_all(receive_dir) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => warn!(
                self.logger(),
                "Failed to remove receive dir {}: {e}",
                receive_dir.display()
            ),
        }
    }

    /// Check a transfer discovered for a reusable invoice before it gets a local one (see
    /// [`Self::discover_invoice_transfers`]), decrypting its consignment into `receive_dir`,
    /// returning its data if it passes.
    ///
    /// Its consignment must be decrypted and verified and pay `first` (the transfer created along
    /// with the invoice) at a single destination not received yet (so a copy of a received
    /// transfer is refused), with the seal blinding derived from the keys of both parties, an
    /// asset of a schema the wallet supports and of the invoice asset, if any.
    /// Only what the consignment shows is looked at, without validating it (which is done once
    /// it's processed by [`Self::wait_consignment`]): this is meant to drop, leaving nothing
    /// behind, what can't be paying the invoice (e.g. spam).
    #[allow(clippy::too_many_arguments)]
    fn check_discovered_transfer(
        &self,
        txn: &DbTxn,
        first: &DbTransfer,
        invoice: &DbInvoice,
        proxy_url: &str,
        transfer_id: &str,
        result: &GetConsignmentResponse,
        recipient_seed: &[u8],
        receive_dir: &Path,
    ) -> Result<Option<ProxyReceiveData>, Error> {
        let Ok(data) = self.proxy_receive_data(
            first,
            proxy_url.to_string(),
            transfer_id.to_string(),
            result,
        ) else {
            error!(self.logger(), "Invalid sender transport endpoint");
            return Ok(None);
        };
        if !self.decrypt_received_consignment(
            &result.consignment,
            &data,
            recipient_seed,
            receive_dir,
        )? {
            return Ok(None);
        }
        let consignment_path = Self::receive_consignment_path_in(receive_dir);
        let consignment = match RgbTransfer::load_file(&consignment_path) {
            Ok(c) => c,
            Err(e) => {
                error!(self.logger(), "Failed to load consignment file: {e}");
                return Ok(None);
            }
        };
        let Ok(asset_schema) = AssetSchema::try_from(consignment.schema_id()) else {
            error!(self.logger(), "Consignment has an unknown schema");
            return Ok(None);
        };
        if !self.supports_schema(&asset_schema) {
            error!(
                self.logger(),
                "The wallet doesn't support the provided schema: {}", asset_schema
            );
            return Ok(None);
        }
        if invoice
            .asset_id
            .as_ref()
            .is_some_and(|a| *a != consignment.contract_id().to_string())
        {
            error!(
                self.logger(),
                "Received a different asset than the expected one"
            );
            return Ok(None);
        }
        let Some(blinding) = Self::proxy_seal_blinding(recipient_seed, &data.sender_pubkey)? else {
            error!(self.logger(), "Invalid sender pubkey");
            return Ok(None);
        };
        let matcher = first.receive_matcher(Some(blinding))?;
        let (payments, _) = self.new_payments(txn, &consignment, &matcher, first, None)?;
        if payments.len() != 1 {
            error!(
                self.logger(),
                "Consignment doesn't pay the invoice at a single destination"
            );
            return Ok(None);
        }
        Ok(Some(data))
    }

    /// Find the transfer to an invoice on a recipient proxy and download its consignment.
    ///
    /// The proxy is asked for the pending transfers of the invoice, the first one whose transfer
    /// ID matches the one derived from the invoice ID and the sender pubkey is returned. Invoices
    /// are single-use, so at most one transfer is expected. Proxy errors (e.g. an unreachable
    /// proxy or an invoice it doesn't know) make it skip the proxy.
    fn find_invoice_transfer(
        &self,
        proxy_url: &str,
        invoice_id: &str,
        recipient_seed: &[u8],
    ) -> Result<Option<(String, GetConsignmentResponse)>, Error> {
        let Some(listed) = self.list_proxy_invoice_transfers(proxy_url, invoice_id, recipient_seed)
        else {
            return Ok(None);
        };
        for (transfer_id, state) in listed {
            if state != ProxyTransferState::Pending {
                continue;
            }
            if let Some(result) =
                self.fetch_invoice_transfer(proxy_url, invoice_id, &transfer_id)?
            {
                return Ok(Some((transfer_id, result)));
            }
        }
        Ok(None)
    }

    /// The transfers to an invoice on a recipient proxy, with their state, sorted by ID, or `None`
    /// if the proxy cannot list them (e.g. it is unreachable or doesn't know the invoice). A
    /// transfer ID is a hex-encoded SHA-256 digest (see [`is_transfer_id`]): any other ID listed by
    /// the proxy is ignored, as it is used to name the directory of the transfer data.
    fn list_proxy_invoice_transfers(
        &self,
        proxy_url: &str,
        invoice_id: &str,
        recipient_seed: &[u8],
    ) -> Option<Vec<(String, ProxyTransferState)>> {
        let transfers = match list_invoice_transfers(proxy_url, invoice_id, recipient_seed) {
            Ok(res) => match (res.result, res.error) {
                (Some(transfers), None) => transfers,
                (_, err) => {
                    debug!(self.logger(), "Transfer list error: {:?}", err);
                    return None;
                }
            },
            Err(e) => {
                debug!(self.logger(), "Transfer list error: {e}");
                return None;
            }
        };
        let mut listed: Vec<(String, ProxyTransferState)> = transfers
            .into_iter()
            .filter(|(transfer_id, _)| {
                let valid = is_transfer_id(transfer_id);
                if !valid {
                    warn!(
                        self.logger(),
                        "Ignoring invalid transfer ID {transfer_id:?}"
                    );
                }
                valid
            })
            .collect();
        listed.sort_by(|(a, _), (b, _)| a.cmp(b));
        Some(listed)
    }

    /// Whether a blind receive still waiting for the counterparty may be failed, which releases its
    /// blinded UTXO (`v1.0-changes-spec.md` 6.1). Before the invoice expiration the receive can be
    /// cancelled. After it, the blinded UTXO stays reserved until the invoice expiration has passed
    /// on the proxies' clocks too and then, on each recipient proxy, either a `transfer.list` shows
    /// no pending transfer or the proxy retention grace has passed, since a transfer created before
    /// the expiration (e.g. a donation, whose TX is broadcast already) can be downloaded until then
    /// and would otherwise assign its assets to a spent UTXO. An "invoice not reserved" answer is
    /// taken as no pending transfer, as the proxy can delete the invoice data once nothing is
    /// pending, accepting that it can't be told apart from a data wipe.
    fn blind_receive_may_be_failed(
        &self,
        txn: &DbTxn,
        batch_transfer: &DbBatchTransfer,
        db_data: &DbData,
    ) -> Result<bool, Error> {
        let Some(retention_deadline) = batch_transfer.retention_deadline else {
            return Ok(true);
        };
        let now = now().unix_timestamp();
        if !batch_transfer.is_expired(now) {
            return Ok(true);
        }
        let skew_margin = i64::from(clock_skew_margin());
        if !batch_transfer.is_expired_with_margin(now, clock_skew_margin()) {
            return Ok(false);
        }
        if retention_deadline.saturating_add(skew_margin) < now {
            return Ok(true);
        }
        let (_, transfer) =
            batch_transfer.get_incoming_transfer(&db_data.asset_transfers, &db_data.transfers)?;
        let (Some(recipient_id), Some(recipient_pubkey), Some(recipient_seed)) = (
            &transfer.recipient_id,
            &transfer.recipient_pubkey,
            &batch_transfer.operation_secret_key,
        ) else {
            return Ok(true);
        };
        let invoice_id = invoice_id(recipient_id, &hex::encode(recipient_pubkey));
        for (tte, te) in txn.get_transfer_transport_endpoints_data(transfer.idx)? {
            if tte.kind != TransportEndpointKind::RecipientProxy {
                continue;
            }
            let res = list_invoice_transfers(&te.endpoint, &invoice_id, recipient_seed);
            let nothing_pending = match res {
                Ok(res) => match (res.result, res.error) {
                    (Some(transfers), None) => transfers
                        .values()
                        .all(|state| *state != ProxyTransferState::Pending),
                    (_, Some(err)) => matches!(map_proxy_error(err), Error::InvoiceNotReserved),
                    (None, None) => false,
                },
                Err(_) => false,
            };
            if !nothing_pending {
                debug!(
                    self.logger(),
                    "Recipient proxy {} may still hold a transfer to the invoice", te.endpoint
                );
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Download the consignment of a transfer to an invoice, if available and posted by the sender
    /// the transfer ID was derived from.
    fn fetch_invoice_transfer(
        &self,
        proxy_url: &str,
        invoice_id: &str,
        transfer_id: &str,
    ) -> Result<Option<GetConsignmentResponse>, Error> {
        let result = match self.get_consignment(proxy_url, transfer_id.to_string()) {
            Err(Error::NoConsignment) => return Ok(None),
            Err(e) => return Err(e),
            Ok(r) => r,
        };
        if !Self::posted_by_sender(invoice_id, transfer_id, &result) {
            warn!(
                self.logger(),
                "Ignoring transfer {transfer_id}, which doesn't match its sender pubkey"
            );
            return Ok(None);
        }
        Ok(Some(result))
    }

    /// The seal blinding of a transfer exchanged through a proxy, derived from the keys of both
    /// parties, or `None` if the sender pubkey is invalid.
    fn proxy_seal_blinding(
        recipient_seed: &[u8],
        sender_pubkey: &str,
    ) -> Result<Option<u64>, Error> {
        let seed: [u8; 32] = recipient_seed.try_into().map_err(|_| Error::Internal {
            details: s!("invalid recipient secret key"),
        })?;
        let Some(sender_vk) = hex::decode(sender_pubkey)
            .ok()
            .and_then(|pk| verifying_key_from_bytes(&pk).ok())
        else {
            return Ok(None);
        };
        Ok(Some(
            derive_shared(&ed25519_from_seed(&seed), &sender_vk)?.seal_blinding,
        ))
    }

    /// Whether a transfer to an invoice was posted by its sender: a transfer whose ID doesn't match
    /// the sender pubkey was not.
    fn posted_by_sender(
        invoice_id: &str,
        transfer_id: &str,
        result: &GetConsignmentResponse,
    ) -> bool {
        self::transfer_id(invoice_id, &result.sender_pk) == transfer_id
    }

    /// Run [`Self::release_transfer_data`] once `txn` commits: if the refresh is rolled back, the
    /// wallet may still need the proxy data to retry handling the transfer.
    fn release_transfer_data_on_commit(
        &self,
        txn: &DbTxn,
        proxy_url: &str,
        transfer_id: &str,
        recipient_seed: &[u8],
        delete: bool,
    ) {
        let proxy_url = proxy_url.to_string();
        let transfer_id = transfer_id.to_string();
        let recipient_seed = recipient_seed.to_vec();
        let logger = self.logger().clone();
        txn.on_commit(move || {
            Self::release_transfer_data(&logger, &proxy_url, &transfer_id, &recipient_seed, delete);
        });
    }

    /// Let the recipient proxy delete the data of a transfer that has been handled
    /// (`transfer.retrieved`), also freeing its invoice quota slot if `delete` is set
    /// (`transfer.delete`). Failures are only logged, as the proxy deletes the data anyway once the
    /// invoice expires.
    fn release_transfer_data(
        logger: &Logger,
        proxy_url: &str,
        transfer_id: &str,
        recipient_seed: &[u8],
        delete: bool,
    ) {
        let Ok(seed) = <[u8; 32]>::try_from(recipient_seed) else {
            return;
        };
        #[cfg(test)]
        if delete && mock_transfer_delete_fail() {
            warn!(logger, "Failed to release the transfer data: mocked");
            return;
        }
        let sk = ed25519_from_seed(&seed);
        let message = if delete {
            delete_transfer_message(transfer_id)
        } else {
            transfer_retrieved_message(transfer_id)
        };
        let signature = hex::encode(sign_ed25519(&sk, &sha256_digest(message.as_bytes())));
        let res = ProxyClient::new(proxy_url).and_then(|client| {
            if delete {
                client.delete_transfer(transfer_id, &signature)
            } else {
                client.transfer_retrieved(transfer_id, &signature)
            }
        });
        match res {
            Ok(r) if r.error.is_none() => {}
            Ok(r) => warn!(logger, "Failed to release the transfer data: {:?}", r.error),
            Err(e) => warn!(logger, "Failed to release the transfer data: {e}"),
        }
    }

    /// The config to validate a consignment received by this wallet, of an asset with the given
    /// schema, reporting the witnesses mined above `safe_height` (if any) in a warning: the
    /// operations DAG is built if the schema supports a reject list, to check the assignments
    /// received against it (see `check_received_consignment`).
    fn received_validation_config(
        &self,
        asset_schema: AssetSchema,
        safe_height: Option<NonZeroU32>,
    ) -> ValidationConfig {
        ValidationConfig {
            chain_net: self.chain_net(),
            build_ops_dag: asset_schema.supports_reject_list(),
            safe_height,
        }
    }

    /// Map an error validating a consignment received by this wallet, logging it: an invalid
    /// consignment is reported as an [`Error::InvalidConsignment`], to be refused.
    fn received_validation_error(&self, e: Error) -> Error {
        match e {
            Error::ConsignmentValidationFailed { details } => {
                error!(self.logger(), "Consignment is invalid: {}", details);
                Error::InvalidConsignment
            }
            e => {
                if let Error::Network { .. } = e {
                    warn!(self.logger(), "Network error during consignment validation");
                }
                e
            }
        }
    }

    /// Phase 2 of the validation of a consignment received by this wallet (validated with the
    /// config given by `received_validation_config`), followed, if `with_reject_list`, by the
    /// check of the assignments it pays this recipient against the reject list of its asset.
    ///
    /// The consignment must be refused if an [`Error::InvalidConsignment`] or an
    /// [`Error::ConsignmentRejected`] is returned.
    fn check_received_consignment<R: ResolveWitness>(
        &self,
        pending: PendingConsignment<true>,
        resolver: &R,
        asset_schema: AssetSchema,
        receiving: &HashMap<Opout, Assignment>,
        with_reject_list: bool,
    ) -> Result<ValidTransfer, Error> {
        // phase 2: resolve the witnesses and finalize, which requires all the claims
        // to be resolved by now
        let valid_consignment =
            resolve_witnesses(pending, resolver).map_err(|e| self.received_validation_error(e))?;
        let validation_status = valid_consignment.validation_status();
        debug!(
            self.logger(),
            "Consignment validity: {:?}",
            validation_status.validity()
        );

        if with_reject_list && asset_schema.supports_reject_list() {
            check_reject_list(
                asset_schema,
                valid_consignment.genesis(),
                validation_status.ops_dag.as_ref(),
                |source| self.reject_list(source),
                &receiving.keys().copied().collect(),
            )
            .inspect_err(|e| {
                if let Error::ConsignmentRejected { opouts } = e {
                    error!(
                        self.logger(),
                        "Found {} opout(s) that must be rejected",
                        opouts.len()
                    );
                }
            })?;
            info!(
                self.logger(),
                "Didn't find any opout(s) that should be rejected"
            );
        }

        Ok(valid_consignment)
    }

    fn save_received_mint(
        &self,
        transfer: &DbTransfer,
        received_mint: &ReceivedMint,
    ) -> Result<(), Error> {
        let serialized = serde_json::to_string(received_mint).map_err(InternalError::from)?;
        atomic_write(
            &self.get_received_mint_path(transfer),
            serialized.as_bytes(),
        )
    }

    /// Path of the mint locks the received consignment at `consignment_path` waits for (see
    /// [`PendingMintLocks`]).
    fn get_receive_mint_locks_path(&self, consignment_path: &Path) -> PathBuf {
        consignment_path.with_extension("mint_locks.json")
    }

    fn consignment_file_digest(consignment_path: &Path) -> Result<String, Error> {
        Ok(hex::encode(sha256_digest(&fs::read(consignment_path)?)))
    }

    fn save_pending_mint_locks(
        &self,
        consignment_path: &Path,
        bridge_location: &BridgeLocation,
        claims: Vec<Claim>,
    ) -> Result<(), Error> {
        let BridgeLocation::Evm(EvmContract { chain_id, address }) = bridge_location;
        let pending_mint_locks = PendingMintLocks {
            consignment_digest: Self::consignment_file_digest(consignment_path)?,
            evm_chain_id: *chain_id,
            bridge_contract: *address,
            claims,
        };
        let serialized = serde_json::to_string(&pending_mint_locks).map_err(InternalError::from)?;
        atomic_write(
            &self.get_receive_mint_locks_path(consignment_path),
            serialized.as_bytes(),
        )
    }

    /// Whether the received consignment at `consignment_path` is still waiting for the mint locks
    /// saved for it: none of them found expired and some not finalized yet. Anything else (no
    /// locks saved, or saved for another consignment, no lock left to wait for, one expired, an EVM
    /// RPC endpoint missing or on another chain) is left to the processing of the consignment.
    fn waiting_for_mint_locks(&self, consignment_path: &Path) -> Result<bool, Error> {
        let Some(pending_mint_locks) =
            fs::read_to_string(self.get_receive_mint_locks_path(consignment_path))
                .ok()
                .and_then(|s| serde_json::from_str::<PendingMintLocks>(&s).ok())
        else {
            return Ok(false);
        };
        if Self::consignment_file_digest(consignment_path).ok()
            != Some(pending_mint_locks.consignment_digest)
        {
            return Ok(false);
        }
        let chain_id = pending_mint_locks.evm_chain_id;
        let Some(evm_rpc_url) = self.evm_rpc_url(chain_id) else {
            return Ok(false);
        };
        let evm_client = EvmClient::new(evm_rpc_url)?;
        let mint_resolver = MintClaimResolver::new(&evm_client);
        let bridge_location = BridgeLocation::Evm(EvmContract {
            chain_id,
            address: pending_mint_locks.bridge_contract,
        });
        let claim_resolver = match CheckedClaimResolver::with(&mint_resolver, bridge_location) {
            Ok(claim_resolver) => claim_resolver,
            Err(ClaimResolverError::WrongChainId { .. }) => return Ok(false),
            Err(e) => return Err(e.into()),
        };
        let mut unconfirmed = 0;
        for claim in &pending_mint_locks.claims {
            if !claim_resolver.is_confirmed(claim)? {
                let Claim::Lock { opid, .. } = claim;
                if mint_resolver.is_expired(opid) {
                    return Ok(false);
                }
                unconfirmed += 1;
            }
        }
        if unconfirmed == 0 {
            return Ok(false);
        }
        info!(
            self.logger(),
            "{unconfirmed} mint lock(s) not found or not confirmed on the external chain yet, \
             will retry"
        );
        Ok(true)
    }

    // validate a received consignment, if valid import any unknown asset (and its media), persist
    // the receive colorings, then update the transfer status (ACKing the consignment when possible)
    fn process_received_consignment(
        &self,
        txn: &DbTxn,
        batch_transfer: &DbBatchTransfer,
        asset_transfer: &DbAssetTransfer,
        transfer: &DbTransfer,
        consignment_path: &Path,
        mode: ReceiveMode,
        updated_batch_transfer: &mut DbBatchTransferActMod,
    ) -> Result<Option<DbBatchTransfer>, Error> {
        let mut stock = self.rgb_stock(txn)?;
        // the recipient's per-operation Ed25519 secret seed (for ACK signing / decryption)
        let recipient_seed = batch_transfer
            .operation_secret_key
            .clone()
            .unwrap_or_default();
        // the mint paying the recipient, once the consignment is found to carry one
        let mut received_mint: Option<ReceivedMint> = None;
        // refuse the consignment (see refuse_consignment), ending the processing. A mint is known
        // as such once checked (by an earlier refresh) or once its claims are read.
        // A macro and not a closure, as it returns from this function and a closure would have to
        // borrow `updated_batch_transfer` mutably (and `received_mint`) for the whole body
        macro_rules! refuse {
            () => {
                return self.refuse_consignment(
                    txn,
                    &mode,
                    transfer,
                    &recipient_seed,
                    updated_batch_transfer,
                    received_mint.is_some() || self.get_received_mint_path(transfer).exists(),
                )
            };
        }
        // a consignment waiting for mint locks has been validated as far as it can be without them
        if self.waiting_for_mint_locks(consignment_path)? {
            return Ok(None);
        }
        let consignment = match RgbTransfer::load_file(consignment_path) {
            Ok(c) => c,
            Err(e) => {
                error!(self.logger(), "Failed to load consignment file: {e}");
                refuse!();
            }
        };
        let contract_id = consignment.contract_id();
        let asset_id = contract_id.to_string();
        let asset_schema: AssetSchema = consignment.schema_id().try_into()?;

        // check if the received schema is supported
        if !self.supports_schema(&asset_schema) {
            error!(
                self.logger(),
                "The wallet doesn't support the provided schema: {}", asset_schema
            );
            refuse!();
        }

        // check if DB transfer is connected to an asset
        if let Some(aid) = asset_transfer.asset_id.clone() {
            // check if asset transfer is connected to the asset we are actually receiving
            if aid != asset_id {
                error!(
                    self.logger(),
                    "Received a different asset than the expected one"
                );
                refuse!();
            }
        }

        // the blinded UTXO is gone, or marked as not existing, if the TX creating it was replaced
        // before confirming. One not existing for another reason (e.g. not synced yet by this
        // cosigner of a multisig wallet) is fine: its TX is not one the BDK wallet dropped
        let blinded_utxo_idx = match transfer.recipient_type {
            Some(RecipientTypeFull::Blind { ref unblinded_utxo }) => {
                match txn.get_txo(unblinded_utxo)? {
                    Some(txo) if txo.exists || !self.bdk_dropped_tx(&txo.txid) => Some(txo.idx),
                    _ => {
                        warn!(
                            self.logger(),
                            "The blinded UTXO {unblinded_utxo} does not exist anymore"
                        );
                        refuse!();
                    }
                }
            }
            _ => None,
        };

        // identify what pays this recipient (with the proxy exchange, the seal blinding derived
        // from the keys of both parties), to locate the payment once the consignment is validated
        let blinding = match &mode {
            ReceiveMode::Proxy(data) => {
                let Some(blinding) =
                    Self::proxy_seal_blinding(&recipient_seed, &data.sender_pubkey)?
                else {
                    error!(self.logger(), "Invalid sender pubkey");
                    refuse!();
                };
                Some(blinding)
            }
            ReceiveMode::OutOfBand { .. } => None,
        };
        let matcher = transfer.receive_matcher(blinding)?;

        // validate consignment
        debug!(self.logger(), "Validating consignment...");
        let safe_height = NonZeroU32::new(self.safe_height(batch_transfer.min_confirmations)?);
        let validation_config = self.received_validation_config(asset_schema, safe_height);
        // phase 1: everything that only depends on the consignment itself, then the external
        // claims (mint locks) to confirm before resolving the witnesses
        #[cfg(test)]
        count_received_consignment_validation();
        let pending_and_claims =
            validate_deterministic(&consignment, asset_schema, &validation_config).and_then(
                |mut pending| {
                    let claims = pending_claims(&mut pending, asset_schema)?;
                    Ok((pending, claims))
                },
            );
        let (mut pending, pending_claims) =
            match pending_and_claims.map_err(|e| self.received_validation_error(e)) {
                Ok(pending_and_claims) => pending_and_claims,
                Err(Error::InvalidConsignment) => refuse!(),
                Err(e) => return Err(e),
            };

        // locate the payment to us, now that the consignment structure has been validated
        let (mut payments, any_received) =
            self.new_payments(txn, &consignment, &matcher, transfer, Some(transfer.idx))?;
        if payments.len() != 1 {
            if payments.is_empty() && any_received {
                error!(
                    self.logger(),
                    "The payment has already been received by another transfer"
                );
            } else if payments.is_empty() {
                error!(
                    self.logger(),
                    "Cannot find any unspent assignment paying this recipient"
                );
            } else {
                error!(
                    self.logger(),
                    "Consignment pays this recipient at {} destinations, refusing it as ambiguous",
                    payments.len()
                );
            }
            refuse!();
        }
        let ConsignmentPayment {
            bundle: paying_bundle,
            payment_seal,
            receiving,
        } = payments.remove(0);
        // for witness receives, the vout of the bundle witness TX being paid
        let vout = payment_seal.vout();
        let witness_id = paying_bundle.witness_id();
        let txid = witness_id.to_string();

        // an invoice is paid by a single allocation: a sender never needs more, as amounts can
        // always be merged, while each extra allocation weighs on the receiving UTXO (spending it
        // moves all of its allocations, which a bundle limits)
        let single_allocation = receiving.len() == 1;
        #[cfg(test)]
        let single_allocation = single_allocation || accept_multiple_allocations();
        if !single_allocation {
            error!(
                self.logger(),
                "Consignment pays this recipient {} allocations, refusing it",
                receiving.len()
            );
            refuse!();
        }

        // the mint paying this recipient, if any
        let paying_opid = paying_mint_opid(
            asset_schema,
            paying_bundle,
            receiving.keys().map(|opout| opout.op),
        );

        // what is received has to be of the type the invoice requests, if it requests one, and
        // satisfy its receive amount policy. A mint has to pay exactly the requested amount,
        // regardless of the policy, as the lock made by the recipient has to match the amount
        // minted. A donation is accepted without these checks, as the sender has broadcast it
        // already: refusing it wouldn't stop it, it would only leave the allocations it pays
        // untracked
        let receive_amount_policy = if paying_opid.is_some() {
            Some(ReceiveAmountPolicy::Exact)
        } else if Self::donation_signed_tx(&paying_bundle.tx).is_some() {
            None
        } else {
            Some(
                transfer
                    .receive_amount_policy
                    .unwrap_or(ReceiveAmountPolicy::Whatever),
            )
        };
        if let Some(receive_amount_policy) = receive_amount_policy
            && let Some(requested) = transfer
            .requested_assignment
            .as_ref()
            .filter(|a| **a != Assignment::Any)
            // a single allocation pays the invoice (only tests may let more than one through)
            && !receiving.values().next().is_some_and(|received| {
                Self::received_matches_requested(requested, receive_amount_policy, received)
            })
        {
            error!(
                self.logger(),
                "Received assignments {:?} don't match the requested one {:?} with policy {:?}",
                receiving.values(),
                transfer.requested_assignment,
                receive_amount_policy,
            );
            refuse!();
        }

        // the mint paying this recipient, if any, is refused before it's checked, so that no lock
        // is made for it (see get_received_mint): by a wallet that doesn't accept mints; when
        // exchanged out-of-band, as mints are only sent through proxies (see mint_begin) and an
        // out-of-band receive is processed only when its consignment is provided, so nothing would
        // end the wait for the lock; unless the recipient receives the whole amount minted, which
        // the lock has to match, as otherwise the recipient making the lock would also pay for
        // allocations it doesn't receive (e.g. kept by the minter). That it pays the amount the
        // invoice requests is checked above, with the receive amount policy
        let mut paying_claim = None;
        if let Some(paying_opid) = paying_opid {
            if !self.accepts_received_mints() {
                error!(
                    self.logger(),
                    "Consignment is a mint, which this wallet doesn't accept"
                );
                refuse!();
            }
            if matches!(mode, ReceiveMode::OutOfBand { .. }) {
                error!(
                    self.logger(),
                    "Consignment is a mint, which cannot be received out-of-band"
                );
                refuse!();
            }
            let claim = pending_claims.as_ref().and_then(|pending_claims| {
                pending_claims
                    .claims
                    .iter()
                    .find(|Claim::Lock { opid, .. }| *opid == paying_opid)
                    .cloned()
            });
            let minted = claim.as_ref().map(|Claim::Lock { amount, .. }| *amount);
            let received = receiving.values().map(|a| a.main_amount()).sum::<u64>();
            if minted != Some(received) || receiving.keys().any(|opout| opout.op != paying_opid) {
                error!(
                    self.logger(),
                    "Mint of {minted:?} pays this recipient {received} from it, refusing it"
                );
                refuse!();
            }
            paying_claim = claim;
        }
        let pays_mint = paying_claim.is_some();

        // a mint whose lock may have been made completes whatever the wallet does: refusing it then
        // would leave it on an output the wallet doesn't track, so the checks depending on the
        // state at the time they run (the bound on the lock block and the reject list) aren't
        // repeated for a mint checked by the wallet (see get_received_mint), the check being what
        // the lock relied on, nor run for one whose lock is already recorded (e.g. made before the
        // check by a bridge locking right away, or for a wallet restored from a backup older than
        // the check). The UTXO allocations are checked anyway (see below)
        let checked_mint = self.read_received_mint(transfer)?.is_some();
        let mut committed_mint = checked_mint;

        // a UTXO holding more allocations of the asset than a bundle can spend would be frozen,
        // as spending it requires moving all of them, and one holding more allocations than the
        // wallet allows per UTXO goes against its setting: refuse a consignment that would cause
        // either (e.g. paying a UTXO the change of a send has just filled up). This is intended
        // even when some of the allocations counted are still pending, as their transfers settling
        // would take the UTXO past the limit, while waiting to know whether they fail would leave
        // this transfer pending. The other unpaid invoices on the UTXO count too, each for the
        // single allocation that pays it, as they were handed out with a slot reserved for it;
        // this also keeps counting a transfer whose colorings were rolled back after its ACK. A
        // mint whose lock may have been made is refused too, as that loses only the mint, while
        // accepting it would take the UTXO past the limit (freezing all the allocations of the
        // asset on it, the mint included, when past the one of a bundle)
        let receive_outpoint = match &transfer.recipient_type {
            Some(RecipientTypeFull::Blind { unblinded_utxo }) => unblinded_utxo.clone(),
            Some(RecipientTypeFull::Witness { .. }) => Outpoint {
                txid: txid.clone(),
                vout: vout.ok_or(InternalError::Unexpected)?,
            },
            _ => return Err(InternalError::Unexpected.into()),
        };
        let taken = self.count_utxo_taken_slots(
            txn,
            &receive_outpoint,
            &asset_id,
            transfer.idx,
            asset_transfer.idx,
        )?;
        let max_per_utxo = self.max_allocations_per_utxo() as usize;
        if taken.all + taken.invoices + receiving.len() > max_per_utxo {
            error!(
                self.logger(),
                "Consignment pays {} allocation(s) to a UTXO already holding {} and with {} other \
                 unpaid invoice(s), exceeding the {max_per_utxo} allowed per UTXO",
                receiving.len(),
                taken.all,
                taken.invoices,
            );
            refuse!();
        }
        if taken.asset + taken.invoices + receiving.len() > max_utxo_asset_allocations() {
            error!(
                self.logger(),
                "Consignment pays {} allocation(s) of the asset to a UTXO already holding {} and \
                 with {} other unpaid invoice(s), exceeding the {} a UTXO can hold and still be \
                 spent",
                receiving.len(),
                taken.asset,
                taken.invoices,
                max_utxo_asset_allocations()
            );
            refuse!();
        }
        // a transition can't spend more than u64::MAX of an asset, which BFA assets (with no
        // supply limit) can exceed: refuse a consignment that would take the amount of the asset
        // the UTXO holds or is due past it, as spending the UTXO moves all of it
        let received_amount: u128 = receiving
            .values()
            .map(|a| u128::from(a.main_amount()))
            .sum();
        if taken.asset_amount + received_amount > u128::from(u64::MAX) {
            error!(
                self.logger(),
                "Consignment pays {received_amount} of the asset to a UTXO already holding {}, \
                 exceeding the {} a UTXO can hold and still be spent",
                taken.asset_amount,
                u64::MAX
            );
            refuse!();
        }
        // a UTXO holds at most one mint right of an asset, as issued: refuse a consignment paying
        // one to a UTXO already holding one, or due to receive one (from a pending transfer or
        // another unpaid invoice requesting one, as for the slots above)
        let receives_mint_right = receiving.values().any(|a| *a == Assignment::MintRight);
        if receives_mint_right && taken.mint_rights > 0 {
            error!(
                self.logger(),
                "Consignment pays a mint right to a UTXO already holding or due to receive one"
            );
            refuse!();
        }

        // the paying witness TX may not have been broadcast yet, the others must be on-chain
        let resolver = OffchainResolver {
            witness_id: Some(witness_id),
            consignment: &consignment,
            fallback: &self.blockchain_resolver(),
        };

        let mut bridge_circulating_supply = None;
        if let Some(PendingClaims {
            bridge_location,
            claims,
        }) = pending_claims
        {
            // the RPC endpoint configured for the chain the mint locks live on is checked to
            // actually be on it before being asked about the claims. A missing or misconfigured
            // endpoint is a local issue, not one with the consignment: keep it and retry at the
            // next refresh, without blocking the other transfers, until the transfer expires or,
            // once the mint has been checked (when it no longer expires by a timestamp), until its
            // lock is found expired
            let BridgeLocation::Evm(EvmContract { chain_id, address }) = &bridge_location;
            let (chain_id, address) = (*chain_id, *address);
            received_mint = paying_claim.as_ref().map(|claim| {
                let Claim::Lock {
                    opid,
                    amount,
                    before_block,
                    ..
                } = claim;
                ReceivedMint {
                    opid: opid.to_string(),
                    lock_id: LockId::from(claim).to_string(),
                    amount: *amount,
                    before_block: *before_block,
                    evm_chain_id: chain_id,
                    bridge_contract: address.to_string(),
                }
            });
            let Some(evm_rpc_url) = self.evm_rpc_url(chain_id) else {
                warn!(
                    self.logger(),
                    "Cannot resolve mint locks: no EVM RPC URL configured for chain ID \
                     {chain_id}, will retry"
                );
                return Ok(None);
            };
            let evm_client = EvmClient::new(evm_rpc_url)?;
            let mint_resolver = MintClaimResolver::new(&evm_client);
            let claim_resolver = match CheckedClaimResolver::with(&mint_resolver, bridge_location) {
                Ok(claim_resolver) => claim_resolver,
                Err(ClaimResolverError::WrongChainId { expected, actual }) => {
                    warn!(
                        self.logger(),
                        "Cannot resolve mint locks: the EVM RPC endpoint configured for chain \
                         ID {expected} is on chain ID {actual}, will retry"
                    );
                    return Ok(None);
                }
                Err(e) => return Err(e.into()),
            };
            debug!(
                self.logger(),
                "Resolving claims {:?} at bridge location {:?}",
                claims,
                claim_resolver.location()
            );

            // confirm each pending claim that has a matching lock recorded by the bridge contract
            // as of the latest finalized block of the external chain, included before the block
            // it commits to. A mint whose lock wasn't is refused right away, as it will never be
            // confirmed
            let unconfirmed = match resolve_claims(&mut pending, &claim_resolver, &claims, |opid| {
                mint_resolver.is_expired(opid)
            }) {
                Ok(unconfirmed) => unconfirmed,
                Err(e @ Error::MintLockExpired { .. }) => {
                    error!(self.logger(), "{e}");
                    refuse!();
                }
                Err(e) => return Err(e),
            };

            let paying_opid = paying_claim.as_ref().map(|Claim::Lock { opid, .. }| *opid);
            if let Some(opid) = &paying_opid
                && !unconfirmed.contains(opid)
            {
                debug!(self.logger(), "Mint lock already finalized");
                committed_mint = true;
            }

            // a missing mint lock doesn't make the consignment invalid, the lock may simply
            // not have happened yet or not be finalized yet: keep the (cached)
            // consignment and try again at the next refresh, until the lock expires
            if !unconfirmed.is_empty() {
                // the locks to look up at the next refreshes
                let mut waiting_for = unconfirmed.clone();
                // a checked mint is waited for until its lock is finalized or found expired, which
                // must not depend on other locks the check doesn't bound: the other mints the
                // consignment carries (in the paying bundle or in the history) have to be
                // confirmed before the mint is checked. Until then it's waited for like any other
                // receive, expiring with the invoice, looking up only those locks
                let others_unconfirmed = unconfirmed.iter().any(|opid| Some(*opid) != paying_opid);
                if received_mint.is_some() && !checked_mint && others_unconfirmed {
                    info!(
                        self.logger(),
                        "Mint not checked yet, waiting for the other mints it relies on"
                    );
                    waiting_for.retain(|opid| Some(*opid) != paying_opid);
                }
                // a mint is posted before its lock is made, so that its recipient can check it
                // first: check it now (once), assuming the lock is there, so the user knows whether
                // to make it, and what to lock (see get_received_mint)
                if let Some(received_mint) = &received_mint
                    && let Some(paying_claim) = &paying_claim
                    && !checked_mint
                    && !others_unconfirmed
                {
                    if !committed_mint
                        && evm_client.mint_lock_recorded(
                            &address,
                            &LockId::from(paying_claim),
                            received_mint.amount,
                            received_mint.before_block,
                        )?
                    {
                        debug!(self.logger(), "Mint lock already recorded");
                        committed_mint = true;
                    }
                    if !committed_mint {
                        // a checked mint is waited for until its lock is finalized or found
                        // expired, keeping the receiving UTXO unspendable: refuse one committing
                        // to a block further than configured, before anyone has a reason to make
                        // the lock
                        let max_mint_lock_blocks = self
                            .evm_chain(chain_id)
                            .expect("configured along with the EVM RPC URL")
                            .max_mint_lock_blocks;
                        let latest_block = evm_client.block_number()?;
                        if received_mint.before_block
                            > latest_block.saturating_add(max_mint_lock_blocks)
                        {
                            error!(
                                self.logger(),
                                "Mint lock has to be included before block {}, more than {} \
                                 blocks after the latest external chain block {}",
                                received_mint.before_block,
                                max_mint_lock_blocks,
                                latest_block
                            );
                            refuse!();
                        }
                    }
                    let mut assumed = pending.clone();
                    let unresolved: Vec<Claim> =
                        assumed.pending().unresolved_claims().cloned().collect();
                    for claim in &unresolved {
                        assumed
                            .pending()
                            .resolve_claim(claim)
                            .map_err(|e| Error::Internal {
                                details: format!("unexpected claim resolution error: {e}"),
                            })?;
                    }
                    let valid_consignment = match self.check_received_consignment(
                        assumed,
                        &resolver,
                        asset_schema,
                        &receiving,
                        !committed_mint,
                    ) {
                        Ok(valid_consignment) => valid_consignment,
                        Err(Error::InvalidConsignment | Error::ConsignmentRejected { .. }) => {
                            refuse!()
                        }
                        Err(e) => return Err(e),
                    };
                    // the media of an unknown asset is fetched now rather than at settlement, as
                    // the recipient proxy may delete it before then, the mint being waited for past
                    // the invoice expiration (see get_received_mint)
                    if asset_transfer.asset_id.is_none()
                        && txn.check_asset_exists(asset_id.clone()).is_err()
                    {
                        let valid_contract = valid_consignment.into_valid_contract();
                        let attachments =
                            self.extract_attachments(&stock, &valid_contract, asset_schema)?;
                        if !self.fetch_and_save_attachments(attachments, &mode, &recipient_seed)? {
                            refuse!();
                        }
                    }
                    self.save_received_mint(transfer, received_mint)?;
                    // a backup taken before the check doesn't have it: mark one as required, so
                    // that a backup restored once the lock is made has the mint checked already
                    self.update_backup_info(txn, false)?;
                    info!(
                        self.logger(),
                        "Mint checked, waiting for its lock: {received_mint:?}"
                    );
                }
                // until the locks are finalized or one is found expired, the next refreshes only
                // look them up, without validating the consignment again
                let unconfirmed_claims = claims
                    .iter()
                    .filter(|claim| {
                        let Claim::Lock { opid, .. } = claim;
                        waiting_for.contains(opid)
                    })
                    .cloned()
                    .collect();
                self.save_pending_mint_locks(
                    consignment_path,
                    claim_resolver.location(),
                    unconfirmed_claims,
                )?;
                info!(
                    self.logger(),
                    "{} mint lock(s) not found or not confirmed on the external chain yet, will \
                     retry",
                    unconfirmed.len()
                );
                return Ok(None);
            }

            // the bridge accounts all the confirmed mints, saved as the asset's known circulating
            // supply once the consignment is accepted
            bridge_circulating_supply = self.read_bridge_circulating_supply(&evm_client, &address);
        }

        // phase 2 and the checks on what the consignment pays
        let valid_consignment = match self.check_received_consignment(
            pending,
            &resolver,
            asset_schema,
            &receiving,
            !committed_mint,
        ) {
            Ok(valid_consignment) => valid_consignment,
            Err(Error::InvalidConsignment | Error::ConsignmentRejected { .. }) => refuse!(),
            Err(e) => return Err(e),
        };
        let validation_status = valid_consignment.validation_status().clone();
        if let Some(received_mint) = &received_mint {
            self.save_received_mint(transfer, received_mint)?;
        }

        if asset_transfer.asset_id.is_none() {
            if txn.check_asset_exists(asset_id.clone()).is_err() {
                // unknown asset
                debug!(self.logger(), "Receiving unknown contract...");
                let valid_contract = valid_consignment.clone().into_valid_contract();

                let attachments =
                    self.extract_attachments(&stock, &valid_contract, asset_schema)?;
                if !self.fetch_and_save_attachments(attachments, &mode, &recipient_seed)? {
                    refuse!();
                }

                self.save_new_asset_internal(
                    txn,
                    &mut stock,
                    asset_schema,
                    valid_contract,
                    Some(valid_consignment.clone()),
                )?;
                debug!(self.logger(), "Contract registered");
            }

            // add asset info to transfer if missing
            let mut updated_asset_transfer: DbAssetTransferActMod = asset_transfer.clone().into();
            updated_asset_transfer.asset_id = ActiveValue::Set(Some(asset_id.clone()));
            txn.update_asset_transfer(&mut updated_asset_transfer)?;
        }
        self.update_bfa_known_circulating_supply(txn, asset_id.clone(), bridge_circulating_supply)?;

        // keep the validated consignment while the transfer is pending, to avoid validating again
        let valid_consignment_path = self.get_receive_valid_consignment_path(consignment_path);
        atomic_write_with(&valid_consignment_path, |tmp| {
            Ok(valid_consignment.save_file(tmp)?)
        })?;

        debug!(
            self.logger(),
            "Consignment is valid. Receiving '{:?}' of contract '{}'", receiving, asset_id
        );

        updated_batch_transfer.txid = ActiveValue::Set(Some(txid.clone()));

        let utxo_idx = match transfer.recipient_type {
            Some(RecipientTypeFull::Blind { .. }) => {
                blinded_utxo_idx.expect("checked for blind receives")
            }
            Some(RecipientTypeFull::Witness { .. }) => {
                let mut updated_transfer: DbTransferActMod = transfer.clone().into();
                updated_transfer.recipient_type =
                    ActiveValue::Set(Some(RecipientTypeFull::Witness { vout }));
                txn.update_transfer(&mut updated_transfer)?;
                let db_utxo = DbTxoActMod {
                    txid: ActiveValue::Set(txid.clone()),
                    vout: ActiveValue::Set(vout.unwrap()),
                    btc_amount: ActiveValue::Set(s!("0")),
                    spent: ActiveValue::Set(false),
                    exists: ActiveValue::Set(false),
                    pending_witness: ActiveValue::Set(true),
                    ..Default::default()
                };
                txn.set_txo(db_utxo)?
            }
            _ => return Err(InternalError::Unexpected.into()),
        };
        // a consignment can be processed again once its colorings are saved (e.g. by a watch-only
        // multisig wallet, while the cosigners haven't decided on it): replace them instead of
        // saving them twice
        txn.del_coloring(asset_transfer.idx)?;
        for assignment in receiving.into_values() {
            let db_coloring = DbColoringActMod {
                txo_idx: ActiveValue::Set(utxo_idx),
                asset_transfer_idx: ActiveValue::Set(asset_transfer.idx),
                r#type: ActiveValue::Set(ColoringType::Receive),
                assignment: ActiveValue::Set(assignment),
                ..Default::default()
            };
            txn.set_coloring(db_coloring)?;
        }

        // if the consignment contains unsafe history set status to WaitingSafeHeight and stop here
        if validation_status.validity() == Validity::Warnings {
            let unsafe_txids =
                Self::collect_unsafe_history_txids(&validation_status.warnings, &txid);
            if !unsafe_txids.is_empty() {
                warn!(
                    self.logger(),
                    "Unsafe history detected in consignment: {unsafe_txids:?}"
                );
                updated_batch_transfer.status = ActiveValue::Set(TransferStatus::WaitingSafeHeight);
                return Ok(Some(txn.update_batch_transfer(updated_batch_transfer)?));
            }
        }

        let donation_tx = Self::donation_signed_tx(&paying_bundle.tx);

        self.ack_consignment(
            txn,
            batch_transfer,
            transfer,
            updated_batch_transfer,
            &mode,
            &recipient_seed,
            donation_tx,
            pays_mint,
        )
    }

    fn provide_out_of_band_consignment_impl(
        &self,
        txn: &DbTxn,
        consignment_path_in: &str,
        media_file_paths: Vec<String>,
    ) -> Result<RefreshResult, Error> {
        let consignment =
            RgbTransfer::load_file(consignment_path_in).map_err(|_| Error::InvalidFilePath {
                file_path: consignment_path_in.to_string(),
            })?;

        let db_data = txn.get_db_data(false)?;

        let asset_id = consignment.contract_id().to_string();

        let spent = Self::known_spent_opouts(&consignment);
        let mut matches = vec![];
        for batch_transfer in &db_data.batch_transfers {
            // skip non-incoming transfers and transfers that are not waiting for a counterparty
            if !batch_transfer.incoming
                || batch_transfer.status != TransferStatus::WaitingCounterparty
            {
                continue;
            }
            let (asset_transfer, transfer) = batch_transfer
                .get_incoming_transfer(&db_data.asset_transfers, &db_data.transfers)?;
            // skip transfers bound to a different asset
            if asset_transfer
                .asset_id
                .as_ref()
                .is_some_and(|aid| aid != &asset_id)
            {
                continue;
            }
            // skip transfers that are not set up for out-of-band exchange
            if !transfer.uses_out_of_band_exchange() {
                continue;
            }

            // check if a consignment bundle pays this transfer: this only selects the transfers
            // the consignment may be for, any payment is enough, as each one selected is then
            // processed by process_received_consignment, which refuses the consignment unless it
            // pays the transfer at exactly one destination
            let matcher = transfer.receive_matcher(None)?;
            if self
                .find_payments(&consignment, &matcher, &spent)
                .next()
                .is_some()
            {
                matches.push((
                    batch_transfer.clone(),
                    asset_transfer.clone(),
                    transfer.clone(),
                ));
            }
        }
        if matches.is_empty() {
            return Err(Error::CannotProvideOutOfBandConsignment {
                details: s!("no pending receive transfer matches the provided consignment"),
            });
        }

        // a single consignment (for one asset) can pay more than one of this wallet's pending
        // invoices (e.g. a sender batched a send to two of them), so process every matched receive
        let mut results: RefreshResult = HashMap::new();
        for (batch_transfer, asset_transfer, transfer) in matches {
            let recipient_id = transfer
                .recipient_id
                .clone()
                .expect("matched transfer should have a recipient ID");
            debug!(
                self.logger(),
                "Providing out-of-band consignment for recipient ID: {recipient_id}"
            );

            // copy the provided consignment to the canonical receive path, so later refresh stages
            // (safe height, confirmations) find it where they expect it
            create_dir_synced(&self.get_receive_dir(&transfer))?;
            let consignment_path = self.get_receive_consignment_path(&transfer);
            atomic_write_with(&consignment_path, |tmp| {
                fs::copy(consignment_path_in, tmp)?;
                Ok(())
            })?;

            let mut updated_batch_transfer: DbBatchTransferActMod = batch_transfer.clone().into();
            let mode = ReceiveMode::OutOfBand {
                media_file_paths: media_file_paths.clone(),
            };
            let updated = self.process_received_consignment(
                txn,
                &batch_transfer,
                &asset_transfer,
                &transfer,
                &consignment_path,
                mode,
                &mut updated_batch_transfer,
            )?;

            results.insert(
                batch_transfer.idx,
                RefreshedTransfer {
                    updated_status: updated.map(|t| t.status),
                    failure: None,
                },
            );
        }

        Ok(results)
    }

    fn wait_safe_height(
        &mut self,
        txn: &DbTxn,
        batch_transfer: &DbBatchTransfer,
        db_data: &DbData,
    ) -> Result<Option<DbBatchTransfer>, Error> {
        debug!(self.logger(), "Waiting safe height...");

        let (_, transfer) =
            batch_transfer.get_incoming_transfer(&db_data.asset_transfers, &db_data.transfers)?;
        let txid = batch_transfer
            .txid
            .as_deref()
            .expect("batch_transfer in WaitingSafeHeight must have a txid");

        // a transfer from the previous proxy protocol cannot be ACKed anymore, so waiting for a
        // safe height is pointless. Failing it right away, without waiting for the expiration, is
        // safe: in that protocol the recipient only ACKed after this wait, so no ACK was ever
        // posted and a non-donation sender never broadcasts without it; a donation was broadcast
        // at send time, which the chain check below (mempool included) catches
        if batch_transfer.is_legacy() {
            let mut updated_batch_transfer: DbBatchTransferActMod = batch_transfer.clone().into();
            if self.indexer().get_tx_confirmations(txid)?.is_some() {
                info!(
                    self.logger(),
                    "TX of a transfer from the previous proxy protocol found on-chain"
                );
                updated_batch_transfer.status =
                    ActiveValue::Set(TransferStatus::WaitingConfirmations);
                return Ok(Some(
                    txn.update_batch_transfer(&mut updated_batch_transfer)?,
                ));
            }
            info!(
                self.logger(),
                "Transfer from the previous proxy protocol cannot be completed, failing it"
            );
            return Ok(Some(self.fail_batch_transfer(txn, batch_transfer)?));
        }

        let valid_consignment = self.load_received_valid_transfer(batch_transfer, &transfer)?;
        let validation_status = valid_consignment.validation_status();
        let unsafe_txids = Self::collect_unsafe_history_txids(&validation_status.warnings, txid);

        if !unsafe_txids.is_empty() {
            let safe_height = self.safe_height(batch_transfer.min_confirmations)?;
            for txid in unsafe_txids {
                let Some(tx_height) = self.tx_height(txid)? else {
                    return Ok(None);
                };
                if tx_height > safe_height {
                    return Ok(None);
                }
            }
        }

        // the paying bundle is the one committed by the witness TX saved when the consignment was
        // accepted: matching the consignment again could yield another one, as the seal blinding
        // a proxy witness receive was matched with isn't known here
        let paying_bundle = valid_consignment
            .bundles
            .iter()
            .find(|bundle| bundle.witness_id().to_string() == txid);
        let signed_tx =
            paying_bundle.and_then(|paying_bundle| Self::donation_signed_tx(&paying_bundle.tx));
        // the mint paying the recipient was saved when the consignment was accepted
        let mint_consignment = self.get_received_mint_path(&transfer).exists();

        let mut updated_batch_transfer: DbBatchTransferActMod = batch_transfer.clone().into();
        let tte_data = txn.get_transfer_transport_endpoints_data(transfer.idx)?;
        let mode = if tte_data.is_empty() {
            ReceiveMode::OutOfBand {
                media_file_paths: vec![],
            }
        } else {
            let proxy_url =
                Self::used_recipient_proxy_endpoint(&tte_data).expect("there should be 1 used TTE");
            let consignment_meta_path = self.get_receive_consignment_meta_path(&transfer);
            let meta: ReceivedConsignmentMeta =
                serde_json::from_str(&fs::read_to_string(&consignment_meta_path)?)
                    .map_err(InternalError::from)?;
            let transfer_id = transfer
                .proxy_transfer_id
                .clone()
                .or(meta.transfer_id)
                .ok_or_else(|| Error::Internal {
                    details: s!("missing transfer ID"),
                })?;
            ReceiveMode::Proxy(ProxyReceiveData {
                proxy_url,
                transfer_id,
                sender_proxy: meta.sender_transport_endpoint,
                sender_pubkey: meta.sender_pubkey,
                consignment_hash: meta.consignment_hash,
                recipient_encryption: transfer.recipient_encryption,
                batch: meta.batch,
            })
        };
        let recipient_seed = batch_transfer
            .operation_secret_key
            .clone()
            .unwrap_or_default();
        self.ack_consignment(
            txn,
            batch_transfer,
            &transfer,
            &mut updated_batch_transfer,
            &mode,
            &recipient_seed,
            signed_tx,
            mint_consignment,
        )
    }

    fn wait_ack(
        &mut self,
        txn: &DbTxn,
        batch_transfer: &DbBatchTransfer,
        db_data: &DbData,
    ) -> Result<Option<DbBatchTransfer>, Error> {
        debug!(self.logger(), "Waiting ACK...");

        let mut batch_transfer_data =
            batch_transfer.get_transfers(&db_data.asset_transfers, &db_data.transfers)?;

        // collect the (shared) sender proxy endpoint and the IDs of the transfers registered on
        // it; out-of-band recipients have no sender proxy endpoint, as they are not registered
        // there (naming them in ack.get would make the proxy reject the whole request)
        let mut transfer_ids: Vec<String> = vec![];
        let mut sender_proxy: Option<String> = None;
        for asset_transfer_data in &batch_transfer_data.asset_transfers_data {
            for transfer in &asset_transfer_data.transfers {
                let transfer_sender_proxy = txn
                    .get_transfer_transport_endpoints_data(transfer.idx)?
                    .into_iter()
                    .find(|(tte, _)| tte.kind == TransportEndpointKind::SenderProxy)
                    .map(|(_, ce)| ce.endpoint);
                let Some(transfer_sender_proxy) = transfer_sender_proxy else {
                    continue;
                };
                // a SenderProxy endpoint is only ever saved for a proxy recipient transfer, which
                // always has a transfer ID: a missing one is corrupted data, and skipping it would
                // just leave the batch waiting until its expiration, so surface it instead
                let tid = transfer
                    .proxy_transfer_id
                    .clone()
                    .ok_or_else(|| Error::Internal {
                        details: format!(
                            "transfer {} has a sender proxy endpoint but no transfer ID",
                            transfer.idx
                        ),
                    })?;
                transfer_ids.push(tid);
                if sender_proxy.is_none() {
                    sender_proxy = Some(transfer_sender_proxy);
                }
            }
        }
        let Some(sender_proxy) = sender_proxy else {
            // no sender proxy registered (e.g. donation): nothing to wait for here
            return Ok(None);
        };

        // ack.get is authenticated: sign SHA-256(sorted recipient IDs ‖ timestamp) with the
        // operation (sender) key; the proxy verifies it against the registered sender_pk and
        // rejects timestamps outside its tolerance window
        let seed: [u8; 32] = batch_transfer
            .operation_secret_key
            .clone()
            .unwrap_or_default()
            .try_into()
            .map_err(|_| Error::Internal {
                details: s!("invalid operation secret key"),
            })?;
        let sk = ed25519_from_seed(&seed);
        let proxy_client = ProxyClient::new(&sender_proxy)?;
        let ack_res = get_ack_signed(&proxy_client, &transfer_ids, &sk)?;
        debug!(self.logger(), "ACK get response: {:?}", ack_res);
        if let Some(err) = ack_res.error {
            // the sender proxy no longer knows the operation (e.g. it dropped its data): the ACKs
            // cannot be retrieved anymore and whether the TX was released cannot be known, so
            // settle via the chain if a recipient broadcast it, otherwise keep waiting until the
            // broadcast deadline has passed on the proxy's clock too, past which the proxy never
            // hands out a TX even if it recovers the operation and recipients stop broadcasting
            // it (v1.0-changes-spec.md 6.2)
            check_get_ack_error(err)?;
            return self
                .settle_untrusted_batch(
                    txn,
                    batch_transfer,
                    "the sender proxy no longer knows the operation",
                    Error::OperationNotFound,
                )
                .map(Some);
        }
        let ack_data = ack_res.result.ok_or_else(|| Error::Proxy {
            details: s!("missing ack.get result"),
        })?;

        for asset_transfer_data in batch_transfer_data.asset_transfers_data.iter_mut() {
            for transfer in asset_transfer_data.transfers.iter_mut() {
                if transfer.ack.is_some() {
                    continue;
                }
                let tte_data = txn.get_transfer_transport_endpoints_data(transfer.idx)?;
                // a transfer with no transport endpoints at all has nothing to poll; recipients that
                // never responded on the proxy are filtered out below by the missing ACK
                if tte_data.is_empty() {
                    continue;
                }
                // transport endpoints are only saved for a proxy recipient transfer, which always
                // has a transfer ID: a missing one is corrupted data, and skipping it would just
                // leave the batch waiting until its expiration, so surface it instead
                let transfer_id =
                    transfer
                        .proxy_transfer_id
                        .clone()
                        .ok_or_else(|| Error::Internal {
                            details: format!(
                                "transfer {} has transport endpoints but no transfer ID",
                                transfer.idx
                            ),
                        })?;
                debug!(self.logger(), "Transfer ID: {transfer_id}");
                // a transfer absent from the response has not been responded to yet (its ACK/NACK
                // data was already fetched in bulk above)
                let Some(ack) = ack_data.acks.get(&transfer_id).copied() else {
                    continue;
                };

                // verify the recipient's ACK signature
                let pubkey = transfer
                    .recipient_pubkey
                    .as_ref()
                    .ok_or_else(|| Error::Internal {
                        details: s!("missing recipient pubkey"),
                    })?;
                let vk = verifying_key_from_bytes(pubkey)?;
                let consignment_hash =
                    transfer
                        .consignment_hash
                        .clone()
                        .ok_or_else(|| Error::Internal {
                            details: s!("missing consignment hash"),
                        })?;
                let digest = Self::ack_digest(&transfer_id, ack, &consignment_hash);
                // an ACK/NACK must come with the recipient's signature: a missing or malformed one
                // is handled like one that doesn't verify
                let sig_bytes = ack_data
                    .signatures
                    .as_ref()
                    .and_then(|signatures| signatures.get(&transfer_id))
                    .and_then(|sig_hex| sig_hex.as_deref())
                    .and_then(|sig_hex| hex::decode(sig_hex).ok())
                    .filter(|sig_bytes| verify_ed25519(&vk, &digest, sig_bytes));
                let Some(sig_bytes) = sig_bytes else {
                    // the proxy served an ACK the recipient never signed, so it is corrupt or
                    // forging ACKs and nothing it says can be trusted. The batch cannot be failed
                    // right away either, as the proxy may have released the TX and ack.clean would
                    // be refused (due to the stored ACK), so, as v1.0-changes-spec.md 6.3
                    // prescribes, it is settled like one the proxy lost (6.2), surfacing the error
                    // while waiting
                    return self
                        .settle_untrusted_batch(
                            txn,
                            batch_transfer,
                            "the sender proxy serves an invalid ACK signature",
                            Error::InvalidContentSignature,
                        )
                        .map(Some);
                };

                let mut updated_transfer: DbTransferActMod = transfer.clone().into();
                updated_transfer.ack = ActiveValue::Set(Some(ack));
                updated_transfer.ack_signature = ActiveValue::Set(Some(sig_bytes.clone()));
                txn.update_transfer(&mut updated_transfer)?;
                transfer.ack = Some(ack);
                transfer.ack_signature = Some(sig_bytes);
            }
        }

        let mut batch_transfer_transfers: Vec<DbTransfer> = vec![];
        batch_transfer_data
            .asset_transfers_data
            .iter()
            .for_each(|atd| batch_transfer_transfers.extend(atd.transfers.clone()));
        self.try_complete_batch(txn, batch_transfer, &batch_transfer_transfers)
    }

    fn try_complete_batch(
        &mut self,
        txn: &DbTxn,
        batch_transfer: &DbBatchTransfer,
        transfers: &[DbTransfer],
    ) -> Result<Option<DbBatchTransfer>, Error> {
        if transfers.iter().any(|t| t.ack == Some(false)) {
            return Ok(Some(
                self.fail_batch_transfer(txn, batch_transfer)
                    .map_err(|e| match e {
                        Error::MultisigTransferStatusMismatch => Error::MultisigUnexpectedData {
                            details: s!("hub reports accepted=true but recipient sent a NACK"),
                        },
                        other => other,
                    })?,
            ));
        }
        if !transfers.iter().all(|t| t.ack == Some(true)) {
            return Ok(None);
        }

        // a send cancelled when it was ended (see `is_send_cancelled`) is not broadcast, as the
        // caller was told it can no longer complete: no recipient could obtain its signed TX, so
        // it's left to be failed, unless the TX is found on-chain. Only a send cancelled by an
        // earlier version of the wallet gets here, as a send is no longer ended again once saved
        // as waiting for the counterparty
        if self.is_send_cancelled(batch_transfer) {
            debug!(
                self.logger(),
                "Every recipient ACKed the send cancelled when it was ended, not broadcasting it"
            );
            return self.complete_batch_if_tx_on_chain(txn, batch_transfer);
        }

        // every recipient has ACKed: broadcast the transaction if transfer hasn't expired

        // don't broadcast a transfer that has expired: past its expiration the recipient is allowed
        // to fail it, so broadcasting now could complete a transfer the recipient has already given
        // up on. When every ACK came (signed) from the sender proxy, the proxy released the TX to
        // the recipients, so the transfer cannot simply be failed anymore: the TX is broadcast
        // while no invoice has expired, while past that a recipient that didn't obtain the TX
        // (v1.0-changes-spec.md 6.3) may have failed the transfer, so the transfer only progresses
        // if the TX is found on-chain and can otherwise only be failed after spending one of its
        // inputs (v1.0-changes-spec.md 6.1)
        let released = transfers.iter().all(|t| t.ack_signature.is_some());
        let now = now().unix_timestamp();
        if !released && batch_transfer.is_expired(now) {
            debug!(
                self.logger(),
                "Transfer expired before broadcast, failing it instead of broadcasting"
            );
            return Ok(Some(self.fail_batch_transfer(txn, batch_transfer)?));
        }
        if released && Self::any_invoice_expired(transfers, now) {
            if let Some(updated) = self.complete_batch_if_tx_on_chain(txn, batch_transfer)? {
                return Ok(Some(updated));
            }
            // the TX can never confirm once one of its inputs has been spent by another confirmed
            // transaction, which is the only way such an operation can fail
            if self.tx_inputs_spent_elsewhere(batch_transfer)? {
                info!(
                    self.logger(),
                    "An input of the TX has been spent by another confirmed transaction, failing the transfer"
                );
                return Ok(Some(self.fail_batch_transfer(txn, batch_transfer)?));
            }
            warn!(
                self.logger(),
                "Every recipient ACKed but an invoice has expired: not broadcasting the TX"
            );
            return Ok(None);
        }
        match self.set_hub_accept_status(batch_transfer.idx)? {
            Some(true) => {}
            Some(false) => return Ok(Some(self.fail_batch_transfer(txn, batch_transfer)?)),
            None => return Ok(None),
        }
        Ok(Some(self.broadcast_batch(txn, batch_transfer)?))
    }

    /// Whether the invoice expiration of any recipient has passed, accounting for the clock skew
    /// with the recipient.
    fn any_invoice_expired(transfers: &[DbTransfer], now: i64) -> bool {
        transfers
            .iter()
            .filter_map(|t| t.invoice_expiration)
            .any(|exp| now + PROXY_CLOCK_SKEW_MARGIN_SECS as i64 >= exp)
    }

    /// Broadcast the TX of an outgoing batch transfer (a no-op on the network if a recipient
    /// already did), update the RGB state and move the transfer to `WaitingConfirmations`.
    fn broadcast_batch(
        &mut self,
        txn: &DbTxn,
        batch_transfer: &DbBatchTransfer,
    ) -> Result<DbBatchTransfer, Error> {
        let txid = batch_transfer
            .txid
            .as_ref()
            .expect("batch transfer should have a TXID");
        let transfer_dir = self.get_transfers_dir().join(txid);
        let signed_tx = self.get_signed_tx(&transfer_dir)?;
        let mut stock = self.rgb_stock(txn)?;
        let fascia = read_fascia(&transfer_dir.join(FASCIA_FILE))?;
        self.broadcast_and_update_rgb(txn, &mut stock, signed_tx, fascia)?;
        let mut updated_batch_transfer: DbBatchTransferActMod = batch_transfer.clone().into();
        updated_batch_transfer.status = ActiveValue::Set(TransferStatus::WaitingConfirmations);

        txn.update_batch_transfer(&mut updated_batch_transfer)
    }

    /// Settle an outgoing batch transfer whose sender proxy can no longer be relied upon to tell
    /// whether the signed TX was released (it lost the operation, or serves an ACK with an invalid
    /// signature), as `v1.0-changes-spec.md` 6.2 and 6.3 prescribe: complete it if its TX is
    /// on-chain, otherwise fail it once its broadcast deadline (expiration plus the sender proxy
    /// retention grace) has passed on the proxy's clock too, past which the proxy never hands out
    /// a TX and recipients that obtained it stop broadcasting it, accepting the residual risk of a
    /// TX broadcast later anyway.
    ///
    /// While the transfer has to keep waiting, `waiting_error` is returned, so that the refresh
    /// reports why the transfer cannot progress and a fail attempt is denied.
    ///
    /// `reason` describes why the proxy cannot be relied upon, for the logs.
    fn settle_untrusted_batch(
        &mut self,
        txn: &DbTxn,
        batch_transfer: &DbBatchTransfer,
        reason: &str,
        waiting_error: Error,
    ) -> Result<DbBatchTransfer, Error> {
        if let Some(updated) = self.complete_batch_if_tx_on_chain(txn, batch_transfer)? {
            return Ok(updated);
        }
        if !broadcast_deadline_passed_beyond_skew_margin(batch_transfer) {
            return Err(waiting_error);
        }
        warn!(
            self.logger(),
            "Failing a transfer past its broadcast deadline as {reason}: its TX can still be broadcast if it was released"
        );
        self.fail_batch_transfer(txn, batch_transfer)
    }

    /// Complete an outgoing batch transfer waiting for its counterparty if its TX is on-chain
    /// (mempool included), which happens when a recipient obtained the TX from the sender proxy
    /// and broadcast it without the sender learning about the ACKs.
    ///
    /// Finding the TX guarantees the transfer cannot be failed. Not finding it gives no
    /// guarantee: a recipient may still hold the TX and broadcast it later.
    fn complete_batch_if_tx_on_chain(
        &mut self,
        txn: &DbTxn,
        batch_transfer: &DbBatchTransfer,
    ) -> Result<Option<DbBatchTransfer>, Error> {
        let Some(txid) = &batch_transfer.txid else {
            return Ok(None);
        };
        if self.indexer().get_tx_confirmations(txid)?.is_none() {
            return Ok(None);
        }
        info!(
            self.logger(),
            "TX of a transfer waiting for the counterparty found on-chain"
        );
        Ok(Some(self.broadcast_batch(txn, batch_transfer)?))
    }

    fn provide_out_of_band_ack_impl(
        &mut self,
        txn: &DbTxn,
        recipient_id: String,
    ) -> Result<Option<OperationResult>, Error> {
        let db_data = txn.get_db_data(false)?;
        let mut found = false;
        let mut outgoing = false;
        let mut pending = false;
        let mut candidate = None;
        // a recipient ID can be shared by several transfers (a send to self, a retry after a
        // failed send, a reused invoice): consider all of them and record the ACK only if exactly
        // one pending send can take it
        for transfer in db_data
            .transfers
            .iter()
            .filter(|t| t.recipient_id.as_deref() == Some(recipient_id.as_str()))
        {
            found = true;
            let asset_transfer = db_data
                .asset_transfers
                .iter()
                .find(|at| at.idx == transfer.asset_transfer_idx)
                .expect("transfer should have an asset transfer");
            let batch_transfer = db_data
                .batch_transfers
                .iter()
                .find(|bt| bt.idx == asset_transfer.batch_transfer_idx)
                .expect("asset transfer should have a batch transfer");
            if batch_transfer.incoming {
                continue;
            }
            outgoing = true;
            if batch_transfer.status != TransferStatus::WaitingCounterparty {
                continue;
            }
            pending = true;
            // a RECIPIENT-facing proxy endpoint means the consignment/ACK are exchanged
            // automatically (via refresh); the sender's own SenderProxy endpoint (v1.0, for ACK
            // retrieval) doesn't make the recipient automated, so it must not block an
            // out-of-band ACK
            let tte_data = txn.get_transfer_transport_endpoints_data(transfer.idx)?;
            if tte_data
                .iter()
                .any(|(tte, _)| tte.kind == TransportEndpointKind::RecipientProxy)
            {
                continue;
            }
            // the ACK can't tell which of the sends it's for: recording it for the wrong one would
            // let it be broadcast without the recipient having ACKed it
            if candidate.is_some() {
                return Err(Error::CannotProvideOutOfBandAck {
                    details: s!("recipient ID matches several pending sends"),
                });
            }
            candidate = Some((transfer.clone(), batch_transfer.clone()));
        }
        let (transfer, batch_transfer) = candidate.ok_or_else(|| Error::CannotProvideOutOfBandAck {
            // report the most specific reason among the matching transfers, so that an incoming
            // or past one doesn't hide a send that can't take the ACK for another reason
            details: if !found {
                s!("no transfer found for the provided recipient ID")
            } else if !outgoing {
                s!("only outgoing transfers can be ACKed")
            } else if !pending {
                s!("only WaitingCounterparty transfers can be ACKed")
            } else {
                s!("recipient uses an automated transport; use refresh() to complete it instead")
            },
        })?;

        // record the out-of-band ACK (if not there already)
        if transfer.ack != Some(true) {
            let mut updated_transfer: DbTransferActMod = transfer.clone().into();
            updated_transfer.ack = ActiveValue::Set(Some(true));
            txn.update_transfer(&mut updated_transfer)?;
        }

        // gather the batch's transfers, reflecting the ACK just recorded, and try to complete the
        // batch (broadcasting only once every recipient, out-of-band or automated transport, has
        // ACKed)
        let batch_transfer_data =
            batch_transfer.get_transfers(&db_data.asset_transfers, &db_data.transfers)?;
        let mut transfers: Vec<DbTransfer> = vec![];
        batch_transfer_data
            .asset_transfers_data
            .iter()
            .for_each(|atd| transfers.extend(atd.transfers.clone()));
        // reflect the ACK in-memory, since `db_data` was loaded before the ACK was written to the
        // DB and `get_transfers` thus returns stale copies
        for t in transfers.iter_mut() {
            if t.idx == transfer.idx {
                t.ack = Some(true);
            }
        }

        let Some(updated) = self.try_complete_batch(txn, &batch_transfer, &transfers)? else {
            // other recipients still need to ACK: leave the batch WaitingCounterparty
            return Ok(None);
        };
        if updated.status != TransferStatus::WaitingConfirmations {
            // the batch was failed instead of broadcast (e.g. it expired)
            return Err(Error::CannotProvideOutOfBandAck {
                details: s!("transfer could not be completed"),
            });
        }

        let txid = updated
            .txid
            .clone()
            .expect("broadcast batch transfer should have a TXID");

        // recover the entropy used at send time for the operation result
        let transfer_dir = self.get_transfers_dir().join(&txid);
        let info_file = transfer_dir.join(TRANSFER_DATA_FILE);
        let serialized_info = fs::read_to_string(info_file)?;
        let info_contents: InfoBatchTransfer =
            serde_json::from_str(&serialized_info).map_err(InternalError::from)?;

        Ok(Some(OperationResult {
            txid,
            batch_transfer_idx: updated.idx,
            entropy: info_contents.entropy,
        }))
    }

    fn tx_height(&self, txid: String) -> Result<Option<u32>, Error> {
        let txid = RgbTxid::from_str(&txid).map_err(|_| Error::InvalidTxid)?;
        Ok(
            match self
                .blockchain_resolver()
                .resolve_witness(txid)
                .map_err(|e| Error::Network {
                    details: e.to_string(),
                })? {
                WitnessStatus::Resolved(_, WitnessOrd::Mined(witness_pos)) => {
                    Some(witness_pos.height().get())
                }
                _ => None,
            },
        )
    }

    fn wait_confirmations(
        &mut self,
        txn: &DbTxn,
        batch_transfer: &DbBatchTransfer,
        db_data: &DbData,
        incoming: bool,
        skip_sync: bool,
    ) -> Result<Option<DbBatchTransfer>, Error> {
        debug!(self.logger(), "Waiting confirmations...");
        let txid = batch_transfer
            .txid
            .clone()
            .expect("batch transfer should have a TXID");
        debug!(
            self.logger(),
            "Getting details of transaction with ID '{}'...", txid
        );
        let confirmations = self.indexer().get_tx_confirmations(&txid)?;
        debug!(self.logger(), "Confirmations: {:?}", confirmations);

        // an incoming transfer with a broadcast deadline (released via the sender proxy) whose TX
        // is not confirmed is failed once past the deadline plus the confirmation margin, while
        // until the deadline its TX is broadcast again if missing (v1.0-changes-spec.md 6.4)
        if incoming
            && batch_transfer.broadcast_deadline.is_some()
            && confirmations.unwrap_or(0) == 0
        {
            if confirmation_deadline_passed(batch_transfer) {
                info!(
                    self.logger(),
                    "TX not confirmed past the broadcast deadline, failing the transfer"
                );
                return Ok(Some(self.fail_batch_transfer(txn, batch_transfer)?));
            }
            if confirmations.is_none()
                && batch_transfer
                    .broadcast_deadline
                    .is_some_and(|deadline| now().unix_timestamp() <= deadline)
            {
                let (_, transfer) = batch_transfer
                    .get_incoming_transfer(&db_data.asset_transfers, &db_data.transfers)?;
                self.rebroadcast_received_tx(&transfer);
            }
        }

        let Some(confirmations) = confirmations else {
            return Ok(None);
        };

        if confirmations < batch_transfer.min_confirmations as u64 {
            if batch_transfer.status == TransferStatus::WaitingBroadcast {
                let mut updated_batch_transfer: DbBatchTransferActMod =
                    batch_transfer.clone().into();
                updated_batch_transfer.status =
                    ActiveValue::Set(TransferStatus::WaitingConfirmations);
                return Ok(Some(
                    txn.update_batch_transfer(&mut updated_batch_transfer)?,
                ));
            }
            return Ok(None);
        }

        if incoming {
            let (asset_transfer, transfer) = batch_transfer
                .get_incoming_transfer(&db_data.asset_transfers, &db_data.transfers)?;
            let recipient_id = transfer
                .clone()
                .recipient_id
                .expect("transfer should have a recipient ID");
            debug!(self.logger(), "Recipient ID: {recipient_id}");

            if let Some(RecipientTypeFull::Witness { vout }) = transfer.recipient_type {
                if !skip_sync {
                    self.sync_wallet(
                        txn,
                        SyncOptions {
                            keychain: SyncKeychain::Colored,
                            strategy: SyncStrategy::FastSync,
                        },
                        false,
                    )?;
                }
                let outpoint = Outpoint {
                    txid: txid.clone(),
                    vout: vout.unwrap(),
                };
                let txo = txn.get_txo(&outpoint)?.expect("txo must exist");
                let mut txo: DbTxoActMod = txo.into();
                txo.pending_witness = ActiveValue::Set(false);
                txn.update_txo(txo)?;
            }

            // accept consignment
            let valid_consignment = self.load_received_valid_transfer(batch_transfer, &transfer)?;
            let mut stock = self.rgb_stock(txn)?;
            stock.accept_transfer(valid_consignment.clone(), &self.blockchain_resolver())?;
            self.delete_valid_consignment(&transfer)?;
            let asset_schema: AssetSchema = valid_consignment.schema_id().try_into()?;
            match asset_schema {
                AssetSchema::Ifa => {
                    let contract_id = valid_consignment.contract_id();
                    let contract_wrapper =
                        stock.contract_wrapper::<InflatableFungibleAsset>(contract_id)?;
                    let known_circulating_supply = contract_wrapper.total_issued_supply().into();
                    let asset_id = asset_transfer.asset_id.unwrap();
                    let db_asset = txn.get_asset(asset_id).unwrap().unwrap();
                    let db_known_circulating_supply = db_asset
                        .known_circulating_supply
                        .as_ref()
                        .unwrap()
                        .parse::<u64>()
                        .unwrap();
                    if db_known_circulating_supply < known_circulating_supply {
                        let mut updated_asset: DbAssetActMod = db_asset.into();
                        updated_asset.known_circulating_supply =
                            ActiveValue::Set(Some(known_circulating_supply.to_string()));
                        txn.update_asset(&mut updated_asset)?;
                    }
                }
                AssetSchema::Nia | AssetSchema::Uda | AssetSchema::Cfa | AssetSchema::Bfa => {}
            }
        }

        let mut updated_batch_transfer: DbBatchTransferActMod = batch_transfer.clone().into();
        updated_batch_transfer.status = ActiveValue::Set(TransferStatus::Settled);
        Ok(Some(
            txn.update_batch_transfer(&mut updated_batch_transfer)?,
        ))
    }

    fn wait_counterparty(
        &mut self,
        txn: &DbTxn,
        transfer: &DbBatchTransfer,
        db_data: &DbData,
        incoming: bool,
    ) -> Result<Option<DbBatchTransfer>, Error> {
        // a transfer from the previous proxy protocol can neither be received nor ACKed anymore,
        // and failing it right away, without waiting for the expiration, is safe: an incoming one
        // was never ACKed, so its sender never broadcasts; an outgoing one is only ever broadcast
        // by this wallet, which won't happen anymore
        if transfer.is_legacy() {
            info!(
                self.logger(),
                "Transfer from the previous proxy protocol cannot be completed, failing it"
            );
            return Ok(Some(self.fail_batch_transfer(txn, transfer)?));
        }
        if incoming {
            self.wait_consignment(txn, transfer, db_data)
        } else {
            self.wait_ack(txn, transfer, db_data)
        }
    }

    fn refresh_transfer(
        &mut self,
        txn: &DbTxn,
        transfer: &DbBatchTransfer,
        db_data: &DbData,
        filter: &[RefreshFilter],
        skip_sync: bool,
    ) -> Result<Option<DbBatchTransfer>, Error> {
        debug!(self.logger(), "Refreshing transfer: {:?}", transfer);
        let incoming = transfer.incoming;
        if !filter.is_empty() {
            let requested = RefreshFilter {
                status: RefreshTransferStatus::try_from(transfer.status).expect("pending status"),
                incoming,
            };
            if !filter.contains(&requested) {
                return Ok(None);
            }
        }
        match transfer.status {
            TransferStatus::WaitingCounterparty => {
                if self.get_hub_fail_status(transfer.idx)? {
                    return Ok(Some(self.fail_batch_transfer(txn, transfer)?));
                }
                self.wait_counterparty(txn, transfer, db_data, incoming)
            }
            TransferStatus::WaitingSafeHeight => self.wait_safe_height(txn, transfer, db_data),
            // a proxy recipient that ACKed polls the sender proxy for the TX (or expiration); an
            // out-of-band recipient instead waits for the sender to broadcast and watches the chain
            // (as WaitingConfirmations does), since it has no sender proxy to poll
            TransferStatus::WaitingBroadcast => {
                let (_, incoming_transfer) =
                    transfer.get_incoming_transfer(&db_data.asset_transfers, &db_data.transfers)?;
                if incoming_transfer.uses_out_of_band_exchange() {
                    // out-of-band: the sender broadcasts once every recipient ACKs; watch the chain
                    self.wait_confirmations(txn, transfer, db_data, incoming, skip_sync)
                } else {
                    // proxy recipient: if the TX is already on-chain (broadcast by the sender when the
                    // batch completed, or by an earlier poll) settle via the chain; otherwise poll the
                    // sender proxy for the TX (or expiration)
                    match self.wait_confirmations(txn, transfer, db_data, incoming, skip_sync)? {
                        Some(updated) => Ok(Some(updated)),
                        None => self.wait_broadcast(txn, transfer, db_data),
                    }
                }
            }
            TransferStatus::WaitingConfirmations => {
                self.wait_confirmations(txn, transfer, db_data, incoming, skip_sync)
            }
            _ => Ok(None),
        }
    }

    /// A proxy recipient that has ACKed polls the sender proxy until the signed TX is
    /// released, then decrypts and broadcasts it.
    fn wait_broadcast(
        &mut self,
        txn: &DbTxn,
        batch_transfer: &DbBatchTransfer,
        db_data: &DbData,
    ) -> Result<Option<DbBatchTransfer>, Error> {
        debug!(self.logger(), "Waiting broadcast...");

        let (_, transfer) =
            batch_transfer.get_incoming_transfer(&db_data.asset_transfers, &db_data.transfers)?;

        // a legacy transfer was ACKed on the recipient proxy, so the sender may still broadcast the
        // TX (which can be detected on-chain) until the expiration, after which the transfer is
        // failed
        if batch_transfer.is_legacy() {
            let now = now().unix_timestamp();
            if batch_transfer.is_expired(now) {
                info!(
                    self.logger(),
                    "Expired transfer from the previous proxy protocol, failing it"
                );
                return Ok(Some(self.fail_batch_transfer(txn, batch_transfer)?));
            }
            debug!(self.logger(), "Waiting for the sender to broadcast");
            return Ok(None);
        }

        // a received mint has no broadcast deadline, as it's not registered on the sender proxy
        // (see ack_consignment), and can no longer expire, its lock being finalized: it's waited
        // for until its TX is broadcast (detected by wait_confirmations, tried before this on
        // every refresh), or failed once the TX can never confirm
        if self.is_mint(batch_transfer, db_data)? {
            if self.received_mint_tx_inputs_spent_elsewhere(batch_transfer, &transfer)? {
                info!(
                    self.logger(),
                    "An input of the mint TX has been spent by another confirmed transaction, \
                     failing the transfer"
                );
                return Ok(Some(self.fail_batch_transfer(txn, batch_transfer)?));
            }
            debug!(self.logger(), "Waiting for the minter to broadcast");
            return Ok(None);
        }

        // sender proxy endpoint (where the signed TX is released); without one there is nothing
        // to ask for the TX, the sender broadcasts it and wait_confirmations detects it on-chain
        let mut sender_proxy = None;
        for (tte, ce) in txn.get_transfer_transport_endpoints_data(transfer.idx)? {
            if tte.kind == TransportEndpointKind::SenderProxy {
                sender_proxy = Some(ce.endpoint);
                break;
            }
        }
        let Some(sender_proxy) = sender_proxy else {
            debug!(
                self.logger(),
                "No sender proxy, waiting for the sender to broadcast"
            );
            return Ok(None);
        };

        let consignment_hash =
            transfer
                .consignment_hash
                .clone()
                .ok_or_else(|| Error::Internal {
                    details: s!("missing consignment hash"),
                })?;
        let recipient_seed = batch_transfer
            .operation_secret_key
            .clone()
            .unwrap_or_default();

        let transfer_id = transfer
            .proxy_transfer_id
            .clone()
            .ok_or_else(|| Error::Internal {
                details: s!("missing transfer ID"),
            })?;
        // the TX is not on-chain (wait_confirmations is tried before this on every refresh):
        // past the broadcast deadline plus the confirmation margin the transfer is failed, unless
        // the proxy still releases the TX (v1.0-changes-spec.md 6.4)
        let fail_if_past_deadline = |wallet: &mut Self| -> Result<Option<DbBatchTransfer>, Error> {
            if confirmation_deadline_passed(batch_transfer) {
                info!(
                    wallet.logger(),
                    "TX not confirmed past the broadcast deadline, failing the transfer"
                );
                return Ok(Some(wallet.fail_batch_transfer(txn, batch_transfer)?));
            }
            Ok(None)
        };
        let res = match self.sign_and_post_ack(
            &sender_proxy,
            &transfer_id,
            true,
            &consignment_hash,
            &recipient_seed,
        ) {
            Ok(r) => r,
            // the operation expired without releasing the TX, which never will be: fail the
            // transfer
            Err(Error::OperationExpired) => {
                return Ok(Some(self.fail_batch_transfer(txn, batch_transfer)?));
            }
            // the sender proxy no longer knows the operation: a TX released before can still be
            // broadcast (and detected on-chain) until the broadcast deadline. An operation never
            // registered there (e.g. mint) has no broadcast deadline: the TX is broadcast by the
            // sender and wait_confirmations (tried before this on every refresh) detects it
            Err(Error::OperationNotFound) => return fail_if_past_deadline(self),
            // no definite answer: fail the transfer once past the broadcast deadline
            Err(e) => {
                if let Some(updated) = fail_if_past_deadline(self)? {
                    return Ok(Some(updated));
                }
                return Err(e);
            }
        };

        let mut updated_batch_transfer: DbBatchTransferActMod = batch_transfer.clone().into();
        // a transfer ACKed via a proxy not returning the operation expiration yet has no broadcast
        // deadline, set it as soon as it's known
        let mut deadline_changed = false;
        if batch_transfer.broadcast_deadline.is_none()
            && let Some(deadline) = broadcast_deadline(
                res.expires_at.as_deref(),
                sender_proxy_retention_grace(&sender_proxy)?,
                batch_transfer.expiration,
            )
        {
            updated_batch_transfer.broadcast_deadline = ActiveValue::Set(Some(deadline));
            deadline_changed = true;
        }

        let released = match (res.signed_tx, res.signed_tx_hash) {
            (Some(signed_tx), Some(signed_tx_hash)) => {
                // reuse the authenticated sender key saved with the consignment, rather than
                // trusting the key returned by the sender proxy
                let meta: ReceivedConsignmentMeta = serde_json::from_str(&fs::read_to_string(
                    self.get_receive_consignment_meta_path(&transfer),
                )?)
                .map_err(InternalError::from)?;
                self.broadcast_received_tx(
                    &transfer,
                    batch_transfer
                        .txid
                        .as_deref()
                        .ok_or(InternalError::Unexpected)?,
                    &signed_tx,
                    &signed_tx_hash,
                    &meta.sender_pubkey,
                    &recipient_seed,
                    batch_transfer.broadcast_deadline.is_some() || deadline_changed,
                )?
            }
            _ => false,
        };
        if released {
            updated_batch_transfer.status = ActiveValue::Set(TransferStatus::WaitingConfirmations);
            return Ok(Some(
                txn.update_batch_transfer(&mut updated_batch_transfer)?,
            ));
        }
        // still waiting on the other recipients (or a non-compliant proxy, or one that released
        // another TX)
        if deadline_changed {
            // the status is unchanged, the deadline is checked on the next refresh
            txn.update_batch_transfer(&mut updated_batch_transfer)?;
            return Ok(None);
        }
        fail_if_past_deadline(self)
    }

    fn refresh_impl(
        &mut self,
        txn: &DbTxn,
        asset_id: Option<String>,
        filter: Vec<RefreshFilter>,
        skip_sync: bool,
    ) -> Result<RefreshResult, Error> {
        // the transfers to reusable invoices are discovered as new incoming transfers waiting for
        // the counterparty
        let discover = filter.is_empty()
            || filter.contains(&RefreshFilter {
                status: RefreshTransferStatus::WaitingCounterparty,
                incoming: true,
            });
        if discover {
            self.discover_invoice_transfers(txn, asset_id.as_deref())?;
        }
        let mut db_data = txn.get_db_data(false)?;

        if asset_id.is_some() {
            let batch_transfers_ids: Vec<i32> = db_data
                .asset_transfers
                .iter()
                .filter(|t| t.asset_id == asset_id)
                .map(|t| t.batch_transfer_idx)
                .collect();
            db_data
                .batch_transfers
                .retain(|t| batch_transfers_ids.contains(&t.idx));
        };
        db_data.batch_transfers.retain(|t| t.waiting());

        let mut refresh_result = HashMap::new();
        for transfer in &db_data.batch_transfers {
            let mut failure = None;
            let mut updated_status = None;
            // a failed refresh must not leave its partial changes behind (e.g. the colorings of a
            // consignment validated before its ACK failed), as the next one would redo them
            match txn.with_savepoint(|txn| {
                self.refresh_transfer(txn, transfer, &db_data, &filter, skip_sync)
            }) {
                Ok(Some(updated_transfer)) => updated_status = Some(updated_transfer.status),
                Err(e) => failure = Some(e),
                _ => {}
            }
            refresh_result.insert(
                transfer.idx,
                RefreshedTransfer {
                    updated_status,
                    failure,
                },
            );
        }

        Ok(refresh_result)
    }

    /// The number of allocations of an asset the inputs of an operation with the given main
    /// transition can hold: the ones a bundle can spend (see [`MAX_UTXO_ASSET_ALLOCATIONS`]), but
    /// one for a burn, as it can't return change: its inputs are first split by another transition
    /// of the bundle, whose output the burn spends, adding an entry to the input map.
    ///
    /// [`MAX_UTXO_ASSET_ALLOCATIONS`]: crate::wallet::offline::MAX_UTXO_ASSET_ALLOCATIONS
    fn max_input_allocations(main_transition: &TypeOfTransition) -> usize {
        match main_transition {
            TypeOfTransition::Burn => max_utxo_asset_allocations() - 1,
            _ => max_utxo_asset_allocations(),
        }
    }

    /// Select the UTXOs holding the assignments of the asset needed by an operation, adding them
    /// to `selected`, which tracks the ones selected for all the assets of the operation: a UTXO
    /// that would take the allocations of an asset held by them past `max_allocations` (see
    /// [`Self::max_input_allocations`]) is skipped. If skipping UTXOs leaves too few assignments,
    /// the selection is retried from the UTXOs with the most, so the fewest are selected.
    fn select_rgb_inputs(
        &self,
        asset_id: String,
        assignments_needed: &AssignmentsCollection,
        unspents: Vec<LocalUnspent>,
        selected: &mut SelectedInputs,
        max_allocations: usize,
    ) -> Result<AssetSpend, Error> {
        // the sum of the given amount of the settled allocations of the asset held by the given
        // UTXO, which the selection collects: the allocations of other assets don't count, as
        // their amounts may not fit together in a u64, while the ones of a single asset do
        let asset_sum = |unspent: &LocalUnspent, amount: fn(&Assignment) -> u64| -> u64 {
            unspent
                .rgb_allocations
                .iter()
                .filter(|a| a.asset_id.as_ref() == Some(&asset_id) && a.status.settled())
                .map(|a| amount(&a.assignment))
                .sum()
        };

        debug!(
            self.logger(),
            "Selecting inputs for asset '{}'...", asset_id
        );
        let mut mut_unspents = unspents;

        // sort unspents first by inflation rights amount, then main amount
        if assignments_needed.inflation > 0 {
            mut_unspents.sort_by_cached_key(|u| asset_sum(u, Assignment::inflation_amount));
        }
        if assignments_needed.fungible > 0 {
            mut_unspents.sort_by_cached_key(|u| asset_sum(u, Assignment::main_amount));
        }

        // the UTXOs selected for the other assets, to start over from when retrying
        let selected_before = selected.clone();
        let (mut asset_spend, skipped) = self.select_rgb_inputs_pass(
            &asset_id,
            assignments_needed,
            &mut_unspents,
            selected,
            max_allocations,
        );
        // the UTXOs selected first (e.g. the ones with the smallest amounts) may have taken the
        // place of a UTXO with enough assignments: retry from the ones with the most
        if skipped && !asset_spend.assignments_collected.enough(assignments_needed) {
            debug!(
                self.logger(),
                "Retrying input selection for asset '{}' from the largest UTXOs", asset_id
            );
            *selected = selected_before;
            mut_unspents.reverse();
            (asset_spend, _) = self.select_rgb_inputs_pass(
                &asset_id,
                assignments_needed,
                &mut_unspents,
                selected,
                max_allocations,
            );
        }
        if !asset_spend.assignments_collected.enough(assignments_needed) {
            return Err(Error::InsufficientAssignments {
                asset_id,
                available: asset_spend.assignments_collected,
            });
        }

        debug!(
            self.logger(),
            "Asset input assignments {:?}", asset_spend.assignments_collected
        );
        Ok(asset_spend)
    }

    /// A pass of `select_rgb_inputs`, selecting from `unspents` in their order, adding the UTXOs
    /// selected to `selected` and stopping once they hold the assignments needed. Also returns
    /// whether a UTXO was skipped for holding too many allocations.
    fn select_rgb_inputs_pass(
        &self,
        asset_id: &str,
        assignments_needed: &AssignmentsCollection,
        unspents: &[LocalUnspent],
        selected: &mut SelectedInputs,
        max_allocations: usize,
    ) -> (AssetSpend, bool) {
        let mut input_outpoints = Vec::new();
        let mut assignments_collected = AssignmentsCollection::default();
        let mut input_btc_amt: u64 = 0;
        let mut skipped = false;
        for unspent in unspents {
            // get spendable allocations for the required asset
            let asset_allocations: Vec<&LocalRgbAllocation> = unspent
                .rgb_allocations
                .iter()
                .filter(|a| a.asset_id.as_deref() == Some(asset_id) && a.status.settled())
                .collect();

            // skip UTXOs with no allocations
            if asset_allocations.is_empty() {
                continue;
            }

            // check if the unspent hosts any needed allocations
            let mut needed = false;
            if assignments_collected.fungible < assignments_needed.fungible
                && asset_allocations
                    .iter()
                    .any(|a| matches!(a.assignment, Assignment::Fungible(_)))
            {
                needed = true;
            }
            if !assignments_collected.non_fungible
                && assignments_needed.non_fungible
                && asset_allocations
                    .iter()
                    .any(|a| matches!(a.assignment, Assignment::NonFungible))
            {
                needed = true;
            }
            if assignments_collected.inflation < assignments_needed.inflation
                && asset_allocations
                    .iter()
                    .any(|a| matches!(a.assignment, Assignment::InflationRight(_)))
            {
                needed = true;
            }
            if !assignments_collected.link
                && assignments_needed.link
                && asset_allocations
                    .iter()
                    .any(|a| matches!(a.assignment, Assignment::LinkRight))
            {
                needed = true;
            }
            if assignments_collected.mint < assignments_needed.mint
                && asset_allocations
                    .iter()
                    .any(|a| matches!(a.assignment, Assignment::MintRight))
            {
                needed = true;
            }

            // skip UTXOs with no needed allocations
            if !needed {
                continue;
            }

            // skip UTXOs that would make the operation move more allocations of an asset than
            // a bundle can spend, or more of an asset than a transition can spend
            if !selected.select(unspent, max_allocations) {
                debug!(
                    self.logger(),
                    "Skipping UTXO {} as it adds too many allocations or too much of an asset",
                    unspent.utxo.outpoint()
                );
                skipped = true;
                continue;
            }

            // add selected allocations to collected assignments
            asset_allocations
                .iter()
                .for_each(|a| a.assignment.add_to_assignments(&mut assignments_collected));
            input_outpoints.push(unspent.utxo.outpoint());

            let utxo_btc_amt = unspent
                .utxo
                .btc_amount
                .parse::<u64>()
                .expect("DB should contain a valid BTC amount");
            input_btc_amt = input_btc_amt
                .checked_add(utxo_btc_amt)
                .expect("total input BTC value cannot exceed u64::MAX");

            // stop as soon as we have the needed assignments
            if assignments_collected.enough(assignments_needed) {
                break;
            }
        }

        (
            AssetSpend {
                input_outpoints,
                assignments_collected,
                input_btc_amt,
            },
            skipped,
        )
    }

    fn prepare_psbt(
        &mut self,
        input_outpoints: HashSet<BdkOutPoint>,
        witness_recipients: &Vec<(ScriptBuf, u64)>,
        fee_rate: FeeRate,
    ) -> Result<(Psbt, Option<BtcChange>), Error> {
        let change_addr = self
            .get_output_address(KeychainKind::External)?
            .script_pubkey();
        let mut builder = self.bdk_wallet_mut().build_tx();
        builder
            .add_data(&[0; 32])
            .add_utxos(&input_outpoints.into_iter().collect::<Vec<_>>())
            .map_err(InternalError::from)?
            .manually_selected_only()
            .fee_rate(fee_rate)
            .ordering(bdk_wallet::tx_builder::TxOrdering::Untouched);
        for (script_buf, amount_sat) in witness_recipients {
            builder.add_recipient(script_buf.clone(), BdkAmount::from_sat(*amount_sat));
        }
        builder.drain_to(change_addr);

        let mut psbt = builder.finish().map_err(|e| match e {
            bdk_wallet::error::CreateTxError::CoinSelection(InsufficientFunds {
                needed,
                available,
            }) => Error::InsufficientBitcoins {
                needed: needed.to_sat(),
                available: available.to_sat(),
            },
            bdk_wallet::error::CreateTxError::OutputBelowDustLimit(_) => {
                Error::OutputBelowDustLimit
            }
            _ => Error::Internal {
                details: e.to_string(),
            },
        })?;
        self.add_non_witness_utxos(&mut psbt);

        // with the outputs left in the order they were added, the change (if not dropped as dust)
        // is the last one, after the OP_RETURN one and the witness recipients: it's found by
        // position, as a recipient can pay the same script (e.g. sending to oneself on a reused
        // address)
        let change_vout = witness_recipients.len() + 1;
        let btc_change = psbt.unsigned_tx.output.get(change_vout).map(|o| BtcChange {
            vout: change_vout as u32,
            amount: o.value.to_sat(),
        });

        Ok((psbt, btc_change))
    }

    fn try_prepare_psbt(
        &mut self,
        input_unspents: &[LocalUnspent],
        all_inputs: &mut HashSet<BdkOutPoint>,
        witness_recipients: &Vec<(ScriptBuf, u64)>,
        fee_rate: FeeRate,
    ) -> Result<(Psbt, Option<BtcChange>), Error> {
        Ok(loop {
            break match self.prepare_psbt(all_inputs.clone(), witness_recipients, fee_rate) {
                Ok(res) => res,
                Err(Error::InsufficientBitcoins { .. }) => {
                    let used_txos: Vec<Outpoint> =
                        all_inputs.clone().into_iter().map(|o| o.into()).collect();
                    let mut free_utxos = self.get_available_allocations(
                        input_unspents,
                        used_txos.as_slice(),
                        Some(0),
                    )?;
                    // sort UTXOs by BTC amount
                    if !free_utxos.is_empty() {
                        // pre-parse BTC amounts to make sure no one will fail
                        for u in &free_utxos {
                            u.utxo
                                .btc_amount
                                .parse::<u64>()
                                .map_err(|e| Error::Internal {
                                    details: e.to_string(),
                                })?;
                        }
                        free_utxos.sort_by_key(|u| {
                            u.utxo
                                .btc_amount
                                .parse::<u64>()
                                .expect("DB should contain a valid BTC amount")
                        });
                    }
                    if let Some(a) = free_utxos.pop() {
                        all_inputs.insert(a.utxo.into());
                        continue;
                    }
                    return Err(Error::InsufficientAllocationSlots);
                }
                Err(e) => return Err(e),
            };
        })
    }

    fn get_beneficiary_seal(
        &self,
        local_recipient_data: &LocalRecipientData,
    ) -> BuilderSeal<GraphSeal> {
        match local_recipient_data {
            LocalRecipientData::Blind(secret_seal) => BuilderSeal::Concealed(*secret_seal),
            LocalRecipientData::Witness(witness_data) => {
                let graph_seal = if let Some(blinding) = witness_data.blinding {
                    GraphSeal::with_blinded_vout(witness_data.vout, blinding)
                } else {
                    GraphSeal::new_random_vout(witness_data.vout)
                };
                BuilderSeal::Revealed(graph_seal)
            }
        }
    }

    /// The pre-existing UTXOs that can receive the RGB change of an operation spending the UTXOs
    /// at `input_outpoints`, in order of preference, as [`Self::get_utxo`] picks them: empty ones
    /// first, then the ones due to receive allocations (keeping the others spendable), each by
    /// fewest slots taken. The inputs and the UTXOs spent by pending operations are excluded.
    fn get_change_utxos(
        &self,
        txn: &DbTxn,
        input_outpoints: &[Outpoint],
        unspents: &[LocalUnspent],
    ) -> Result<Vec<LocalUnspent>, Error> {
        let mut exclude_utxos = input_outpoints.to_vec();
        exclude_utxos.extend(self.get_reserved_colored_outpoints(txn)?);
        let mut utxos = self.get_available_allocations(unspents, &exclude_utxos, Some(u32::MAX))?;
        utxos.sort_by_key(|u| {
            let rank = if u.rgb_allocations.is_empty() {
                0
            } else if u.rgb_allocations.iter().any(|a| a.future()) {
                1
            } else {
                2
            };
            (rank, u.rgb_allocations.len() + u.pending_blinded as usize)
        });
        Ok(utxos)
    }

    /// Take the slot for an allocation of the asset with ID `asset_id` moved to the RGB change, of
    /// the given amount and whether it's a mint right, on a destination that can receive it (see
    /// [`ChangeSlots`]), returning it with the seal for it. As a UTXO holds at most one mint right
    /// of an asset, the UTXOs with an unpaid invoice requesting one count as holding it.
    fn take_change_seal(
        &self,
        txn: &DbTxn,
        change_slots: &mut ChangeSlots,
        btc_change: &Option<BtcChange>,
        asset_id: &str,
        amount: u128,
        mint_right: bool,
    ) -> Result<(ChangeDestination, BlindSeal<TxPtr>), Error> {
        if mint_right && !change_slots.knows_mint_right_invoices(asset_id) {
            change_slots
                .add_mint_right_invoices(asset_id, &txn.get_mint_right_invoice_utxos(asset_id)?);
        }
        let (destination, outpoint) = change_slots
            .take(asset_id, amount, mint_right)
            .ok_or(Error::InsufficientAllocationSlots)?;
        debug!(
            self.logger(),
            "Change destination for an allocation of asset '{asset_id}': {destination:?}"
        );
        let seal = match outpoint {
            Some(outpoint) => GraphSeal::from(self.get_blind_seal(outpoint).transmutate()),
            None => GraphSeal::new_random_vout(
                btc_change.as_ref().ok_or(InternalError::Unexpected)?.vout,
            ),
        };
        Ok((destination, seal))
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_rgb_psbt(
        &self,
        txn: &DbTxn,
        psbt: &mut Psbt,
        transfer_info_map: &mut BTreeMap<String, InfoAssetTransfer>,
        donation: bool,
        unspents: Vec<LocalUnspent>,
        stock: &mut RgbStock<'_>,
        min_confirmations: u8,
        expiration_timestamp: Option<i64>,
        btc_change: Option<BtcChange>,
        sender_transport_endpoint: Option<String>,
        operation_secret_key: Option<Vec<u8>>,
        rejected: &mut HashSet<Opout>,
        reject_lists: &mut HashMap<RejectListSource, RejectList>,
    ) -> Result<PrepareRgbPsbtResult, Error> {
        let prev_outputs = psbt
            .unsigned_tx
            .input
            .iter()
            .map(|txin| txin.previous_output)
            .collect::<HashSet<OutPoint>>();

        let input_outpoints: Vec<Outpoint> =
            prev_outputs.iter().map(|o| Outpoint::from(*o)).collect();

        // the RGB change goes to the BTC change output, if any, then to pre-existing UTXOs, as many
        // as needed to keep each within the allocations allowed per UTXO, counting the slots
        // reserved by their unpaid invoices, which would otherwise be refused once paid, and the
        // allocations of an asset a bundle can spend
        let change_utxos = self.get_change_utxos(txn, &input_outpoints, &unspents)?;
        let mut change_slots = ChangeSlots::new(
            btc_change.is_some(),
            &change_utxos,
            self.max_allocations_per_utxo() as usize,
            max_utxo_asset_allocations(),
        );

        let mut asset_beneficiaries = bmap![];
        let mut extra_state = HashMap::<ContractId, Vec<(OutPoint, Opout, AllocatedState)>>::new();
        let mut input_opouts: HashMap<ContractId, HashMap<Opout, AllocatedState>> = HashMap::new();
        let mut opid = None;
        for (asset_id, transfer_info) in transfer_info_map.iter_mut() {
            let asset_utxos = transfer_info.asset_spend.input_outpoints.iter().cloned();
            let mut all_opout_state_vec = Vec::new();
            for (explicit_seal, opout_state_map) in stock.contract_assignments_for(
                transfer_info.asset_info.contract_id,
                asset_utxos.clone(),
            )? {
                all_opout_state_vec.extend(
                    opout_state_map
                        .into_iter()
                        .map(|(o, s)| (explicit_seal.to_outpoint(), o, s)),
                );
            }

            // sort by state globally (smaller to bigger)
            // (non-amount states first)
            all_opout_state_vec.sort_by_key(|(_, _, state)| state_amount(state));

            let mut inputs_added = AssignmentsCollection::default();
            let mut uda_state = None;
            let mut asset_transition_builder = stock.transition_builder(
                transfer_info.asset_info.contract_id,
                transfer_info.main_transition.transition_type().type_name(),
            )?;
            // the main transition only takes some assignment types as inputs and assignments:
            // the others are moved by a transition of their default type in the same bundle
            let schema = stock.contract_schema(transfer_info.asset_info.contract_id)?;
            let main_schema = &schema
                .transitions
                .get(&asset_transition_builder.transition_type())
                .expect("main transition missing from the schema")
                .transition_schema;
            let main_input_types: HashSet<AssignmentType> =
                main_schema.inputs.keys().copied().collect();
            let main_assignment_types: HashSet<AssignmentType> =
                main_schema.assignments.keys().copied().collect();
            let mut main_inputs = vec![];
            // whether the main transition assigns or records any state
            let mut main_used = false;
            let mut side_transfers: BTreeMap<AssignmentType, SideTransfer> = BTreeMap::new();
            // on a retry the assignments needed are increased by the rejected ones, so that the
            // selection looks past them, but mint rights can't be partially spent: adding more
            // than the operation needs would be useless and, for a mint (whose schema allows a
            // single mint right input), invalid. Any further one selected is moved as
            // extra state instead
            let inputs_needed = AssignmentsCollection {
                mint: transfer_info.original_assignments_needed.mint,
                ..transfer_info.assignments_needed.clone()
            };
            for (outpoint, opout, state) in all_opout_state_vec {
                let mut should_add_as_input = !rejected.contains(&opout);
                if should_add_as_input {
                    should_add_as_input =
                        inputs_added.opout_contributes(&opout, &state, &inputs_needed);
                }
                if !should_add_as_input {
                    extra_state
                        .entry(transfer_info.asset_info.contract_id)
                        .or_default()
                        .push((outpoint, opout, state.clone()));
                    continue;
                }

                inputs_added.add_opout_state(&opout, &state);
                transfer_info
                    .assignments_spent
                    .entry(outpoint)
                    .or_default()
                    .push(Assignment::from_opout_and_state(opout, &state));
                // there can be only a single state when contract is UDA
                uda_state = Some(state.clone());
                if main_input_types.contains(&opout.ty) {
                    main_inputs.push((opout, state.clone()));
                } else {
                    side_transfers
                        .entry(opout.ty)
                        .or_default()
                        .inputs
                        .push((opout, state.clone()));
                }
                input_opouts
                    .entry(transfer_info.asset_info.contract_id)
                    .or_default()
                    .insert(opout, state);
            }
            // the inputs left after excluding the rejected ones may not cover what the operation
            // needs, as for a rejected link right: selecting inputs again would select it again,
            // as it's the only one
            if !inputs_added.enough(&transfer_info.original_assignments_needed) {
                return Err(Error::InsufficientAssignments {
                    asset_id: asset_id.clone(),
                    available: inputs_added,
                });
            }

            let mut beneficiaries = vec![];
            for recipient in &transfer_info.recipients {
                let seal;
                match &recipient.assignment {
                    Assignment::Fungible(amt) => {
                        if *amt == 0 {
                            continue;
                        }
                        seal = self.get_beneficiary_seal(&recipient.local_recipient_data);
                        asset_transition_builder = add_or_side_output(
                            asset_transition_builder,
                            &main_assignment_types,
                            &mut main_used,
                            &mut side_transfers,
                            OS_ASSET,
                            seal,
                            Amount::from(*amt).into(),
                        )?;
                    }
                    Assignment::NonFungible => {
                        if let AllocatedState::Data(state) = uda_state.clone().unwrap() {
                            seal = self.get_beneficiary_seal(&recipient.local_recipient_data);
                            main_used = true;
                            asset_transition_builder = asset_transition_builder
                                .add_data(RGB_STATE_ASSET_OWNER, seal, Allocation::from(state))
                                .map_err(Error::from)?;
                        } else {
                            continue;
                        }
                    }
                    Assignment::InflationRight(amt) => {
                        if *amt == 0 {
                            continue;
                        }
                        seal = self.get_beneficiary_seal(&recipient.local_recipient_data);
                        asset_transition_builder = add_or_side_output(
                            asset_transition_builder,
                            &main_assignment_types,
                            &mut main_used,
                            &mut side_transfers,
                            OS_INFLATION,
                            seal,
                            Amount::from(*amt).into(),
                        )?;
                    }
                    Assignment::LinkRight => {
                        seal = self.get_beneficiary_seal(&recipient.local_recipient_data);
                        asset_transition_builder = add_or_side_output(
                            asset_transition_builder,
                            &main_assignment_types,
                            &mut main_used,
                            &mut side_transfers,
                            OS_LINK,
                            seal,
                            AllocatedState::Void,
                        )?;
                    }
                    Assignment::MintRight => {
                        seal = self.get_beneficiary_seal(&recipient.local_recipient_data);
                        asset_transition_builder = add_or_side_output(
                            asset_transition_builder,
                            &main_assignment_types,
                            &mut main_used,
                            &mut side_transfers,
                            OS_MINT,
                            seal,
                            AllocatedState::Void,
                        )?;
                    }
                    _ => unreachable!(),
                };

                beneficiaries.push((seal, recipient.recipient_id.clone()));
            }

            let change = inputs_added.change(&transfer_info.original_assignments_needed);

            if change != AssignmentsCollection::default() {
                transfer_info.change = change.clone();
                let mut change_outputs = vec![];
                if change.fungible > 0 {
                    change_outputs.push((
                        OS_ASSET,
                        Amount::from(change.fungible).into(),
                        Assignment::Fungible(change.fungible),
                    ));
                }
                if change.inflation > 0 {
                    change_outputs.push((
                        OS_INFLATION,
                        Amount::from(change.inflation).into(),
                        Assignment::InflationRight(change.inflation),
                    ));
                }
                for _ in 0..change.mint {
                    change_outputs.push((OS_MINT, AllocatedState::Void, Assignment::MintRight));
                }
                for (ty, state, assignment) in change_outputs {
                    // each allocation of the change takes its own slot
                    let (destination, seal) = self.take_change_seal(
                        txn,
                        &mut change_slots,
                        &btc_change,
                        asset_id,
                        u128::from(assignment.main_amount()),
                        ty == OS_MINT,
                    )?;
                    transfer_info
                        .change_destinations
                        .push((assignment, destination));
                    // a main transition that takes this type as input but can't assign it (e.g.
                    // a burn) can't return change. Its inputs are first split by a transition in
                    // the same bundle, which assigns the change to the change seal and what the
                    // main transition needs to a seal on an outpoint this TX spends. The main
                    // transition then spends that output
                    if !main_assignment_types.contains(&ty) && main_input_types.contains(&ty) {
                        let side = side_transfers.entry(ty).or_default();
                        if side.split.is_none() {
                            let (split_inputs, rest): (Vec<_>, Vec<_>) =
                                main_inputs.into_iter().partition(|(o, _)| o.ty == ty);
                            main_inputs = rest;
                            // the split inputs hold the change and what the main transition needs
                            let inputs_amount: u64 =
                                split_inputs.iter().map(|(_, s)| state_amount(s)).sum();
                            let needed = inputs_amount
                                .checked_sub(state_amount(&state))
                                .ok_or(InternalError::Unexpected)?;
                            side.inputs.extend(split_inputs);
                            let split_seal =
                                GraphSeal::rand_from(psbt.unsigned_tx.input[0].previous_output);
                            side.split = Some((split_seal, needed));
                            side.outputs.push((
                                BuilderSeal::Revealed(split_seal),
                                Amount::from(needed).into(),
                            ));
                        }
                    }
                    asset_transition_builder = add_or_side_output(
                        asset_transition_builder,
                        &main_assignment_types,
                        &mut main_used,
                        &mut side_transfers,
                        ty,
                        BuilderSeal::Revealed(seal),
                        state,
                    )?;
                }
            };

            // the transitions moving the assignment types the main transition doesn't, before
            // the main one, which may spend the output of a split
            for (ty, side) in side_transfers {
                let transition_type = schema.default_transition_for_assignment(&ty);
                let side_schema = &schema
                    .transitions
                    .get(&transition_type)
                    .expect("default transition missing from the schema")
                    .transition_schema;
                // a transition taking a single input of the type (e.g. propagating a mint right)
                // is needed for each input, each assigning at least one output
                let max_inputs = side_schema
                    .inputs
                    .get(&ty)
                    .map(|o| o.max_value() as usize)
                    .unwrap_or(usize::MAX);
                let chunks = side.inputs.len().div_ceil(max_inputs).max(1);
                if side.outputs.len() < chunks {
                    return Err(Error::Internal {
                        details: format!("not enough outputs to move assignments of type {ty}"),
                    });
                }
                // getting a builder from the stock loads the contract schema rules: get one and
                // clone it for each chunk
                let builder = stock.transition_builder_raw(
                    transfer_info.asset_info.contract_id,
                    transition_type,
                )?;
                let mut inputs = side.inputs.into_iter();
                let mut outputs = side.outputs.into_iter();
                for chunk in 0..chunks {
                    let mut side_builder = builder.clone();
                    for (opout, state) in inputs.by_ref().take(max_inputs) {
                        side_builder = side_builder.add_input(opout, state)?;
                    }
                    let take = if chunk + 1 == chunks { usize::MAX } else { 1 };
                    for (seal, state) in outputs.by_ref().take(take) {
                        side_builder = side_builder.add_owned_state_raw(ty, seal, state)?;
                    }
                    let side_transition = side_builder.complete_transition()?;
                    if let Some((split_seal, needed)) = side.split
                        && let Some(no) = side_transition.assignments.get(&ty).and_then(|a| {
                            a.as_fungible()
                                .iter()
                                .position(|a| a.revealed_seal() == Some(split_seal))
                        })
                    {
                        main_inputs.push((
                            Opout::new(side_transition.id(), ty, no as u16),
                            Amount::from(needed).into(),
                        ));
                    }
                    psbt.push_rgb_transition(side_transition)
                        .map_err(InternalError::from)?;
                }
            }
            for (opout, state) in main_inputs {
                asset_transition_builder = asset_transition_builder.add_input(opout, state)?;
            }

            // add necessary globals/metadata to transition
            match transfer_info.main_transition {
                MainTransition::Inflate => {
                    let inflation = transfer_info.original_assignments_needed.inflation;
                    main_used = true;
                    asset_transition_builder = asset_transition_builder
                        .add_global_state(RGB_GLOBAL_ISSUED_SUPPLY, Amount::from(inflation))
                        .unwrap()
                        .add_metadata(
                            RGB_METADATA_ALLOWED_INFLATION,
                            Amount::from(change.inflation),
                        )
                        .unwrap();
                }
                MainTransition::Burn { burn_reason } => {
                    let burn = transfer_info.original_assignments_needed.fungible;
                    main_used = true;
                    asset_transition_builder = asset_transition_builder
                        .add_global_state(RGB_GLOBAL_BURNED_ASSET, Amount::from(burn))
                        .unwrap();
                    if let Some(burn_reason) = burn_reason {
                        asset_transition_builder = asset_transition_builder
                            .add_global_state(RGB_GLOBAL_BURN_REASON, burn_reason)?;
                    }
                }
                MainTransition::Link { linked_to_contract } => {
                    main_used = true;
                    asset_transition_builder = asset_transition_builder
                        .add_global_state(RGB_GLOBAL_LINKED_TO_CONTRACT, linked_to_contract)?;
                }
                MainTransition::Mint { before_block } => {
                    #[allow(unused_mut)]
                    let mut amount_to_mint = transfer_info
                        .recipients
                        .iter()
                        .map(|r| r.assignment.main_amount())
                        .sum::<u64>();
                    #[cfg(test)]
                    if let Some(kept) = mock_mint_kept_amount() {
                        asset_transition_builder = asset_transition_builder.add_owned_state_raw(
                            OS_ASSET,
                            BuilderSeal::Revealed(GraphSeal::new_random_vout(0)),
                            Amount::from(kept).into(),
                        )?;
                        amount_to_mint += kept;
                    }
                    asset_transition_builder = asset_transition_builder
                        .add_global_state(RGB_GLOBAL_ISSUED_SUPPLY, Amount::from(amount_to_mint))?
                        .add_metadata(RGB_METADATA_BEFORE_BLOCK, BlockNumber::from(before_block))?;
                }
                MainTransition::Transfer => {}
            }

            // a transition must spend something: the main transition is left out when it spends
            // nothing and does nothing (e.g. a transfer of rights only, which side transitions
            // move), while one assigning or recording state without spending anything would
            // create it from nothing
            if asset_transition_builder.has_inputs() {
                let transition = asset_transition_builder.complete_transition()?;
                #[cfg(test)]
                let transition = mock_spam_recipient_assignments(transition);
                #[cfg(test)]
                mock_spam_hidden_spends(psbt, &transition);
                if matches!(transfer_info.main_transition, MainTransition::Mint { .. }) {
                    opid = Some(transition.id().to_string());
                }
                psbt.push_rgb_transition(transition)
                    .map_err(InternalError::from)?;
            } else if main_used {
                return Err(Error::Internal {
                    details: s!("main transition assigning or recording state without inputs"),
                });
            }
            asset_beneficiaries.insert(asset_id.clone(), beneficiaries);
        }

        for (id, state) in stock.assignments_by_contract(prev_outputs.clone())? {
            // the allocations of an asset of the batch on the inputs selected for it are moved by
            // its transitions, the ones on the inputs selected for another asset are moved by
            // extra transitions instead, which its consignment doesn't carry, so that the
            // recipients don't learn about them and their history
            let asset_utxos = transfer_info_map
                .get(&id.to_string())
                .map(|t| &t.asset_spend.input_outpoints);
            for (explicit_seal, opout_state_map) in state {
                if asset_utxos.is_some_and(|u| u.contains(&explicit_seal.to_outpoint().into())) {
                    continue;
                }
                extra_state.entry(id).or_default().extend(
                    opout_state_map
                        .into_iter()
                        .map(|(o, s)| (explicit_seal.to_outpoint(), o, s)),
                );
            }
        }

        let mut extra_allocations = ExtraAllocations::new();
        // a UTXO may hold many allocations, each moved by its own transition: push them all at
        // once, as pushing them one by one rewrites the consumers of the contract every time
        let mut extra_transitions = vec![];
        for (cid, opout_state_map) in extra_state {
            let schema = stock.contract_schema(cid)?;
            // getting a builder from the stock loads the contract schema rules: get one per
            // transition type and clone it for each allocation
            let mut builders: HashMap<TransitionType, TransitionBuilder> = HashMap::new();
            for (outpoint, opout, state) in opout_state_map {
                let transition_type = schema.default_transition_for_assignment(&opout.ty);
                let mut extra_builder = match builders.entry(transition_type) {
                    Entry::Occupied(entry) => entry.get().clone(),
                    Entry::Vacant(entry) => entry
                        .insert(stock.transition_builder_raw(cid, transition_type)?)
                        .clone(),
                };
                let assignment = Assignment::from_opout_and_state(opout, &state);
                // a UTXO holds at most one mint right of an asset
                let (destination, seal) = self.take_change_seal(
                    txn,
                    &mut change_slots,
                    &btc_change,
                    &cid.to_string(),
                    u128::from(assignment.main_amount()),
                    opout.ty == OS_MINT,
                )?;
                extra_builder = extra_builder
                    .add_input(opout, state.clone())?
                    .add_owned_state_raw(opout.ty, seal, state)?;
                let extra_transition = extra_builder.complete_transition()?;
                extra_allocations
                    .entry(cid.to_string())
                    .or_default()
                    .entry(outpoint)
                    .or_default()
                    .push((assignment, destination));
                extra_transitions.push(extra_transition);
            }
        }
        psbt.push_rgb_transitions(extra_transitions)
            .map_err(InternalError::from)?;

        let opreturn_index = psbt
            .unsigned_tx
            .output
            .iter()
            .enumerate()
            .find(|(_, o)| o.script_pubkey.is_op_return())
            .expect("psbt should have an op_return output")
            .0;
        let opreturn_output = psbt.outputs.get_mut(opreturn_index).unwrap();
        opreturn_output.set_opret_host();
        let entropy = rand::rng().random_range(0..u64::MAX);

        opreturn_output
            .set_mpc_entropy(entropy)
            .map_err(InternalError::from)?;

        psbt.set_rgb_close_method(CloseMethod::OpretFirst);
        let fascia = psbt.rgb_commit().map_err(InternalError::from)?;
        strip_rgb_data(psbt);
        check_psbt_parsable(psbt)?;

        let witness_txid = psbt.get_txid();
        for (asset_id, transfer_info) in transfer_info_map.iter_mut() {
            let beneficiaries = asset_beneficiaries[asset_id].clone();
            let (beneficiaries_witness, beneficiaries_blinded) = beneficiaries.iter().fold(
                (Vec::new(), Vec::new()),
                |(mut witness, mut blinded), (builder_seal, _)| {
                    match builder_seal {
                        BuilderSeal::Revealed(seal) => {
                            let explicit_seal = ExplicitSeal::with(witness_txid, seal.vout);
                            witness.push(explicit_seal);
                        }
                        BuilderSeal::Concealed(secret_seal) => {
                            blinded.push(*secret_seal);
                        }
                    }
                    (witness, blinded)
                },
            );
            transfer_info.beneficiaries_blinded = beneficiaries_blinded;
            transfer_info.beneficiaries_witness = beneficiaries_witness;

            // every operation is checked, so that none spends a rejected allocation: a recipient
            // would refuse it, and an operation with no recipient (an inflation or a burn) would
            // carry rejected history
            let reject_list_source = genesis_reject_list_source_validated(
                transfer_info.asset_info.schema,
                &stock.genesis(transfer_info.asset_info.contract_id)?,
            )?;
            let should_build_dag = reject_list_source.is_some();

            #[cfg(test)]
            let should_build_dag = if skip_build_dag() {
                false
            } else {
                should_build_dag
            };

            if should_build_dag {
                let (_, ops_dag, _) = stock.transfer_from_fascia_with_dag(
                    transfer_info.asset_info.contract_id,
                    transfer_info.beneficiaries_witness.clone(),
                    transfer_info.beneficiaries_blinded.clone(),
                    transfer_info.requested_opids(&fascia),
                    &fascia,
                )?;

                // a list is fetched once per operation, so that its retries don't download it
                // again and all decide on the same version of it
                let source = reject_list_source.unwrap();
                if !reject_lists.contains_key(&source) {
                    let reject_list = self.reject_list(&source)?;
                    reject_lists.insert(source.clone(), reject_list);
                }
                let reject_list = &reject_lists[&source];
                let asset_opouts = input_opouts
                    .get(&transfer_info.asset_info.contract_id)
                    .unwrap();
                let asset_input_opouts = asset_opouts.keys().cloned().collect();
                let to_reject = rejected_opouts(&ops_dag, reject_list, &asset_input_opouts)?;
                if !to_reject.is_empty() {
                    // increasing the need by rejected amounts is only safe if the remaining
                    // holdings can cover the original need; count all spendable allocations,
                    // including ones not yet selected, excluding this and earlier rejections
                    let input_unspents = self.get_input_unspents(&unspents)?;
                    let outpoints = input_unspents
                        .iter()
                        .filter(|u| {
                            u.rgb_allocations.iter().any(|a| {
                                a.asset_id.as_ref() == Some(asset_id) && a.status.settled()
                            })
                        })
                        .map(|u| OutPoint::from(u.utxo.clone()));
                    let mut available = AssignmentsCollection::default();
                    // a seal referring to the witness transaction resolves at every non-archived
                    // witness of its bundle, so distinct UTXOs can expose the same opout
                    let mut seen = HashSet::new();
                    for (_, states) in stock
                        .contract_assignments_for(transfer_info.asset_info.contract_id, outpoints)?
                    {
                        for (opout, state) in states {
                            if !rejected.contains(&opout)
                                && !to_reject.contains(&opout)
                                && seen.insert(opout)
                            {
                                available.add_opout_state(&opout, &state);
                            }
                        }
                    }
                    if !available.enough(&transfer_info.original_assignments_needed) {
                        return Err(Error::InsufficientAssignments {
                            asset_id: asset_id.clone(),
                            available,
                        });
                    }
                    warn!(
                        self.logger(),
                        "Found {} rejected input opout(s), retrying transfer",
                        to_reject.len()
                    );
                    // update assignments_needed to account for rejected amounts
                    for rejected_opout in &to_reject {
                        if let Some(state) = asset_opouts.get(rejected_opout) {
                            transfer_info
                                .assignments_needed
                                .add_opout_state(rejected_opout, state);
                        }
                        rejected.insert(*rejected_opout);
                    }
                    return Ok(PrepareRgbPsbtResult::Retry);
                }
            }
        }

        let created_at = now().unix_timestamp();

        // what, with the fascia, is needed to end the operation
        let info_batch_transfer = InfoBatchTransfer {
            btc_change,
            extra_allocations,
            donation,
            min_confirmations,
            expiration_timestamp,
            created_at,
            entropy,
            transfers: transfer_info_map.clone(),
            sender_transport_endpoint,
            operation_secret_key,
        };

        Ok(PrepareRgbPsbtResult::Success(Box::new(
            BeginOperationData {
                psbt: psbt.clone(),
                fascia,
                info_batch_transfer,
                batch_transfer_idx: None,
                opid,
            },
        )))
    }

    /// Post the consignment and media of an asset transfer to each recipient's proxy.
    ///
    /// `maybe_delivered` is set once a consignment may have been stored by a recipient proxy
    /// (see [`post_consignment_with_pow`](Self::post_consignment_with_pow)).
    #[allow(clippy::too_many_arguments)]
    fn post_transfer_data(
        &self,
        recipients: &mut Vec<LocalRecipient>,
        asset_transfer_dir: PathBuf,
        medias: HashSet<Media>,
        sender_sk: &ed25519_dalek::SigningKey,
        sender_pubkey_hex: &str,
        sender_transport_endpoint: Option<&str>,
        consignment_hash: &str,
        batch: bool,
        maybe_delivered: &mut bool,
    ) -> Result<(), Error> {
        let consignment_path = self.get_send_consignment_path_impl(&asset_transfer_dir);
        // media are identified per transfer by media_id, signing and encryption are deterministic,
        // so the same digest yields idempotent media.post calls within a transfer.
        let media_count = medias
            .iter()
            .map(|m| m.get_digest())
            .collect::<HashSet<_>>()
            .len();
        for recipient in recipients {
            let recipient_id = &recipient.recipient_id;
            if recipient.transport_endpoints.is_empty() {
                debug!(
                    self.logger(),
                    "No transport endpoints (out-of-band exchange), skipping post for recipient ID: {recipient_id}"
                );
                continue;
            }
            let sender_transport_endpoint =
                sender_transport_endpoint.ok_or_else(|| Error::Internal {
                    details: s!("missing sender transport endpoint"),
                })?;
            let recipient_vk = verifying_key_from_bytes(&recipient.public_key)?;
            let derived = derive_shared(sender_sk, &recipient_vk)?;
            let encrypt = recipient.encryption != Encryption::Unsupported;
            let (invoice_id, transfer_id) = recipient.proxy_ids(sender_pubkey_hex);

            // the (optionally encrypted) consignment, signed along with the hash of the uploaded
            // bytes, is the same for every transport endpoint
            let enc_tmp = if encrypt {
                Some(encrypt_to_tempfile(
                    &consignment_path,
                    &derived.sym_key,
                    consignment_hash,
                )?)
            } else {
                None
            };
            let post_path: &Path = match &enc_tmp {
                Some(tmp) => tmp.path(),
                None => consignment_path.as_path(),
            };
            let blob_hash = hash_file(post_path)?;
            let consignment_data = PostConsignmentData {
                invoice_id,
                transfer_id: transfer_id.clone(),
                sender_transport_endpoint: sender_transport_endpoint.to_string(),
                sender_pk: sender_pubkey_hex.to_string(),
                consignment_hash: consignment_hash.to_string(),
                batch,
                signature: hex::encode(sign_ed25519(
                    sender_sk,
                    &sha256_digest(
                        post_consignment_message(&transfer_id, consignment_hash, &blob_hash)
                            .as_bytes(),
                    ),
                )),
            };

            let mut found_valid = false;
            // the error of the last endpoint that refused to create the transfer, if any
            let mut refusal = None;
            for transport_endpoint in recipient.transport_endpoints.iter_mut() {
                if transport_endpoint.transport_type != TransportType::JsonRpc
                    || !transport_endpoint.usable
                {
                    debug!(
                        self.logger(),
                        "Skipping transport endpoint {:?}", transport_endpoint
                    );
                    continue;
                }
                let proxy_url = transport_endpoint.endpoint.clone();
                debug!(
                    self.logger(),
                    "Posting consignment for recipient ID: {recipient_id}"
                );
                let proxy_client = ProxyClient::new(&proxy_url)?;

                // skip a proxy that would refuse some of the media after the consignment is posted,
                // or that doesn't tell how many it accepts (unreachable or invalid max_media)
                if media_count > 0 {
                    let max_media = proxy_client
                        .get_info()
                        .ok()
                        .and_then(|res| res.result)
                        .as_ref()
                        .and_then(proxy_max_media);
                    let Some(max_media) = max_media else {
                        debug!(self.logger(), "Proxy {proxy_url} doesn't report max media");
                        continue;
                    };
                    if media_count > max_media {
                        debug!(
                            self.logger(),
                            "Proxy {proxy_url} accepts {max_media} media, {media_count} needed"
                        );
                        refusal = Some(Error::ProxyTooManyMedia);
                        continue;
                    }
                }

                match self.post_consignment_with_pow(
                    &proxy_client,
                    &consignment_data,
                    post_path,
                    maybe_delivered,
                )? {
                    Ok(()) => {}
                    // the transfer cannot be created on this transport endpoint
                    Err(
                        e @ (Error::InvoiceNotReserved
                        | Error::InvoiceExpired
                        | Error::InvoiceQuotaExceeded
                        | Error::TransferIDDeleted
                        | Error::ProxyDraining),
                    ) => {
                        refusal = Some(e);
                        continue;
                    }
                    Err(e @ Error::ProxyCannotChange { .. }) => return Err(e),
                    Err(_) => continue,
                }

                // post the (optionally encrypted) media attachment(s)
                for media in &medias {
                    let digest = media.get_digest();
                    let media_id = derived.media_id(&digest);
                    let media_tmp = if encrypt {
                        Some(encrypt_to_tempfile(
                            Path::new(&media.file_path),
                            &derived.sym_key,
                            &digest,
                        )?)
                    } else {
                        None
                    };
                    let media_post_path: &Path = match &media_tmp {
                        Some(tmp) => tmp.path(),
                        None => Path::new(&media.file_path),
                    };
                    let media_blob_hash = hash_file(media_post_path)?;
                    let media_signature = hex::encode(sign_ed25519(
                        sender_sk,
                        &sha256_digest(
                            post_media_message(&transfer_id, &media_id, &media_blob_hash)
                                .as_bytes(),
                        ),
                    ));
                    let media_res = proxy_client.post_media(
                        &transfer_id,
                        &media_id,
                        media_post_path,
                        &media_signature,
                    )?;
                    debug!(self.logger(), "Attachment POST response: {:?}", media_res);
                    if let Some(err) = media_res.error {
                        return Err(map_proxy_error(err));
                    }
                }

                transport_endpoint.used = true;
                found_valid = true;
                break;
            }
            if !found_valid {
                return Err(refusal.unwrap_or(Error::NoValidTransportEndpoint));
            }
        }

        Ok(())
    }

    /// Post a consignment, computing the proof of work the recipient proxy requires: a proxy under
    /// attack can raise the difficulty at any time, in which case it reports the current one and
    /// the post is retried with a new proof of work, a limited number of times.
    ///
    /// The outer result is for errors that should stop the operation, the inner one for errors
    /// specific to the proxy, which allow trying another transport endpoint.
    ///
    /// `maybe_delivered` is set if the proxy may have stored the consignment, i.e. it may have
    /// received the post, whatever it answered: the recipient chooses its proxy, so an error
    /// answering the post (a refusal included) doesn't prove the consignment was not stored. It's
    /// left untouched only when the proxy could not be connected to.
    fn post_consignment_with_pow(
        &self,
        proxy_client: &ProxyClient,
        data: &PostConsignmentData,
        consignment_path: &Path,
        maybe_delivered: &mut bool,
    ) -> Result<Result<(), Error>, Error> {
        const MAX_POW_ATTEMPTS: u8 = 3;
        let mut difficulty = 0;
        for _ in 0..MAX_POW_ATTEMPTS {
            let pow_timestamp = now().unix_timestamp().to_string();
            let pow_nonce = solve_pow(&data.transfer_id, &pow_timestamp, difficulty);
            let res = proxy_client.post_consignment(
                data,
                consignment_path,
                &pow_timestamp,
                &pow_nonce,
                maybe_delivered,
            )?;
            debug!(self.logger(), "Consignment POST response: {:?}", res);
            let Some(err) = res.error else {
                // skip proxies with a non-compliant API
                return Ok(match res.result {
                    Some(_) => Ok(()),
                    None => Err(Error::Proxy {
                        details: s!("missing consignment.post result"),
                    }),
                });
            };
            match pow_difficulty_required(&err) {
                Some(required) if required <= MAX_POW_DIFFICULTY => {
                    debug!(
                        self.logger(),
                        "Proof of work difficulty {required} required, retrying"
                    );
                    difficulty = required;
                }
                Some(required) => {
                    warn!(
                        self.logger(),
                        "Proof of work difficulty {required} exceeds the maximum accepted"
                    );
                    return Ok(Err(map_proxy_error(err)));
                }
                None => return Ok(Err(map_proxy_error(err))),
            }
        }
        Ok(Err(Error::Proxy {
            details: s!("proof of work not accepted"),
        }))
    }

    /// The index of the TXO at `outpoint`, syncing the wallet first if it's not known yet.
    fn get_or_sync_txo_idx(&mut self, txn: &DbTxn, outpoint: &Outpoint) -> Result<i32, Error> {
        Ok(match txn.get_txo(outpoint)? {
            Some(txo) => txo.idx,
            None => {
                self.sync_wallet(
                    txn,
                    SyncOptions {
                        keychain: SyncKeychain::Colored,
                        strategy: SyncStrategy::FastSync,
                    },
                    true,
                )?;
                let bdk_utxo = txn.get_txo(outpoint)?.expect("should exist");
                let new_db_utxo: DbTxoActMod = bdk_utxo.clone().into();
                txn.set_txo(new_db_utxo)?
            }
        })
    }

    /// The index of the TXO receiving the RGB change at `destination`, saving the new Bitcoin
    /// output of the TX with ID `txid` if needed, and caching the indexes in `change_utxo_idxs`.
    fn get_change_utxo_idx(
        &self,
        txn: &DbTxn,
        txid: &str,
        info_contents: &InfoBatchTransfer,
        destination: &ChangeDestination,
        change_utxo_idxs: &mut HashMap<ChangeDestination, i32>,
    ) -> Result<i32, Error> {
        if let Some(idx) = change_utxo_idxs.get(destination) {
            return Ok(*idx);
        }
        let idx = match destination {
            ChangeDestination::BtcChange => {
                let btc_change = info_contents
                    .btc_change
                    .as_ref()
                    .expect("change to the BTC change output");
                match txn.get_txo(&Outpoint {
                    txid: txid.to_string(),
                    vout: btc_change.vout,
                })? {
                    Some(txo) => txo.idx,
                    None => {
                        let db_utxo = DbTxoActMod {
                            txid: ActiveValue::Set(txid.to_string()),
                            vout: ActiveValue::Set(btc_change.vout),
                            btc_amount: ActiveValue::Set(btc_change.amount.to_string()),
                            spent: ActiveValue::Set(false),
                            exists: ActiveValue::Set(false),
                            pending_witness: ActiveValue::Set(false),
                            ..Default::default()
                        };
                        txn.set_txo(db_utxo)?
                    }
                }
            }
            ChangeDestination::Utxo(outpoint) => txn.get_txo(outpoint)?.expect("should exist").idx,
        };
        change_utxo_idxs.insert(destination.clone(), idx);
        Ok(idx)
    }

    /// Hash (SHA-256) the plaintext consignment generated for each asset of the batch transfer in
    /// the given transfer directory, keyed by asset ID. Every asset must have its consignment on
    /// disk already, so this is only for operations producing one (a transfer, a burn or a mint),
    /// once the consignments have been generated.
    fn consignment_hashes(
        &self,
        transfer_dir: &Path,
        info_contents: &InfoBatchTransfer,
    ) -> Result<HashMap<String, String>, Error> {
        let mut consignment_hashes = HashMap::new();
        for asset_id in info_contents.transfers.keys() {
            let atd = self.get_asset_transfer_dir(transfer_dir, asset_id);
            let cpath = self.get_send_consignment_path_impl(&atd);
            consignment_hashes.insert(asset_id.clone(), hash_file(&cpath)?);
        }
        Ok(consignment_hashes)
    }

    fn save_transfers(
        &mut self,
        txn: &DbTxn,
        txid: String,
        info_contents: &InfoBatchTransfer,
        status: TransferStatus,
        consignment_hashes: &HashMap<String, String>,
        psbt: &Psbt,
    ) -> Result<i32, Error> {
        let batch_transfer = DbBatchTransferActMod {
            txid: ActiveValue::Set(Some(txid.clone())),
            status: ActiveValue::Set(status),
            expiration: ActiveValue::Set(info_contents.expiration_timestamp),
            created_at: ActiveValue::Set(info_contents.created_at),
            min_confirmations: ActiveValue::Set(info_contents.min_confirmations),
            incoming: ActiveValue::Set(false),
            operation_secret_key: ActiveValue::Set(info_contents.operation_secret_key.clone()),
            ..Default::default()
        };
        let batch_transfer_idx = txn.set_batch_transfer(batch_transfer)?;
        let sender_pubkey_hex = match &info_contents.operation_secret_key {
            Some(seed) => {
                let seed: [u8; 32] = seed.clone().try_into().map_err(|_| Error::Internal {
                    details: s!("invalid operation secret key"),
                })?;
                Some(hex::encode(
                    ed25519_from_seed(&seed).verifying_key().to_bytes(),
                ))
            }
            None => None,
        };

        // until the TX is broadcast, reserve all its inputs, including the ones with no
        // allocations (e.g. added to pay the fee), so they can't be selected by other operations
        if matches!(
            status,
            TransferStatus::Initiated | TransferStatus::WaitingCounterparty
        ) {
            self.reserve_colored_txos(txn, psbt, batch_transfer_idx)?;
        }

        let mut change_utxo_idxs: HashMap<ChangeDestination, i32> = HashMap::new();

        // the BTC change output is registered even if no RGB change goes to it, so that one on an
        // address that also receives transfers (see WalletData::address_reuse_colored_auto) isn't
        // taken for a payment that is still waiting for its transfer to be accepted
        if info_contents.btc_change.is_some() {
            self.get_change_utxo_idx(
                txn,
                &txid,
                info_contents,
                &ChangeDestination::BtcChange,
                &mut change_utxo_idxs,
            )?;
        }

        for (asset_id, transfer_info) in info_contents.transfers.iter() {
            // hash of the plaintext consignment for this asset, if already generated: a begin
            // saves the transfers before generating the consignments (see the backfill in
            // update_or_save_transfers) and an inflation never produces one
            let consignment_hash = consignment_hashes.get(asset_id).cloned();
            let asset_transfer = DbAssetTransferActMod {
                user_driven: ActiveValue::Set(true),
                batch_transfer_idx: ActiveValue::Set(batch_transfer_idx),
                asset_id: ActiveValue::Set(Some(asset_id.clone())),
                transition_type: ActiveValue::Set(Some(
                    transfer_info.main_transition.transition_type(),
                )),
                ..Default::default()
            };
            let asset_transfer_idx = txn.set_asset_transfer(asset_transfer)?;

            for (outpoint, assignments) in &transfer_info.assignments_spent {
                let outpoint: Outpoint = (*outpoint).into();
                let txo_idx = self.get_or_sync_txo_idx(txn, &outpoint)?;

                for assignment in assignments {
                    let db_coloring = DbColoringActMod {
                        txo_idx: ActiveValue::Set(txo_idx),
                        asset_transfer_idx: ActiveValue::Set(asset_transfer_idx),
                        r#type: ActiveValue::Set(ColoringType::Input),
                        assignment: ActiveValue::Set(assignment.clone()),
                        ..Default::default()
                    };
                    txn.set_coloring(db_coloring)?;
                }
            }
            for (assignment, destination) in &transfer_info.change_destinations {
                let db_coloring = DbColoringActMod {
                    txo_idx: ActiveValue::Set(self.get_change_utxo_idx(
                        txn,
                        &txid,
                        info_contents,
                        destination,
                        &mut change_utxo_idxs,
                    )?),
                    asset_transfer_idx: ActiveValue::Set(asset_transfer_idx),
                    r#type: ActiveValue::Set(ColoringType::Change),
                    assignment: ActiveValue::Set(assignment.clone()),
                    ..Default::default()
                };
                txn.set_coloring(db_coloring)?;
            }

            // an operation that pays no one (a burn or a link) has no recipient to iterate, but it
            // still gets a transfer row, to record the assignment it requested and the hash of the
            // consignment proving it
            let requested_assignment = match transfer_info.main_transition {
                MainTransition::Burn { .. } => Some(Assignment::Fungible(
                    transfer_info.original_assignments_needed.fungible,
                )),
                MainTransition::Link { .. } => Some(Assignment::LinkRight),
                MainTransition::Inflate
                | MainTransition::Transfer
                | MainTransition::Mint { .. } => None,
            };
            if let Some(requested_assignment) = requested_assignment {
                let transfer = DbTransferActMod {
                    asset_transfer_idx: ActiveValue::Set(asset_transfer_idx),
                    requested_assignment: ActiveValue::Set(Some(requested_assignment)),
                    consignment_hash: ActiveValue::Set(consignment_hash.clone()),
                    recipient_encryption: ActiveValue::Set(Encryption::Unsupported),
                    ..Default::default()
                };
                txn.set_transfer(transfer)?;
            }

            for recipient in &transfer_info.recipients {
                // the transfer ID on the proxies, only for a proxy recipient
                let proxy_transfer_id = match &sender_pubkey_hex {
                    Some(sender_pk) if !recipient.public_key.is_empty() => {
                        Some(recipient.proxy_ids(sender_pk).1)
                    }
                    _ => None,
                };
                let (rcpt_id, rcpt_type, req_ass) = match transfer_info.main_transition {
                    MainTransition::Inflate => {
                        let local_witness_data = if let LocalRecipientData::Witness(lwd) =
                            &recipient.local_recipient_data
                        {
                            lwd
                        } else {
                            unreachable!("inflation uses witness recipients")
                        };
                        let vout = local_witness_data.vout;
                        let txo_idx = match txn.get_txo(&Outpoint {
                            txid: txid.clone(),
                            vout,
                        })? {
                            Some(txo) => txo.idx,
                            None => {
                                let db_utxo = DbTxoActMod {
                                    txid: ActiveValue::Set(txid.clone()),
                                    vout: ActiveValue::Set(vout),
                                    btc_amount: ActiveValue::Set(
                                        local_witness_data.amount_sat.to_string(),
                                    ),
                                    spent: ActiveValue::Set(false),
                                    exists: ActiveValue::Set(false),
                                    pending_witness: ActiveValue::Set(false),
                                    ..Default::default()
                                };
                                txn.set_txo(db_utxo)?
                            }
                        };
                        let db_coloring = DbColoringActMod {
                            txo_idx: ActiveValue::Set(txo_idx),
                            asset_transfer_idx: ActiveValue::Set(asset_transfer_idx),
                            r#type: ActiveValue::Set(ColoringType::Issue),
                            assignment: ActiveValue::Set(recipient.assignment.clone()),
                            ..Default::default()
                        };
                        txn.set_coloring(db_coloring)?;
                        (
                            Some(recipient.recipient_id.clone()),
                            Some(RecipientTypeFull::Witness { vout: Some(vout) }),
                            recipient.assignment.clone(),
                        )
                    }
                    MainTransition::Burn { .. } | MainTransition::Link { .. } => {
                        unreachable!("an operation with no recipient has none to iterate")
                    }
                    MainTransition::Transfer | MainTransition::Mint { .. } => (
                        Some(recipient.recipient_id.clone()),
                        None,
                        recipient.assignment.clone(),
                    ),
                };

                let recipient_pubkey = if recipient.public_key.is_empty() {
                    None
                } else {
                    Some(recipient.public_key.clone())
                };
                let transfer = DbTransferActMod {
                    asset_transfer_idx: ActiveValue::Set(asset_transfer_idx),
                    requested_assignment: ActiveValue::Set(Some(req_ass)),
                    recipient_id: ActiveValue::Set(rcpt_id),
                    recipient_type: ActiveValue::Set(rcpt_type),
                    recipient_pubkey: ActiveValue::Set(recipient_pubkey),
                    consignment_hash: ActiveValue::Set(consignment_hash.clone()),
                    recipient_encryption: ActiveValue::Set(recipient.encryption),
                    proxy_transfer_id: ActiveValue::Set(proxy_transfer_id),
                    invoice_expiration: ActiveValue::Set(recipient.invoice_expiration),
                    ..Default::default()
                };
                let transfer_idx = txn.set_transfer(transfer)?;
                let out_of_band = recipient.transport_endpoints.is_empty();
                for transport_endpoint in &recipient.transport_endpoints {
                    self.save_transfer_transport_endpoint(txn, transfer_idx, transport_endpoint)?;
                }
                // the sender proxy endpoint (where the ACK is collected and the signed TX released)
                // only concerns proxy recipients: an out-of-band recipient is not registered there
                if let (Some(endpoint), false) =
                    (&info_contents.sender_transport_endpoint, out_of_band)
                {
                    let url = self.convert_transport_endpoint_url(endpoint)?;
                    self.save_sender_transport_endpoint(txn, transfer_idx, &url)?;
                }
            }
        }

        for (asset_id, txo_assignments) in &info_contents.extra_allocations {
            // allocations on spent UTXOs that the operation doesn't use (of other assets, or of
            // this asset but not needed or rejected) are moved to change, each with their default
            // transition (e.g. TransferLink for a link right), so one asset may get transitions of
            // several types; since they just move state back to the wallet, a single Transfer is
            // recorded
            let asset_transfer = DbAssetTransferActMod {
                user_driven: ActiveValue::Set(false),
                batch_transfer_idx: ActiveValue::Set(batch_transfer_idx),
                asset_id: ActiveValue::Set(Some(asset_id.clone())),
                transition_type: ActiveValue::Set(Some(TypeOfTransition::Transfer)),
                ..Default::default()
            };
            let asset_transfer_idx = txn.set_asset_transfer(asset_transfer)?;
            for (outpoint, assignments) in txo_assignments {
                let outpoint: Outpoint = (*outpoint).into();
                let input_idx = self.get_or_sync_txo_idx(txn, &outpoint)?;
                for (assignment, destination) in assignments {
                    let db_coloring = DbColoringActMod {
                        txo_idx: ActiveValue::Set(input_idx),
                        asset_transfer_idx: ActiveValue::Set(asset_transfer_idx),
                        r#type: ActiveValue::Set(ColoringType::Input),
                        assignment: ActiveValue::Set(assignment.clone()),
                        ..Default::default()
                    };
                    txn.set_coloring(db_coloring)?;
                    let change_idx = self.get_change_utxo_idx(
                        txn,
                        &txid,
                        info_contents,
                        destination,
                        &mut change_utxo_idxs,
                    )?;
                    let db_coloring = DbColoringActMod {
                        txo_idx: ActiveValue::Set(change_idx),
                        asset_transfer_idx: ActiveValue::Set(asset_transfer_idx),
                        r#type: ActiveValue::Set(ColoringType::Change),
                        assignment: ActiveValue::Set(assignment.clone()),
                        ..Default::default()
                    };
                    txn.set_coloring(db_coloring)?;
                }
            }
        }

        Ok(batch_transfer_idx)
    }

    fn update_or_save_transfers(
        &mut self,
        txn: &DbTxn,
        txid: String,
        info_contents: &InfoBatchTransfer,
        status: TransferStatus,
        consignment_hashes: &HashMap<String, String>,
        sync_tte_used: bool,
        psbt: &Psbt,
    ) -> Result<i32, Error> {
        // in a send-to-oneself, the txid is shared between send and receive transfers; only the
        // outgoing batch transfer should be updated here, incoming ones must be ignored so the send
        // transfers are created
        if let Some(existing) = txn
            .get_batch_transfers_by_txid(&txid)?
            .into_iter()
            .find(|batch_transfer| !batch_transfer.incoming)
        {
            let mut updated: DbBatchTransferActMod = existing.clone().into();
            updated.status = ActiveValue::Set(status);
            txn.update_batch_transfer(&mut updated)?;

            // a begin saves the transfers before generating the consignments, so their
            // consignment_hash is None: backfill it now that the consignments exist (for a transfer
            // or a burn, an inflation never produces one)
            for (asset_id, consignment_hash) in consignment_hashes {
                for transfer in txn.get_transfers_for_asset(existing.idx, asset_id)? {
                    if transfer.consignment_hash.is_none() {
                        let mut updated_transfer: DbTransferActMod = transfer.into();
                        updated_transfer.consignment_hash =
                            ActiveValue::Set(Some(consignment_hash.clone()));
                        txn.update_transfer(&mut updated_transfer)?;
                    }
                }
            }

            if sync_tte_used {
                let asset_transfers = txn.iter_asset_transfers()?;
                let transfers = txn.iter_transfers()?;
                let batch_data = existing.get_transfers(&asset_transfers, &transfers)?;
                // copy the used flags set while posting consignments to the DB rows persisted by
                // the begin; only actual recipients have transport endpoints, so
                // non-user-driven asset transfers (extra allocations) are never visited
                let db_transfers: Vec<&DbTransfer> = batch_data
                    .asset_transfers_data
                    .iter()
                    .flat_map(|a| a.transfers.iter())
                    .collect();
                for recipient in info_contents.transfers.values().flat_map(|t| &t.recipients) {
                    let db_transfer = db_transfers
                        .iter()
                        .find(|t| {
                            t.recipient_id.as_deref() == Some(recipient.recipient_id.as_str())
                        })
                        .expect("transfer should be set");
                    let tte_data = txn.get_transfer_transport_endpoints_data(db_transfer.idx)?;
                    for (tte, te) in tte_data {
                        // only the RecipientProxy kind is of interest here
                        if tte.kind != TransportEndpointKind::RecipientProxy {
                            continue;
                        }
                        let local_used = recipient
                            .transport_endpoints
                            .iter()
                            .find(|lte| lte.endpoint == te.endpoint)
                            .is_some_and(|lte| lte.used);
                        if tte.used != local_used {
                            let mut updated_tte: DbTransferTransportEndpointActMod = tte.into();
                            updated_tte.used = ActiveValue::Set(local_used);
                            txn.update_transfer_transport_endpoint(&mut updated_tte)?;
                        }
                    }
                }
            }
            Ok(existing.idx)
        } else {
            self.save_transfers(txn, txid, info_contents, status, consignment_hashes, psbt)
        }
    }

    fn get_input_unspents(&self, unspents: &[LocalUnspent]) -> Result<Vec<LocalUnspent>, Error> {
        let mut input_unspents = unspents.to_vec();
        // consider the following UTXOs unspendable:
        // - incoming and pending
        // - outgoing and in initiated or waiting counterparty status
        // - pending incoming witness
        // - pending incoming blinded
        // - inexistent
        input_unspents.retain(|u| {
            !(u.rgb_allocations
                .iter()
                .any(|a| a.incoming && a.status.pending()))
                && !(u.rgb_allocations.iter().any(|a| {
                    !a.incoming && (a.status.initiated() || a.status.waiting_counterparty())
                }))
                && !u.utxo.pending_witness
                && u.pending_blinded == 0
                && u.utxo.exists
        });
        Ok(input_unspents)
    }

    fn get_transfer_begin_data<'txn>(
        &mut self,
        txn: &'txn DbTxn,
        fee_rate: u64,
    ) -> Result<
        (
            FeeRate,
            Vec<LocalUnspent>,
            Vec<LocalUnspent>,
            RgbStock<'txn>,
        ),
        Error,
    > {
        let fee_rate_checked = self.check_fee_rate(fee_rate)?;

        let db_data = txn.get_db_data(false)?;

        let utxos = txn.get_unspent_txos(db_data.txos)?;

        let mut unspents = txn.get_rgb_allocations(
            utxos,
            Some(db_data.colorings),
            Some(db_data.batch_transfers),
            Some(db_data.asset_transfers),
            Some(db_data.transfers),
        )?;
        // UTXOs reserved to be spent by a pending operation can't be used
        let reserved: HashSet<Outpoint> = self
            .get_reserved_colored_outpoints(txn)?
            .into_iter()
            .collect();
        unspents.retain(|u| !reserved.contains(&u.utxo.outpoint()));

        #[cfg(test)]
        let input_unspents = mock_input_unspents(self, &unspents);
        #[cfg(not(test))]
        let input_unspents = self.get_input_unspents(&unspents)?;

        let stock = self.rgb_stock(txn)?;

        Ok((fee_rate_checked, unspents, input_unspents, stock))
    }

    /// Check that a recipient `assignment` is valid for an asset with the given `schema`.
    fn check_recipient_assignment(
        assignment: &Assignment,
        schema: AssetSchema,
    ) -> Result<(), Error> {
        if !schema.supports_assignment(assignment) {
            return Err(Error::InvalidAssignment);
        }
        if matches!(
            assignment,
            Assignment::Fungible(0) | Assignment::InflationRight(0)
        ) {
            return Err(Error::InvalidAmountZero);
        }
        Ok(())
    }

    /// Parse and validate the given recipient into a [`LocalRecipient`], along with the output
    /// (script and amount) to add to the TX for a witness recipient, which gets the given `vout`.
    /// A recipient with no transport endpoints uses the out-of-band exchange.
    ///
    /// Whether the transport endpoints are usable is left to the caller, as it contacts them (see
    /// `check_recipients_transport_endpoints`).
    #[allow(clippy::too_many_arguments)]
    fn parse_recipient(
        &self,
        recipient: &Recipient,
        schema: AssetSchema,
        chainnet: ChainNet,
        vout: u32,
        operation_sk: &ed25519_dalek::SigningKey,
        now_ts: i64,
        mint: bool,
    ) -> Result<(LocalRecipient, Option<(ScriptBuf, u64)>), Error> {
        Self::check_recipient_assignment(&recipient.assignment, schema)?;

        let xchainnet_beneficiary = XChainNet::<Beneficiary>::from_str(&recipient.recipient_id)
            .map_err(|_| Error::InvalidRecipientID)?;

        if xchainnet_beneficiary.chain_network() != chainnet {
            return Err(Error::InvalidRecipientNetwork);
        }

        // a proxy recipient needs a usable transport endpoint, its Ed25519 public key (to encrypt
        // data for it and verify its ACK) and an invoice expiration (after which a transfer to it
        // cannot be created), while the out-of-band exchange has no use for any of them
        let (transport_endpoints, public_key, recipient_vk, invoice_expiration) =
            if recipient.transport_endpoints.is_empty() {
                if !self.supports_out_of_band_exchange() {
                    return Err(Error::UnsupportedTransportType);
                }
                // no transport endpoint is stored: its absence marks the transfer as out-of-band
                (vec![], vec![], None, None)
            } else {
                self.check_transport_endpoints(&recipient.transport_endpoints)?;
                let mut transport_endpoints: Vec<LocalTransportEndpoint> = vec![];
                for endpoint_str in &recipient.transport_endpoints {
                    let transport_endpoint = TransportEndpoint::new(endpoint_str.clone())?;
                    transport_endpoints.push(LocalTransportEndpoint {
                        transport_type: transport_endpoint.transport_type,
                        endpoint: transport_endpoint.endpoint,
                        used: false,
                        usable: false,
                    });
                }

                let public_key_hex =
                    recipient
                        .public_key
                        .as_deref()
                        .ok_or_else(|| Error::InvalidPubkey {
                            details: s!("missing recipient public key"),
                        })?;
                let public_key = hex::decode(public_key_hex).map_err(|_| Error::InvalidPubkey {
                    details: s!("recipient public key is not valid hex"),
                })?;
                let recipient_vk = verifying_key_from_bytes(&public_key)?;

                // a mint is the exception: it expires by the external chain block its lock has to
                // be included before, never by a timestamp, so its recipient must have no
                // expiration
                let invoice_expiration = if mint {
                    if recipient.expiration_timestamp.is_some() {
                        return Err(Error::InvalidRecipientData {
                            details: s!("a mint recipient cannot have an expiration"),
                        });
                    }
                    None
                } else {
                    let invoice_expiration = recipient.expiration_timestamp.ok_or_else(|| {
                        Error::InvalidRecipientData {
                            details: s!("missing invoice expiration"),
                        }
                    })? as i64;
                    if invoice_expiration <= now_ts {
                        return Err(Error::InvoiceExpired);
                    }
                    // the invoice expiration comes from the counterparty and bounds the broadcast
                    // deadline, so it cannot be arbitrarily far in the future either
                    if invoice_expiration > now_ts + i64::from(MAX_EXPIRATION_SECS) {
                        return Err(Error::InvalidExpiration);
                    }
                    Some(invoice_expiration)
                };

                (
                    transport_endpoints,
                    public_key,
                    Some(recipient_vk),
                    invoice_expiration,
                )
            };

        let (local_recipient_data, witness_output) = match xchainnet_beneficiary.into_inner() {
            Beneficiary::BlindedSeal(secret_seal) => {
                if recipient.witness_data.is_some() {
                    return Err(Error::InvalidRecipientData {
                        details: s!("cannot provide witness data for a blinded recipient"),
                    });
                }
                (LocalRecipientData::Blind(secret_seal), None)
            }
            Beneficiary::WitnessVout(pay_2_vout, _) => {
                let Some(ref witness_data) = recipient.witness_data else {
                    return Err(Error::InvalidRecipientData {
                        details: s!("missing witness data for a witness recipient"),
                    });
                };
                // the blinding of a proxy recipient seal is derived from the keys of both parties
                // (v1.0-changes-spec.md A.11), so the sender cannot choose it as it does for an
                // out-of-band recipient, which has no key
                let blinding = match &recipient_vk {
                    None => witness_data.blinding,
                    Some(recipient_vk) => {
                        if witness_data.blinding.is_some() {
                            return Err(Error::InvalidRecipientData {
                                details: s!(
                                    "cannot provide a blinding for a witness recipient with transport endpoints"
                                ),
                            });
                        }
                        Some(derive_shared(operation_sk, recipient_vk)?.seal_blinding)
                    }
                };
                let local_witness_data = LocalWitnessData {
                    amount_sat: witness_data.amount_sat,
                    blinding,
                    vout,
                };
                (
                    LocalRecipientData::Witness(local_witness_data),
                    Some((pay_2_vout.to_script(), witness_data.amount_sat)),
                )
            }
        };

        Ok((
            LocalRecipient {
                recipient_id: recipient.recipient_id.clone(),
                local_recipient_data,
                assignment: recipient.assignment.clone(),
                transport_endpoints,
                public_key,
                encryption: recipient.encryption,
                invoice_expiration,
            },
            witness_output,
        ))
    }

    /// Mark which transport endpoints of the given recipients (parsed by `parse_recipient`) are
    /// usable, contacting each distinct endpoint once, however many recipients share it, and refuse
    /// a proxy recipient with none.
    fn check_recipients_transport_endpoints<'a>(
        recipients: impl IntoIterator<Item = &'a mut LocalRecipient>,
    ) -> Result<(), Error> {
        let mut usable_endpoints: HashMap<String, bool> = HashMap::new();
        for local_recipient in recipients {
            if local_recipient.transport_endpoints.is_empty() {
                continue;
            }
            for transport_endpoint in &mut local_recipient.transport_endpoints {
                transport_endpoint.usable = *usable_endpoints
                    .entry(transport_endpoint.endpoint.clone())
                    .or_insert_with(|| check_proxy(&transport_endpoint.endpoint).is_ok());
            }
            if !local_recipient.transport_endpoints.iter().any(|t| t.usable) {
                return Err(Error::InvalidTransportEndpoints {
                    details: s!("no valid transport endpoints"),
                });
            }
        }
        Ok(())
    }

    /// Check that no recipient ID is given more than once to an operation.
    fn check_recipient_ids_unique(receive_ids: &[String]) -> Result<(), Error> {
        let unique: HashSet<&String> = receive_ids.iter().collect();
        if receive_ids.len() != unique.len() {
            return Err(Error::RecipientIDDuplicated);
        }
        Ok(())
    }

    /// Prepare the PSBT of an operation on a single asset (an inflation, a burn or a mint),
    /// retrying, as a send does, without the inputs found rejected by the asset's reject list:
    /// more inputs are then selected to make up for them, failing if there aren't enough.
    ///
    /// Only a mint has a counterparty, so only it has a sender proxy and an operation key, while
    /// none has an expiration: a mint expires by the external chain block its lock has to be
    /// included before.
    #[allow(clippy::too_many_arguments)]
    fn prepare_single_asset_psbt(
        &mut self,
        txn: &DbTxn,
        transfer_info: InfoAssetTransfer,
        unspents: Vec<LocalUnspent>,
        input_unspents: &[LocalUnspent],
        witness_recipients: &Vec<(ScriptBuf, u64)>,
        fee_rate_checked: FeeRate,
        min_confirmations: u8,
        sender_transport_endpoint: Option<String>,
        operation_secret_key: Option<Vec<u8>>,
        stock: &mut RgbStock<'_>,
        dry_run: bool,
    ) -> Result<BeginOperationData, Error> {
        let asset_id = transfer_info.asset_info.contract_id.to_string();
        let mut rejected = HashSet::new();
        let mut reject_lists = HashMap::new();
        let mut transfer_info_map = BTreeMap::from([(asset_id.clone(), transfer_info.clone())]);
        loop {
            match self.prepare_transfer_psbt(
                txn,
                &mut transfer_info_map,
                false,
                unspents.clone(),
                input_unspents,
                witness_recipients,
                fee_rate_checked,
                min_confirmations,
                None,
                sender_transport_endpoint.clone(),
                operation_secret_key.clone(),
                stock,
                &mut rejected,
                &mut reject_lists,
                dry_run,
            )? {
                PrepareTransferPsbtResult::Retry => {
                    // start over from the original transfer info, with the assignments needed
                    // increased by the rejected ones
                    let assignments_needed =
                        transfer_info_map[&asset_id].assignments_needed.clone();
                    let asset_spend = self.select_rgb_inputs(
                        asset_id.clone(),
                        &assignments_needed,
                        input_unspents.to_vec(),
                        &mut SelectedInputs::default(),
                        Self::max_input_allocations(
                            &transfer_info.main_transition.transition_type(),
                        ),
                    )?;
                    transfer_info_map = BTreeMap::from([(
                        asset_id.clone(),
                        InfoAssetTransfer {
                            asset_spend,
                            assignments_needed,
                            ..transfer_info.clone()
                        },
                    )]);
                }
                PrepareTransferPsbtResult::Success(begin_operation_data) => {
                    return Ok(*begin_operation_data);
                }
            }
        }
    }

    fn prepare_transfer_psbt(
        &mut self,
        txn: &DbTxn,
        transfer_info_map: &mut BTreeMap<String, InfoAssetTransfer>,
        donation: bool,
        unspents: Vec<LocalUnspent>,
        input_unspents: &[LocalUnspent],
        witness_recipients: &Vec<(ScriptBuf, u64)>,
        fee_rate_checked: FeeRate,
        min_confirmations: u8,
        expiration_timestamp: Option<i64>,
        sender_transport_endpoint: Option<String>,
        operation_secret_key: Option<Vec<u8>>,
        stock: &mut RgbStock<'_>,
        rejected: &mut HashSet<Opout>,
        reject_lists: &mut HashMap<RejectListSource, RejectList>,
        dry_run: bool,
    ) -> Result<PrepareTransferPsbtResult, Error> {
        // prepare BDK PSBT
        let mut all_inputs: HashSet<BdkOutPoint> = transfer_info_map
            .values()
            .flat_map(|ti| {
                ti.asset_spend
                    .input_outpoints
                    .iter()
                    .map(|o| o.clone().into())
            })
            .collect();
        let (mut psbt, btc_change) = self.try_prepare_psbt(
            input_unspents,
            &mut all_inputs,
            witness_recipients,
            fee_rate_checked,
        )?;
        psbt.unsigned_tx.output[0].script_pubkey = ScriptBuf::new_op_return([]);

        // prepare RGB PSBT
        let begin_operation_data = match self.prepare_rgb_psbt(
            txn,
            &mut psbt,
            transfer_info_map,
            donation,
            unspents,
            stock,
            min_confirmations,
            expiration_timestamp,
            btc_change,
            sender_transport_endpoint,
            operation_secret_key,
            rejected,
            reject_lists,
        )? {
            PrepareRgbPsbtResult::Retry => return Ok(PrepareTransferPsbtResult::Retry),
            PrepareRgbPsbtResult::Success(begin_operation_data) => begin_operation_data,
        };

        // a dry run saves nothing, so its PSBT cannot be used to end the operation
        let mut begin_operation_data = begin_operation_data;
        if !dry_run {
            // save what is needed to end the operation to its transfer directory
            let txid = psbt
                .clone()
                .extract_tx()
                .map_err(InternalError::from)?
                .compute_txid()
                .to_string();
            let transfer_dir = self.get_transfer_dir(&txid);
            create_dir_synced(&transfer_dir)?;
            write_fascia(
                &transfer_dir.join(FASCIA_FILE),
                &begin_operation_data.fascia,
            )?;
            let serialized_info = serde_json::to_string(&begin_operation_data.info_batch_transfer)
                .map_err(InternalError::from)?;
            atomic_write(
                &transfer_dir.join(TRANSFER_DATA_FILE),
                serialized_info.as_bytes(),
            )?;
            atomic_write(
                &transfer_dir.join(UNSIGNED_PSBT_FILE),
                begin_operation_data.psbt.to_string().as_bytes(),
            )?;

            // save transfer to DB with Initiated status to reserve the UTXOs; no consignment has
            // been generated yet, their hashes get backfilled when the operation ends
            let batch_transfer_idx = self.save_transfers(
                txn,
                txid,
                &begin_operation_data.info_batch_transfer,
                TransferStatus::Initiated,
                &HashMap::new(),
                &begin_operation_data.psbt,
            )?;
            begin_operation_data.batch_transfer_idx = Some(batch_transfer_idx);
        }

        Ok(PrepareTransferPsbtResult::Success(begin_operation_data))
    }

    fn finalize_transfer_end(
        &mut self,
        txn: &DbTxn,
        txid: String,
        psbt: &Psbt,
        info_contents: &InfoBatchTransfer,
        status: TransferStatus,
        consignment_hashes: &HashMap<String, String>,
        fascia: Fascia,
        sync_tte_used: bool,
    ) -> Result<i32, Error> {
        // save the transfers before broadcasting, so that when this wallet didn't begin the
        // operation (one it shares with other wallets, which it has saved nothing of) the outputs
        // it creates for itself are registered before the broadcast syncs them (see
        // update_db_colored_txos_from_bdk): one on an address that also receives transfers would
        // otherwise be taken for the payment of a witness receive
        let batch_transfer_idx = self.update_or_save_transfers(
            txn,
            txid,
            info_contents,
            status,
            consignment_hashes,
            sync_tte_used,
            psbt,
        )?;
        let mut stock = self.rgb_stock(txn)?;
        let signed_tx = psbt.clone().extract_tx().map_err(InternalError::from)?;
        self.broadcast_and_update_rgb(txn, &mut stock, signed_tx, fascia)?;
        Ok(batch_transfer_idx)
    }

    #[allow(clippy::too_many_arguments)]
    fn send_begin_impl(
        &mut self,
        txn: &DbTxn,
        recipient_map: HashMap<String, Vec<Recipient>>,
        donation: bool,
        fee_rate: u64,
        min_confirmations: u8,
        expiration_timestamp: Option<i64>,
        sender_transport_endpoint: Option<String>,
        dry_run: bool,
    ) -> Result<BeginOperationData, Error> {
        if recipient_map.is_empty() || recipient_map.values().any(|v| v.is_empty()) {
            return Err(Error::InvalidRecipientMap);
        }
        // the sender proxy releases the signed TX once every recipient registered on it has ACKed,
        // and the out-of-band recipients are not registered there, so in a batch mixing the two
        // a proxy recipient could broadcast the TX before the out-of-band ones have ACKed. A
        // donation waits for no ACK, so it's not affected.
        // TEMPORARY: mixed batches are refused to allow releasing soon, until the release of the
        // TX can be made to wait for the out-of-band ACKs as well
        let uses_out_of_band = |r: &Recipient| r.transport_endpoints.is_empty();
        if !donation
            && recipient_map.values().flatten().any(uses_out_of_band)
            && !recipient_map.values().flatten().all(uses_out_of_band)
        {
            return Err(Error::InvalidTransportEndpoints {
                details: s!(
                    "proxy and out-of-band recipients cannot be mixed in the same transfer"
                ),
            });
        }
        if let Some(expiration_timestamp) = expiration_timestamp {
            check_operation_expiration(expiration_timestamp)?;
        }
        if let Some(endpoint) = &sender_transport_endpoint {
            self.convert_transport_endpoint_url(endpoint)?;
        }

        let operation_sk = gen_ed25519();
        let operation_secret_key = operation_sk.to_bytes().to_vec();
        let now_ts = now().unix_timestamp();
        // earliest invoice expiration among the proxy recipients, bounding the operation one
        let mut min_invoice_expiration: Option<i64> = None;

        let (fee_rate_checked, unspents, input_unspents, mut stock) =
            self.get_transfer_begin_data(txn, fee_rate)?;

        let chainnet: ChainNet = self.bitcoin_network().into();
        let mut witness_recipients: Vec<(ScriptBuf, u64)> = vec![];
        let mut recipient_vout = 1;
        let main_transition = MainTransition::Transfer;
        let mut assets_data: BTreeMap<String, (AssetInfo, AssignmentsCollection)> = BTreeMap::new();
        let mut local_recipients: BTreeMap<String, Vec<LocalRecipient>> = BTreeMap::new();
        for (asset_id, recipients) in &recipient_map {
            let asset = txn.check_asset_exists(asset_id.clone())?;
            let schema = asset.schema;
            self.check_schema_support(&schema)?;

            let mut original_assignments_needed = AssignmentsCollection::default();
            // fungible and inflation amounts are combined deliberately: for IFA they share the
            // max supply, so a combined total above u64::MAX can never be covered
            let mut total_recipient_amount = 0u64;
            for recipient in recipients {
                // a proxy recipient posts its ACK to (and gets the signed TX from) the sender
                // proxy, so one is needed
                if !recipient.transport_endpoints.is_empty() && sender_transport_endpoint.is_none()
                {
                    return Err(Error::InvalidTransportEndpoint {
                        details: s!("missing sender transport endpoint"),
                    });
                }
                let (local_recipient, witness_output) = self.parse_recipient(
                    recipient,
                    schema,
                    chainnet,
                    recipient_vout,
                    &operation_sk,
                    now_ts,
                    false,
                )?;
                if let Some(witness_output) = witness_output {
                    witness_recipients.push(witness_output);
                    recipient_vout += 1;
                }
                if let Some(invoice_expiration) = local_recipient.invoice_expiration {
                    min_invoice_expiration = Some(
                        min_invoice_expiration
                            .map_or(invoice_expiration, |m| std::cmp::min(m, invoice_expiration)),
                    );
                }
                local_recipients
                    .entry(asset_id.clone())
                    .or_default()
                    .push(local_recipient);

                // an asset has at most one link right
                if recipient.assignment == Assignment::LinkRight && original_assignments_needed.link
                {
                    return Err(Error::InvalidRecipientData {
                        details: s!("the link right can only be sent to a single recipient"),
                    });
                }
                if let Some(amount) = recipient.assignment.amount() {
                    total_recipient_amount = total_recipient_amount
                        .checked_add(amount)
                        .ok_or_else(|| Error::InvalidRecipientData {
                            details: s!("total recipient amount exceeds u64::MAX"),
                        })?;
                }
                recipient
                    .assignment
                    .add_to_assignments(&mut original_assignments_needed);
            }
            // a single mint right is enough to send any number of them, as the schema allows
            // mint rights to be duplicated (a transfer needs at least as many outputs as inputs)
            original_assignments_needed.mint = min(original_assignments_needed.mint, 1);
            let contract_id = ContractId::from_str(asset_id).expect("invalid contract ID");
            assets_data.insert(
                asset_id.clone(),
                (
                    AssetInfo {
                        contract_id,
                        schema,
                    },
                    original_assignments_needed,
                ),
            );
        }

        // the operation must expire sufficiently before every invoice, so its TX can only be
        // released while the recipients are still waiting for it (v1.0-changes-spec.md 6.1)
        if !donation
            && let (Some(expiration), Some(min_invoice_expiration)) =
                (expiration_timestamp, min_invoice_expiration)
            && expiration > min_invoice_expiration - invoice_expiration_margin() as i64
        {
            return Err(Error::InvalidExpiration);
        }

        // whether the transport endpoints are usable is checked once all the recipients have
        // passed the checks that need no network
        Self::check_recipients_transport_endpoints(local_recipients.values_mut().flatten())?;

        let receive_ids: Vec<String> = recipient_map
            .values()
            .flatten()
            .map(|r| r.recipient_id.clone())
            .collect();
        Self::check_recipient_ids_unique(&receive_ids)?;

        let mut rejected = HashSet::new();
        let mut reject_lists = HashMap::new();
        let mut transfer_info_map: BTreeMap<String, InfoAssetTransfer> = BTreeMap::new();
        let mut invoices_checked = false;

        Ok(loop {
            // the inputs selected for all the assets, which are spent together, selected for one
            // asset after the other in a stable order (by asset ID), as the selection for an asset
            // depends on the UTXOs selected for the ones before
            let mut selected = SelectedInputs::default();
            for asset_id in assets_data.keys() {
                let (asset_info, original_assignments_needed) =
                    assets_data.get(asset_id).unwrap().clone();
                let assignments_needed =
                    if let Some(existing_info) = transfer_info_map.get(asset_id) {
                        existing_info.assignments_needed.clone()
                    } else {
                        original_assignments_needed.clone()
                    };

                // if no more assignments this returns an error that makes the loop stop
                let asset_spend = self.select_rgb_inputs(
                    asset_id.clone(),
                    &assignments_needed,
                    input_unspents.clone(),
                    &mut selected,
                    Self::max_input_allocations(&TypeOfTransition::Transfer),
                )?;

                let transfer_info = InfoAssetTransfer {
                    asset_info,
                    recipients: local_recipients[asset_id].clone(),
                    asset_spend,
                    change: AssignmentsCollection::default(),
                    original_assignments_needed,
                    assignments_needed,
                    assignments_spent: HashMap::new(),
                    change_destinations: vec![],
                    main_transition,
                    beneficiaries_blinded: vec![],
                    beneficiaries_witness: vec![],
                };
                transfer_info_map.insert(asset_id.clone(), transfer_info);
            }

            // now that the assignments are confirmed available (select_rgb_inputs succeeded), ensure
            // each invoice can still accept a transfer on (one of) its proxies, proceeding only if
            // a proxy reports it as available. Done here (not earlier) so an InsufficientAssignments
            // error takes precedence
            if !invoices_checked {
                invoices_checked = true;
                for recipients in local_recipients.values() {
                    // out-of-band recipients have no proxy to check
                    for lr in recipients
                        .iter()
                        .filter(|lr| !lr.transport_endpoints.is_empty())
                    {
                        let (invoice_id, _) = lr.proxy_ids("");
                        let mut full = false;
                        let mut unknown = false;
                        let mut available = false;
                        for lte in lr.transport_endpoints.iter().filter(|e| e.usable) {
                            // a proxy that cannot be asked is skipped, as another one may still
                            // have the invoice available
                            let result = match ProxyClient::new(&lte.endpoint)
                                .and_then(|c| c.check_invoices(std::slice::from_ref(&invoice_id)))
                            {
                                Ok(res) => res.result,
                                Err(e) => {
                                    debug!(self.logger(), "Invoice check error: {e}");
                                    continue;
                                }
                            };
                            match result.and_then(|r| r.get(&invoice_id).map(|r| r.status)) {
                                Some(InvoiceStatus::Available) => {
                                    available = true;
                                    break;
                                }
                                Some(InvoiceStatus::Full) => full = true,
                                Some(InvoiceStatus::Unknown) => unknown = true,
                                None => {}
                            }
                        }
                        if !available {
                            return Err(if full {
                                Error::InvoiceQuotaExceeded
                            } else if unknown {
                                Error::InvoiceNotReserved
                            } else {
                                Error::NoValidTransportEndpoint
                            });
                        }
                    }
                }
            }

            match self.prepare_transfer_psbt(
                txn,
                &mut transfer_info_map,
                donation,
                unspents.clone(),
                &input_unspents,
                &witness_recipients,
                fee_rate_checked,
                min_confirmations,
                expiration_timestamp,
                sender_transport_endpoint.clone(),
                Some(operation_secret_key.clone()),
                &mut stock,
                &mut rejected,
                &mut reject_lists,
                dry_run,
            )? {
                PrepareTransferPsbtResult::Retry => continue,
                PrepareTransferPsbtResult::Success(begin_operation_data) => {
                    break *begin_operation_data;
                }
            }
        })
    }

    fn send_end_impl(&mut self, txn: &DbTxn, signed_psbt: &Psbt) -> Result<OperationResult, Error> {
        // a send ended again (e.g. retried after a crash) is completed only while it's still
        // initiated: one that has failed (which revoked its signed TX on the sender proxy) must
        // not be brought back to waiting for the counterparty, and one that has been ended has
        // nothing left to do. The proxies refuse a consignment other than the one already
        // registered and posted, while a post error would have the signed TX of a send that can
        // still complete revoked. This is checked before reading the transfer data, which
        // doesn't parse for a send from before the proxy protocol update (failed by the upgrade)
        self.check_end_initiated(txn, signed_psbt)?;
        let txid = signed_psbt.unsigned_tx.compute_txid().to_string();

        let (_, transfer_dir, mut info_contents, mut fascia) =
            self.get_transfer_end_data(signed_psbt)?;

        // the data must be of this operation: another one would be completed skipping its checks
        // and steps
        if !info_contents.is_operation(&TypeOfTransition::Transfer) {
            return Err(Error::WrongOperation { txid });
        }

        // a send cancelled at an earlier attempt to end it (its signed TX was revoked on the
        // sender proxy after a post error) can no longer complete. The wallet keeps track of
        // that, as the sender proxy doesn't always tell: once the operation has expired it only
        // reports the expiration
        //
        // the mark may be missing: the wallet crashed or failed to write it after the
        // revocation, or was restored from a backup made before that. The sender proxy then
        // still tells about the revoked signed TX (see below), but only until the operation
        // expires: past that the send is saved as if it could complete, for the refresh to fail
        // it
        // TODO: replace with the operation journal (RGB-Tools/rgb-lib#128)
        let send_cancelled_file = transfer_dir.join(SEND_CANCELLED_FILE);
        if send_cancelled_file.exists() {
            return Err(Error::SendCancelled);
        }
        let mark_send_cancelled = |details: &str| {
            if let Err(e) = atomic_write(&send_cancelled_file, details.as_bytes()) {
                warn!(self.logger(), "Cannot mark the send as cancelled: {e}");
            }
        };

        // extract the signed transaction (needed for its hash and, for donations, to embed it)
        let tx = signed_psbt
            .clone()
            .extract_tx()
            .map_err(InternalError::from)?;
        let tx_bytes = bdk_wallet::bitcoin::consensus::encode::serialize(&tx);
        let signed_tx_hash_raw = sha256_digest(&tx_bytes);
        let signed_tx_hash = hex::encode(signed_tx_hash_raw);

        // for donations, embed the signed transaction in the consignment so also the recipient can
        // broadcast it
        if info_contents.donation {
            fascia.update_witness_tx(tx.clone());
        }

        // an earlier attempt to end the send may have registered the hash of its consignments on
        // the sender proxy and posted them, so they are kept. The ones created before any such
        // attempt (see create_consignments) are generated again: for a donation they lack the
        // signed TX
        let keep_consignments = self.send_end_attempted(&transfer_dir);
        self.gen_consignments(
            txn,
            &fascia,
            &info_contents.transfers,
            &transfer_dir,
            keep_consignments,
        )?;

        // only the TX is needed to broadcast it. This also tells that this attempt has generated
        // the consignments (see send_end_attempted), so it comes before handing them out
        atomic_write(
            &transfer_dir.join(SIGNED_TX_FILE),
            hex::encode(&tx_bytes).as_bytes(),
        )?;

        // sender operation key (one per operation, shared across all recipients)
        let seed: [u8; 32] = info_contents
            .operation_secret_key
            .clone()
            .and_then(|s| s.try_into().ok())
            .ok_or_else(|| Error::Internal {
                details: s!("missing operation secret key"),
            })?;
        let sender_sk = ed25519_from_seed(&seed);
        let sender_pubkey_hex = hex::encode(sender_sk.verifying_key().to_bytes());
        // only needed by proxy recipients (checked by send_begin), absent for an all-out-of-band send
        let sender_transport_endpoint = info_contents.sender_transport_endpoint.clone();

        let total_recipients: usize = info_contents
            .transfers
            .values()
            .map(|t| t.recipients.len())
            .sum();
        let batch = total_recipients > 1;

        let consignment_hashes = self.consignment_hashes(&transfer_dir, &info_contents)?;

        // ACK preparation on the sender's own proxy (non-donation only, and only when at least one
        // recipient uses a proxy), before posting consignments
        let has_proxy_recipients = info_contents.transfers.values().any(|t| {
            t.recipients
                .iter()
                .any(|r| !r.transport_endpoints.is_empty())
        });
        // expiration plus the sender proxy retention grace, until which recipients may still
        // obtain and broadcast the signed TX (v1.0-changes-spec.md 6.2)
        let mut broadcast_deadline = None;
        // whether the operation was registered earlier and has expired since, so there is nothing
        // left to post
        let mut operation_expired = false;
        // the sender proxy and the transfer IDs of the operation once registered there, from
        // when a recipient getting its consignment can obtain the signed TX
        let mut registration = None;
        // whether the sender proxy knew the operation already, i.e. it was registered by an
        // earlier attempt to end the send, which may have posted its consignments
        let mut registered_earlier = false;
        if !info_contents.donation && has_proxy_recipients {
            let mut transfer_data: HashMap<String, AckTransferData> = HashMap::new();
            for (asset_id, info_asset) in &info_contents.transfers {
                let consignment_hash = consignment_hashes[asset_id].clone();
                for recipient in &info_asset.recipients {
                    // out-of-band recipients never contact the sender proxy (their ACK and the
                    // signed TX are exchanged out-of-band), so they are not registered there
                    if recipient.transport_endpoints.is_empty() {
                        continue;
                    }
                    let vk = verifying_key_from_bytes(&recipient.public_key)?;
                    let derived = derive_shared(&sender_sk, &vk)?;
                    let enc_tx = encrypt_blob(&tx_bytes, &derived.sym_key, &signed_tx_hash_raw)?;
                    let (_, transfer_id) = recipient.proxy_ids(&sender_pubkey_hex);
                    transfer_data.insert(
                        transfer_id,
                        AckTransferData {
                            recipient_pk: hex::encode(&recipient.public_key),
                            consignment_hash: consignment_hash.clone(),
                            signed_tx: general_purpose::STANDARD.encode(&enc_tx),
                        },
                    );
                }
            }
            // a send with a counterparty always has an expiration (required by the public API)
            let expiration = info_contents
                .expiration_timestamp
                .ok_or_else(|| Error::Internal {
                    details: s!("missing expiration"),
                })?;
            let sender_transport_endpoint =
                sender_transport_endpoint
                    .as_deref()
                    .ok_or_else(|| Error::Internal {
                        details: s!("missing sender transport endpoint"),
                    })?;
            let sender_proxy_url =
                self.convert_transport_endpoint_url(sender_transport_endpoint)?;
            let retention_grace = sender_proxy_retention_grace(&sender_proxy_url)?;
            broadcast_deadline = Some(expiration.saturating_add(i64::from(retention_grace)));
            let proxy_client = ProxyClient::new(&sender_proxy_url)?;
            let transfer_ids: Vec<String> = transfer_data.keys().cloned().collect();
            let expiration = expiration.to_string();
            // only needed by proxies with proxy-level authentication enabled
            let signature = self.online_data().as_ref().and_then(|online_data| {
                online_data.proxy_auth_signature(
                    &sender_proxy_url,
                    &prepare_ack_auth_message(
                        &sender_pubkey_hex,
                        &expiration,
                        &signed_tx_hash,
                        &transfer_data,
                    ),
                )
            });
            let res = proxy_client.prepare_ack(
                transfer_data,
                &expiration,
                &signed_tx_hash,
                &sender_pubkey_hex,
                signature,
            )?;
            if let Some(err) = res.error {
                match map_proxy_error(err) {
                    // the signed TX of the operation was revoked (ACK clean) and is supplied again
                    // here, which the sender proxy refuses. This is not a real conflict: signed_tx
                    // is deterministic (given the same tx bytes and keys) and every other field
                    // still matches what's registered
                    //
                    // in a wallet sharing its operations another wallet (e.g. a multisig
                    // cosigner) revoked it, while this one still has the operation to complete.
                    // These wallets don't revoke it after a post error, so that's the other
                    // wallet deliberately failing the transfer (fail_transfers), which is
                    // expected: this one goes on posting the consignment(s) and updating its
                    // local state
                    Error::SignedTxCleared if self.shares_operations() => {}
                    // a wallet not sharing its operations revoked it itself, after a post error
                    // at an earlier attempt to end the send, which returned that error: the
                    // operation can no longer complete, so it's not saved as if it could and the
                    // caller is told that the send was cancelled. That attempt didn't get to
                    // mark the send as cancelled, or the mark has been lost since
                    e @ Error::SignedTxCleared => {
                        mark_send_cancelled(&e.to_string());
                        return Err(Error::SendCancelled);
                    }
                    // the operation has expired: if it was registered earlier (by this wallet
                    // before a crash, or by another multisig cosigner) only the local state is
                    // left to update, from which the refresh settles or fails the operation,
                    // otherwise it can no longer be started
                    e @ Error::ExpirationInvalid => {
                        if !sender_proxy_knows_operation(&proxy_client, &transfer_ids, &sender_sk)?
                        {
                            return Err(e);
                        }
                        operation_expired = true;
                    }
                    e => return Err(e),
                }
            } else {
                // the sender proxy tells whether it has just registered the operation
                registered_earlier = res.result != Some(true);
            }
            registration = Some((proxy_client, transfer_ids));
        }

        // an expired operation can no longer progress, so its consignments are not posted
        if !operation_expired {
            // whether a recipient may have its consignment. An earlier attempt to end the send
            // may have posted it (e.g. the wallet crashed before saving the operation), which is
            // not considered for a wallet sharing its operations, as such an operation is
            // registered by whichever wallet ends it first and ended again until an attempt
            // saves it: all its posts succeed, or one of them may have reached a recipient
            let mut maybe_delivered = registered_earlier && !self.shares_operations();
            let mut post_all = || -> Result<(), Error> {
                let mut medias = None;
                let mut tokens = None;
                let mut token_medias = None;
                for (asset_id, info_contents_asset) in info_contents.transfers.iter_mut() {
                    let asset = txn.get_asset(asset_id.clone())?.unwrap();
                    let token = match asset.schema {
                        AssetSchema::Uda => {
                            if medias.clone().is_none() {
                                medias = Some(txn.iter_media()?);
                                tokens = Some(txn.iter_tokens()?);
                                token_medias = Some(txn.iter_token_medias()?);
                            }
                            self.get_asset_token(
                                asset.idx,
                                medias.as_ref().unwrap(),
                                tokens.as_ref().unwrap(),
                                token_medias.as_ref().unwrap(),
                            )
                        }
                        AssetSchema::Nia
                        | AssetSchema::Cfa
                        | AssetSchema::Ifa
                        | AssetSchema::Bfa => None,
                    };

                    // post consignment(s) and optional media(s)
                    let asset_transfer_dir = self.get_asset_transfer_dir(&transfer_dir, asset_id);
                    let consignment_hash = consignment_hashes[asset_id].clone();
                    self.post_transfer_data(
                        &mut info_contents_asset.recipients,
                        asset_transfer_dir,
                        self.get_asset_medias(txn, asset.media_idx, token)?,
                        &sender_sk,
                        &sender_pubkey_hex,
                        sender_transport_endpoint.as_deref(),
                        &consignment_hash,
                        batch,
                        &mut maybe_delivered,
                    )?;
                }
                Ok(())
            };
            if let Err(e) = post_all() {
                // a recipient may have the consignment and, through it, the signed TX (embedded
                // in a donation's, released by the sender proxy once ACKed otherwise), so it may
                // broadcast it: dropping the operation would lose track of its inputs and change.
                // It's then saved as if the posts succeeded, for the refresh to settle it if the
                // TX is broadcast or fail it once expired, unless it's known that no recipient
                // can broadcast the TX
                // TODO: replace with the operation journal (RGB-Tools/rgb-lib#128)
                //
                // the sender proxy is asked to revoke the signed TX of a registered operation,
                // even if no post reached a recipient proxy at this attempt to end the send (the
                // signed TX is not to be left there for an operation the wallet gives up on)
                //
                // a wallet sharing its operations doesn't ask for that: the other wallets would
                // not know and the recipients, once they ACK, could no longer obtain the signed
                // TX of an operation that the wallets go on ending. Such a wallet doesn't give up
                // on the operation either, as it ends it again later
                let clean_ack = registration
                    .as_ref()
                    .filter(|_| !self.shares_operations())
                    .map(|(proxy_client, transfer_ids)| {
                        clean_ack_signed(proxy_client, transfer_ids, &sender_sk)
                    });
                match &clean_ack {
                    // the signed TX can no longer be released, so the operation is dropped. The
                    // post error is returned as it is, for the caller to tell what went wrong,
                    // while ending the send again tells that it was cancelled (a new send is
                    // needed)
                    Some(Ok(CleanAckOutcome::Revoked)) => {
                        info!(
                            self.logger(),
                            "Signed TX revoked after a failed post, dropping the send: {e}"
                        );
                        mark_send_cancelled(&e.to_string());
                        return Err(e);
                    }
                    // a recipient has the signed TX
                    Some(Ok(CleanAckOutcome::Released)) => warn!(
                        self.logger(),
                        "Signed TX not revoked after a failed post, as it's been released"
                    ),
                    // the sender proxy knew the operation when this attempt to end the send
                    // began, so it lost it since (e.g. it dropped its data)
                    Some(Ok(CleanAckOutcome::Unknown)) => warn!(
                        self.logger(),
                        "Signed TX not revoked after a failed post, as the sender proxy lost the operation while the send was being ended"
                    ),
                    Some(Err(clean_ack_err)) => warn!(
                        self.logger(),
                        "Signed TX not revoked after a failed post: {clean_ack_err}"
                    ),
                    // the revocation was not asked for
                    None => {}
                }
                // unless a recipient is known to have the signed TX, nothing happened if no
                // recipient can have the consignment, and the send can be ended again
                if !matches!(clean_ack, Some(Ok(CleanAckOutcome::Released))) && !maybe_delivered {
                    return Err(e);
                }
                warn!(
                    self.logger(),
                    "Saving the operation, as a recipient may have its consignment: {e}"
                );
            }
        }

        let sync_tte_used = true;
        let batch_transfer_idx = if info_contents.donation {
            self.finalize_transfer_end(
                txn,
                txid.clone(),
                signed_psbt,
                &info_contents,
                TransferStatus::WaitingConfirmations,
                &consignment_hashes,
                fascia,
                sync_tte_used,
            )?
        } else {
            let batch_transfer_idx = self.update_or_save_transfers(
                txn,
                txid.clone(),
                &info_contents,
                TransferStatus::WaitingCounterparty,
                &consignment_hashes,
                sync_tte_used,
                signed_psbt,
            )?;
            if broadcast_deadline.is_some() {
                let batch_transfer = txn
                    .get_batch_transfers_by_txid(&txid)?
                    .into_iter()
                    .find(|bt| bt.idx == batch_transfer_idx)
                    .expect("batch transfer has just been saved");
                let mut updated: DbBatchTransferActMod = batch_transfer.into();
                updated.broadcast_deadline = ActiveValue::Set(broadcast_deadline);
                txn.update_batch_transfer(&mut updated)?;
            }
            batch_transfer_idx
        };

        // test-only: simulate a wallet crash after the consignment has been posted to
        // the proxy and the transfer has been saved, but before the enclosing DB transaction
        // is committed, so the save is rolled back while the proxy keeps the consignment.
        #[cfg(test)]
        if mock_send_end_crash() {
            return Err(Error::Internal {
                details: s!("simulated wallet crash in send_end"),
            });
        }

        Ok(OperationResult {
            txid,
            batch_transfer_idx,
            entropy: info_contents.entropy,
        })
    }

    fn send_btc_begin_impl(
        &mut self,
        txn: &DbTxn,
        address: String,
        amount: u64,
        fee_rate: u64,
        skip_sync: bool,
        dry_run: bool,
    ) -> Result<Psbt, Error> {
        let fee_rate_checked = self.check_fee_rate(fee_rate)?;

        if !skip_sync {
            self.sync_wallet(
                txn,
                SyncOptions {
                    keychain: SyncKeychain::Vanilla {
                        lookback: self.vanilla_sync_lookback(),
                    },
                    strategy: SyncStrategy::FastSync,
                },
                false,
            )?;
        }

        let script_pubkey = self.get_script_pubkey(&address)?;

        let unspendable = self.get_unspendable_bdk_outpoints(txn)?;
        let change = self.reuses_address(KeychainKind::Internal).then(|| {
            self.get_first_address(KeychainKind::Internal)
                .script_pubkey()
        });

        let mut tx_builder = self.bdk_wallet_mut().build_tx();
        tx_builder
            .unspendable(unspendable)
            .add_recipient(script_pubkey, BdkAmount::from_sat(amount))
            .fee_rate(fee_rate_checked);
        if let Some(change) = change {
            tx_builder.drain_to(change);
        }
        let mut psbt = tx_builder.finish().map_err(|e| match e {
            bdk_wallet::error::CreateTxError::CoinSelection(InsufficientFunds {
                needed,
                available,
            }) => Error::InsufficientBitcoins {
                needed: needed.to_sat(),
                available: available.to_sat(),
            },
            bdk_wallet::error::CreateTxError::OutputBelowDustLimit(_) => {
                Error::OutputBelowDustLimit
            }
            _ => Error::Internal {
                details: e.to_string(),
            },
        })?;
        self.add_non_witness_utxos(&mut psbt);

        if !dry_run {
            self.reserve_vanilla_txos(txn, &psbt, WalletTransactionType::SendBtc)?;
        }

        Ok(psbt)
    }

    fn send_btc_end_impl(&mut self, txn: &DbTxn, signed_psbt: &Psbt) -> Result<String, Error> {
        self.check_vanilla_end(txn, signed_psbt, WalletTransactionType::SendBtc)?;
        let tx = self.broadcast_psbt(txn, signed_psbt)?;
        self.finalize_vanilla_wallet_transaction(txn, signed_psbt, WalletTransactionType::SendBtc)?;
        Ok(tx.compute_txid().to_string())
    }

    fn inflate_begin_impl(
        &mut self,
        txn: &DbTxn,
        asset_id: String,
        inflation_amounts: Vec<u64>,
        fee_rate: u64,
        min_confirmations: u8,
        dry_run: bool,
    ) -> Result<BeginOperationData, Error> {
        let asset = txn.check_asset_exists(asset_id.clone())?;
        let schema = asset.schema;
        self.check_schema_support(&schema)?;
        if !schema.supports_inflation() {
            return Err(Error::UnsupportedInflation {
                asset_schema: schema,
            });
        }

        let known_circulating_supply = asset
            .known_circulating_supply
            .unwrap()
            .parse::<u64>()
            .unwrap();
        let inflation =
            self.get_total_inflation_amount(&inflation_amounts, known_circulating_supply)?;
        if inflation == 0 {
            return Err(Error::NoInflationAmounts);
        }

        let (fee_rate_checked, unspents, input_unspents, mut stock) =
            self.get_transfer_begin_data(txn, fee_rate)?;

        let assignments_needed = AssignmentsCollection {
            inflation,
            ..Default::default()
        };
        let asset_spend = self.select_rgb_inputs(
            asset_id.clone(),
            &assignments_needed,
            input_unspents.clone(),
            &mut SelectedInputs::default(),
            Self::max_input_allocations(&TypeOfTransition::Inflate),
        )?;

        let chainnet: ChainNet = self.bitcoin_network().into();
        let amount_sat = asset_spend.input_btc_amt / inflation_amounts.len() as u64;
        let dust = self
            .bdk_wallet()
            .public_descriptor(KeychainKind::External)
            .dust_value()
            .to_sat();
        let amount_sat = max(amount_sat, dust);
        let mut local_recipients = vec![];
        let mut witness_recipients: Vec<(ScriptBuf, u64)> = vec![];
        for (idx, amt) in inflation_amounts.iter().enumerate() {
            let script_pubkey = self
                .get_new_addresses(KeychainKind::External, 1)?
                .script_pubkey();
            let beneficiary = beneficiary_from_script_buf(script_pubkey.clone());
            let beneficiary = XChainNet::with(chainnet, beneficiary);
            let recipient_id = beneficiary.to_string();
            witness_recipients.push((script_pubkey, amount_sat));
            let vout = idx as u32 + 1; // start from 1 because of OP_RETURN
            local_recipients.push(LocalRecipient {
                recipient_id,
                local_recipient_data: LocalRecipientData::Witness(LocalWitnessData {
                    amount_sat,
                    blinding: None,
                    vout,
                }),
                assignment: Assignment::Fungible(*amt),
                transport_endpoints: vec![],
                public_key: vec![],
                encryption: Encryption::Unsupported,
                invoice_expiration: None,
            })
        }

        let contract_id = ContractId::from_str(&asset_id).expect("invalid contract ID");
        let asset_info = AssetInfo {
            contract_id,
            schema,
        };
        let transfer_info = InfoAssetTransfer {
            asset_info,
            recipients: local_recipients.clone(),
            asset_spend: asset_spend.clone(),
            change: AssignmentsCollection::default(),
            original_assignments_needed: assignments_needed.clone(),
            assignments_needed,
            assignments_spent: HashMap::new(),
            change_destinations: vec![],
            main_transition: MainTransition::Inflate,
            beneficiaries_blinded: vec![],
            beneficiaries_witness: vec![],
        };
        let receive_ids: Vec<String> = local_recipients
            .iter()
            .map(|lr| lr.recipient_id.clone())
            .collect();
        Self::check_recipient_ids_unique(&receive_ids)?;

        self.prepare_single_asset_psbt(
            txn,
            transfer_info,
            unspents,
            &input_unspents,
            &witness_recipients,
            fee_rate_checked,
            min_confirmations,
            None,
            None,
            &mut stock,
            dry_run,
        )
    }

    /// Check that the operation of the given signed PSBT can still be ended. An operation saved by
    /// its begin is ended (e.g. again, retried after a crash) only while it's still initiated: one
    /// that has failed or progressed must not be broadcast again nor have its status brought back.
    fn check_end_initiated(&self, txn: &DbTxn, signed_psbt: &Psbt) -> Result<(), Error> {
        let txid = signed_psbt.unsigned_tx.compute_txid().to_string();
        if let Some(existing) = txn
            .get_batch_transfers_by_txid(&txid)?
            .into_iter()
            .find(|batch_transfer| !batch_transfer.incoming)
            && existing.status != TransferStatus::Initiated
        {
            return Err(Error::CannotEndTransfer { txid });
        }
        Ok(())
    }

    fn inflate_end_impl(
        &mut self,
        txn: &DbTxn,
        signed_psbt: &Psbt,
    ) -> Result<OperationResult, Error> {
        self.check_end_initiated(txn, signed_psbt)?;
        let (txid, _transfer_dir, info_contents, fascia) =
            self.get_transfer_end_data(signed_psbt)?;

        // the data must be of this operation: another one would be completed skipping its checks
        // and steps
        if !info_contents.is_operation(&TypeOfTransition::Inflate) {
            return Err(Error::WrongOperation { txid });
        }

        // an inflation produces no consignment
        let batch_transfer_idx = self.finalize_transfer_end(
            txn,
            txid.clone(),
            signed_psbt,
            &info_contents,
            TransferStatus::WaitingConfirmations,
            &HashMap::new(),
            fascia,
            false,
        )?;

        let (asset_id, transfer_info) = info_contents.transfers.into_iter().next().unwrap();
        let inflation = transfer_info.original_assignments_needed.inflation;
        let db_asset = txn.get_asset(asset_id).unwrap().unwrap();
        let known_circulating_supply = db_asset
            .known_circulating_supply
            .as_ref()
            .unwrap()
            .parse::<u64>()
            .expect("DB should contain a valid known circulating supply");
        let updated_known_circulating_supply = known_circulating_supply
            .checked_add(inflation)
            .expect("known circulating supply plus inflation cannot exceed u64::MAX");
        let mut updated_asset: DbAssetActMod = db_asset.into();
        updated_asset.known_circulating_supply =
            ActiveValue::Set(Some(updated_known_circulating_supply.to_string()));
        txn.update_asset(&mut updated_asset)?;

        Ok(OperationResult {
            txid,
            batch_transfer_idx,
            entropy: info_contents.entropy,
        })
    }

    /// Prepare the PSBT of an operation that pays no one (a burn or a link), spending the
    /// `assignments_needed` of `asset` with the `main_transition`.
    ///
    /// The operation assigns nothing to anyone, so it gets no recipient output and records no
    /// recipient: a random ID names its transfer directory until the TXID replaces it, and the
    /// transfer row recording the operation is saved on its own.
    #[allow(clippy::too_many_arguments)]
    fn begin_without_recipient_impl(
        &mut self,
        txn: &DbTxn,
        asset: DbAsset,
        assignments_needed: AssignmentsCollection,
        main_transition: MainTransition,
        fee_rate: u64,
        min_confirmations: u8,
        dry_run: bool,
    ) -> Result<BeginOperationData, Error> {
        let (fee_rate_checked, unspents, input_unspents, mut stock) =
            self.get_transfer_begin_data(txn, fee_rate)?;

        let asset_spend = self.select_rgb_inputs(
            asset.id.clone(),
            &assignments_needed,
            input_unspents.clone(),
            &mut SelectedInputs::default(),
            Self::max_input_allocations(&main_transition.transition_type()),
        )?;

        let contract_id = ContractId::from_str(&asset.id).expect("invalid contract ID");
        let asset_info = AssetInfo {
            contract_id,
            schema: asset.schema,
        };
        let transfer_info = InfoAssetTransfer {
            asset_info,
            recipients: vec![],
            asset_spend,
            change: AssignmentsCollection::default(),
            original_assignments_needed: assignments_needed.clone(),
            assignments_needed,
            assignments_spent: HashMap::new(),
            change_destinations: vec![],
            main_transition,
            beneficiaries_blinded: vec![],
            beneficiaries_witness: vec![],
        };

        self.prepare_single_asset_psbt(
            txn,
            transfer_info,
            unspents,
            &input_unspents,
            &vec![],
            fee_rate_checked,
            min_confirmations,
            None,
            None,
            &mut stock,
            dry_run,
        )
    }

    /// Complete an operation that pays no one (a burn or a link) with the `main_transition`,
    /// broadcasting the `signed_psbt`.
    ///
    /// The consignment proving the operation is not posted anywhere, as there's no recipient, and
    /// is only made available on disk (see the `consignment_path` of the operation).
    fn end_without_recipient_impl(
        &mut self,
        txn: &DbTxn,
        signed_psbt: &Psbt,
        main_transition: TypeOfTransition,
    ) -> Result<(OperationResult, InfoBatchTransfer), Error> {
        self.check_end_initiated(txn, signed_psbt)?;
        let (txid, transfer_dir, info_contents, mut fascia) =
            self.get_transfer_end_data(signed_psbt)?;

        // the data must be of this operation: another one would be completed skipping its checks
        // and steps
        if !info_contents.is_operation(&main_transition) {
            return Err(Error::WrongOperation { txid });
        }

        // embed the signed transaction, then generate the consignment proving the operation
        let tx = signed_psbt
            .clone()
            .extract_tx()
            .map_err(InternalError::from)?;
        fascia.update_witness_tx(tx);
        self.gen_consignments(txn, &fascia, &info_contents.transfers, &transfer_dir, false)?;
        let consignment_hashes = self.consignment_hashes(&transfer_dir, &info_contents)?;

        let batch_transfer_idx = self.finalize_transfer_end(
            txn,
            txid.clone(),
            signed_psbt,
            &info_contents,
            TransferStatus::WaitingConfirmations,
            &consignment_hashes,
            fascia,
            false,
        )?;

        let res = OperationResult {
            txid,
            batch_transfer_idx,
            entropy: info_contents.entropy,
        };
        Ok((res, info_contents))
    }

    fn burn_begin_impl(
        &mut self,
        txn: &DbTxn,
        asset_id: String,
        amount: u64,
        burn_reason: Option<String>,
        fee_rate: u64,
        min_confirmations: u8,
        dry_run: bool,
    ) -> Result<BeginOperationData, Error> {
        let asset = txn.check_asset_exists(asset_id)?;
        let schema = asset.schema;
        self.check_schema_support(&schema)?;
        if !schema.supports_burn() {
            return Err(Error::UnsupportedBurn {
                asset_schema: schema,
            });
        }

        if amount == 0 {
            return Err(Error::NoBurnAmount);
        }

        let burn_reason = burn_reason
            .map(|reason| self.check_burn_reason(reason))
            .transpose()?;

        let assignments_needed = AssignmentsCollection {
            fungible: amount,
            ..Default::default()
        };
        self.begin_without_recipient_impl(
            txn,
            asset,
            assignments_needed,
            MainTransition::Burn { burn_reason },
            fee_rate,
            min_confirmations,
            dry_run,
        )
    }

    fn burn_end_impl(&mut self, txn: &DbTxn, signed_psbt: &Psbt) -> Result<OperationResult, Error> {
        let (res, _) = self.end_without_recipient_impl(txn, signed_psbt, TypeOfTransition::Burn)?;
        Ok(res)
    }

    fn link_begin_impl(
        &mut self,
        txn: &DbTxn,
        asset_id: String,
        linked_to_contract: String,
        fee_rate: u64,
        min_confirmations: u8,
        skip_contract_checks: bool,
        dry_run: bool,
    ) -> Result<BeginOperationData, Error> {
        let asset = txn.check_asset_exists(asset_id)?;
        let schema = asset.schema;
        self.check_schema_support(&schema)?;
        if !schema.supports_link() {
            return Err(Error::UnsupportedLink {
                asset_schema: schema,
            });
        }

        let linked_to_contract =
            ContractId::from_str(&linked_to_contract).map_err(|_| Error::InvalidContractId {
                contract_id: linked_to_contract,
            })?;
        // the link right can be spent only once, linking the asset to itself would waste it
        if linked_to_contract.to_string() == asset.id {
            return Err(Error::CannotLinkToItself);
        }
        if !skip_contract_checks {
            self.check_linked_to_contract(txn, &linked_to_contract, &asset.id)?;
        }

        let assignments_needed = AssignmentsCollection {
            link: true,
            ..Default::default()
        };
        self.begin_without_recipient_impl(
            txn,
            asset,
            assignments_needed,
            MainTransition::Link { linked_to_contract },
            fee_rate,
            min_confirmations,
            dry_run,
        )
    }

    fn link_end_impl(&mut self, txn: &DbTxn, signed_psbt: &Psbt) -> Result<OperationResult, Error> {
        let (res, info_contents) =
            self.end_without_recipient_impl(txn, signed_psbt, TypeOfTransition::Link)?;

        // the link transition assigns nothing, so no consignment of a later operation carries
        // it: the link is known only to this wallet, which records it once broadcast
        for (asset_id, transfer_info) in &info_contents.transfers {
            if let MainTransition::Link { linked_to_contract } = transfer_info.main_transition {
                let mut asset: DbAssetActMod = txn.check_asset_exists(asset_id.clone())?.into();
                asset.linked_to_contract = ActiveValue::Set(Some(linked_to_contract.to_string()));
                txn.update_asset(&mut asset)?;
            }
        }

        Ok(res)
    }

    /// The EVM RPC client for the chain the bridge of the given BFA contract lives on, along with
    /// the contract's bridge location.
    fn evm_client_for_contract(
        &self,
        stock: &RgbStock<'_>,
        contract_id: ContractId,
    ) -> Result<(EvmClient, BridgeLocation), Error> {
        let bridge_location = stock
            .contract_wrapper::<BridgedFungibleAsset>(contract_id)?
            .bridge_location();
        let BridgeLocation::Evm(EvmContract { chain_id, .. }) = &bridge_location;
        let evm_client = self.evm_client_for_chain(*chain_id)?;
        Ok((evm_client, bridge_location))
    }

    /// The EVM RPC client configured for the chain with the given `chain_id`.
    ///
    /// The endpoint is not asked which chain it is on here: going online checks that for every
    /// configured endpoint (see `check_evm_chains`), and the configuration can only be changed by
    /// going online again, so a client is only built for an endpoint that answered with this
    /// chain ID. An endpoint that starts serving another chain while the wallet is online needs
    /// the wallet to go online again, as a check before each call wouldn't catch it either: the
    /// check and the call it guards are separate requests.
    fn evm_client_for_chain(&self, chain_id: u64) -> Result<EvmClient, Error> {
        let Some(evm_rpc_url) = self.evm_rpc_url(chain_id) else {
            error!(
                self.logger(),
                "No EVM RPC URL configured for chain ID {chain_id}"
            );
            return Err(Error::NoEvmRpcUrl { chain_id });
        };
        EvmClient::new(evm_rpc_url)
    }

    fn mint_begin_impl(
        &mut self,
        txn: &DbTxn,
        asset_id: String,
        recipient: Recipient,
        before_block: u64,
        fee_rate: u64,
        min_confirmations: u8,
        sender_transport_endpoint: String,
    ) -> Result<BeginOperationData, Error> {
        let asset = txn.check_asset_exists(asset_id.clone())?;
        let schema = asset.schema;
        self.check_schema_support(&schema)?;
        if !schema.supports_mint() {
            return Err(Error::UnsupportedMint {
                asset_schema: schema,
            });
        }

        match recipient.assignment {
            Assignment::Fungible(_) => {}
            _ => return Err(Error::InvalidAssignment),
        };

        let operation_sk = gen_ed25519();
        let operation_secret_key = operation_sk.to_bytes().to_vec();

        let (fee_rate_checked, unspents, input_unspents, mut stock) =
            self.get_transfer_begin_data(txn, fee_rate)?;

        // refuse to spend the last mint right to avoid leaving the wallet unable to mint
        let mint_rights = input_unspents
            .iter()
            .flat_map(|u| &u.rgb_allocations)
            .filter(|a| {
                a.asset_id.as_ref() == Some(&asset_id)
                    && a.status.settled()
                    && a.assignment == Assignment::MintRight
            })
            .count();
        if mint_rights == 1 {
            return Err(Error::LastMintRight);
        }

        let assignments_needed = AssignmentsCollection {
            mint: 1,
            ..Default::default()
        };
        let asset_spend = self.select_rgb_inputs(
            asset_id.clone(),
            &assignments_needed,
            input_unspents.clone(),
            &mut SelectedInputs::default(),
            Self::max_input_allocations(&TypeOfTransition::Mint),
        )?;

        let mut local_recipients = vec![];

        let chainnet: ChainNet = self.bitcoin_network().into();
        let mut witness_recipients: Vec<(ScriptBuf, u64)> = vec![];
        // a mint recipient is always a proxy one
        if recipient.transport_endpoints.is_empty() {
            return Err(Error::InvalidTransportEndpoints {
                details: s!("no valid transport endpoints"),
            });
        }
        let now_ts = now().unix_timestamp();
        let (local_recipient, witness_output) =
            self.parse_recipient(&recipient, schema, chainnet, 1, &operation_sk, now_ts, true)?;
        witness_recipients.extend(witness_output);
        local_recipients.push(local_recipient);
        Self::check_recipients_transport_endpoints(&mut local_recipients)?;

        // the lock commits to this operation's ID, so it can only be included after the latest
        // external chain block: refuse a block to commit to (see RGB_METADATA_BEFORE_BLOCK)
        // leaving no block before it for the lock, closer than configured (leaving the lock too
        // little time, see EvmChain::min_mint_lock_blocks) or further (as recipients refuse such
        // mints, see EvmChain::max_mint_lock_blocks). This block is the mint's only
        // expiration: no timestamp is involved, as the recipient has no expiration and a mint is
        // never registered on the sender proxy. The latest block is taken from an RPC endpoint
        // checked to be on the bridge's chain, the block numbers of another chain being unrelated
        let contract_id = ContractId::from_str(&asset_id).expect("invalid contract ID");
        let (evm_client, bridge_location) = self.evm_client_for_contract(&stock, contract_id)?;
        let BridgeLocation::Evm(EvmContract { chain_id, .. }) = &bridge_location;
        let EvmChain {
            min_mint_lock_blocks,
            max_mint_lock_blocks,
            ..
        } = *self
            .evm_chain(*chain_id)
            .expect("configured along with the EVM RPC URL");
        let latest_block = evm_client.block_number()?;
        if before_block <= latest_block.saturating_add(1) {
            return Err(Error::InvalidBeforeBlock {
                details: format!(
                    "the lock cannot be included before block {before_block}, the latest \
                     external chain block being {latest_block}"
                ),
            });
        }
        if before_block < latest_block.saturating_add(min_mint_lock_blocks) {
            return Err(Error::InvalidBeforeBlock {
                details: format!(
                    "block {before_block} is less than {min_mint_lock_blocks} blocks after the \
                     latest external chain block {latest_block}"
                ),
            });
        }
        if before_block > latest_block.saturating_add(max_mint_lock_blocks) {
            return Err(Error::InvalidBeforeBlock {
                details: format!(
                    "block {before_block} is more than {max_mint_lock_blocks} blocks after the \
                     latest external chain block {latest_block}"
                ),
            });
        }
        debug!(self.logger(), "External chain block bound: {before_block}");

        let asset_info = AssetInfo {
            contract_id,
            schema,
        };
        let transfer_info = InfoAssetTransfer {
            asset_info,
            recipients: local_recipients.clone(),
            asset_spend: asset_spend.clone(),
            change: AssignmentsCollection::default(),
            original_assignments_needed: assignments_needed.clone(),
            assignments_needed,
            assignments_spent: HashMap::new(),
            change_destinations: vec![],
            main_transition: MainTransition::Mint { before_block },
            beneficiaries_blinded: vec![],
            beneficiaries_witness: vec![],
        };
        let receive_ids: Vec<String> = local_recipients
            .iter()
            .map(|lr| lr.recipient_id.clone())
            .collect();
        Self::check_recipient_ids_unique(&receive_ids)?;

        let begin_operation_data = self.prepare_single_asset_psbt(
            txn,
            transfer_info.clone(),
            unspents,
            &input_unspents,
            &witness_recipients,
            fee_rate_checked,
            min_confirmations,
            Some(sender_transport_endpoint.clone()),
            Some(operation_secret_key.clone()),
            &mut stock,
            false,
        )?;

        let (_txid, transfer_dir, info_contents, fascia) =
            self.get_transfer_end_data(&begin_operation_data.psbt)?;

        self.gen_consignments(txn, &fascia, &info_contents.transfers, &transfer_dir, false)?;

        // post consignment(s) and optional media(s)
        let mut post_recipients = transfer_info.recipients.clone();
        let asset_transfer_dir = self.get_asset_transfer_dir(&transfer_dir, &asset_id);
        // The consignment is posted now, before the TX is signed, so the recipient can verify the
        // mint operation (its OpId, seal and amount) before locking funds on the external chain.
        // Since the signed TX doesn't exist yet, the operation cannot be registered on the sender
        // proxy (ack.prepare): a mint recipient doesn't ACK, and the TX is broadcast by
        // mint_end. Once the PSBT is signed before the lock (bridge v2), this can register the
        // operation and follow the regular ACK flow, as send does.
        let sender_pubkey_hex = hex::encode(operation_sk.verifying_key().to_bytes());
        let consignment_hash =
            hash_file(&self.get_send_consignment_path_impl(&asset_transfer_dir))?;
        self.post_transfer_data(
            &mut post_recipients,
            asset_transfer_dir,
            self.get_asset_medias(txn, asset.media_idx, None)?,
            &operation_sk,
            &sender_pubkey_hex,
            Some(&sender_transport_endpoint),
            &consignment_hash,
            false,
            // a recipient cannot complete the mint with the consignment alone (the TX is not
            // signed yet), so whether it may have been delivered doesn't matter on error
            &mut false,
        )?;

        Ok(begin_operation_data)
    }

    /// The details of the mint the given batch transfer data and fascia carry, as its sender:
    /// what its lock on the external chain has to match.
    fn sent_mint(
        &self,
        stock: &RgbStock<'_>,
        info_contents: &InfoBatchTransfer,
        fascia: &Fascia,
    ) -> Result<SentMint, Error> {
        let (transfer_info, before_block) = info_contents
            .transfers
            .values()
            .find_map(|t| match t.main_transition {
                MainTransition::Mint { before_block } => Some((t, before_block)),
                _ => None,
            })
            .ok_or_else(|| Error::Internal {
                details: s!("not a mint transfer"),
            })?;
        let amount = transfer_info
            .recipients
            .iter()
            .map(|r| r.assignment.main_amount())
            .sum::<u64>();
        let contract_id = transfer_info.asset_info.contract_id;
        let opid = fascia
            .bundles()
            .iter()
            .filter(|(id, _)| **id == contract_id)
            .flat_map(|(_, bundle)| bundle.known_transitions.iter())
            .find(|kt| kt.transition.transition_type == TS_MINT)
            .map(|kt| kt.opid)
            .ok_or_else(|| Error::Internal {
                details: s!("mint transition missing from fascia"),
            })?;
        let bridge_location = stock
            .contract_wrapper::<BridgedFungibleAsset>(contract_id)?
            .bridge_location();
        Ok(SentMint {
            contract_id,
            opid,
            lock_id: LockId::with(opid, fascia.witness_id()),
            amount,
            before_block,
            bridge_location,
        })
    }

    /// Whether the given batch transfer is a mint, as its sender until mint_end or as its
    /// recipient once the mint has been checked (and its details saved, see
    /// [`Self::read_received_mint`]), which `fail_transfers` never fails.
    fn is_mint(&self, batch_transfer: &DbBatchTransfer, db_data: &DbData) -> Result<bool, Error> {
        if !batch_transfer.incoming {
            return Ok(Self::is_pending_mint(batch_transfer, db_data));
        }
        let (_, transfer) =
            batch_transfer.get_incoming_transfer(&db_data.asset_transfers, &db_data.transfers)?;
        Ok(transfer.recipient_id.is_some() && self.get_received_mint_path(&transfer).exists())
    }

    /// The circulating supply the bridge contract at `contract` accounts as of the latest block
    /// (see [`EvmClient::circulating_supply`]), if it can be read.
    ///
    /// The supply is only informative: a failure to read it is logged, not reported.
    fn read_bridge_circulating_supply(
        &self,
        evm_client: &EvmClient,
        contract: &EvmAddress,
    ) -> Option<u64> {
        match evm_client.circulating_supply(contract) {
            Ok(Some(supply)) => Some(supply),
            Ok(None) => {
                debug!(
                    self.logger(),
                    "The bridge contract doesn't account the circulating supply"
                );
                None
            }
            Err(e) => {
                warn!(
                    self.logger(),
                    "Cannot read the circulating supply from the bridge contract: {e}"
                );
                None
            }
        }
    }

    /// Set the known circulating supply of the BFA asset with ID `asset_id` to the one read from
    /// its bridge contract (see [`Self::read_bridge_circulating_supply`]), if any.
    ///
    /// The supply read is the latest one, as of a later finalized block, so it replaces the known
    /// one whether higher or lower (tokens being released from the bridge).
    fn update_bfa_known_circulating_supply(
        &self,
        txn: &DbTxn,
        asset_id: String,
        supply: Option<u64>,
    ) -> Result<(), Error> {
        let Some(supply) = supply else {
            return Ok(());
        };
        let db_asset = txn.get_asset(asset_id)?.expect("asset must exist");
        let mut updated_asset: DbAssetActMod = db_asset.into();
        updated_asset.known_circulating_supply = ActiveValue::Set(Some(supply.to_string()));
        txn.update_asset(&mut updated_asset)?;
        Ok(())
    }

    /// Check the bridge contract records a finalized lock matching the mint in the given fascia,
    /// included before the block the mint commits to, erroring with MintLockNotFound if there's
    /// none yet and with MintLockExpired if there never will be. Returns the EVM client used and
    /// the mint.
    fn check_mint_lock(
        &self,
        txn: &DbTxn,
        info_contents: &InfoBatchTransfer,
        fascia: &Fascia,
    ) -> Result<(EvmClient, SentMint), Error> {
        let mint = self.sent_mint(&self.rgb_stock(txn)?, info_contents, fascia)?;
        let BridgeLocation::Evm(EvmContract { chain_id, address }) = &mint.bridge_location;
        let evm_client = self.evm_client_for_chain(*chain_id)?;
        debug!(
            self.logger(),
            "Checking for the lock {} of the mint operation {} at bridge location {:?}",
            mint.lock_id,
            mint.opid,
            mint.bridge_location
        );
        let finalized_block = evm_client.finalized_block_number()?;
        match evm_client.mint_lock_status(
            address,
            &mint.lock_id,
            mint.amount,
            mint.before_block,
            finalized_block,
        )? {
            MintLockStatus::Confirmed => Ok((evm_client, mint)),
            MintLockStatus::Pending => Err(Error::MintLockNotFound {
                opid: mint.opid.to_string(),
            }),
            MintLockStatus::Expired => Err(Error::MintLockExpired {
                opid: mint.opid.to_string(),
                before_block: mint.before_block,
            }),
        }
    }

    /// Fail the given sent mint, not ended yet, if its lock has expired (see check_mint_lock),
    /// releasing its inputs. Returns whether it has been failed.
    fn fail_expired_mint(
        &mut self,
        txn: &DbTxn,
        batch_transfer: &DbBatchTransfer,
    ) -> Result<bool, Error> {
        let txid = batch_transfer
            .txid
            .clone()
            .expect("a pending mint has a TXID");
        let (_, _, info_contents, fascia) = self.get_transfer_end_data_by_txid(txid)?;
        match self.check_mint_lock(txn, &info_contents, &fascia) {
            Err(Error::MintLockExpired { .. }) => {
                info!(self.logger(), "Mint lock expired, failing the transfer");
                self.fail_batch_transfer(txn, batch_transfer)?;
                Ok(true)
            }
            // a lock that's confirmed completes the mint at mint_end, one that's pending may still
            Ok(_) | Err(Error::MintLockNotFound { .. }) => Ok(false),
            Err(e) => Err(e),
        }
    }

    fn mint_end_impl(&mut self, txn: &DbTxn, signed_psbt: &Psbt) -> Result<OperationResult, Error> {
        // a mint ended again (e.g. retried after a crash) is completed only while it's still
        // initiated: one that has failed (which released its inputs) or progressed must not be
        // broadcast or brought back to waiting for confirmations
        self.check_end_initiated(txn, signed_psbt)?;
        let (txid, transfer_dir, info_contents, fascia) =
            self.get_transfer_end_data(signed_psbt)?;

        // the data must be of this operation: another one would be completed skipping its checks
        // and steps
        if !info_contents.is_operation(&TypeOfTransition::Mint) {
            return Err(Error::WrongOperation { txid });
        }

        // a mint expires only once its lock can no longer be included before the block it commits
        // to (no timestamp is involved): an expired one never confirms, so fail it, releasing its
        // inputs (the caller commits the fail along with the error)
        let (evm_client, mint) = match self.check_mint_lock(txn, &info_contents, &fascia) {
            Ok(checked) => checked,
            Err(e) => {
                if let Error::MintLockExpired { .. } = e
                    && let Some(batch_transfer) = txn
                        .get_batch_transfers_by_txid(&txid)?
                        .into_iter()
                        .find(|batch_transfer| !batch_transfer.incoming)
                {
                    info!(self.logger(), "Mint lock expired, failing the transfer");
                    self.fail_batch_transfer(txn, &batch_transfer)?;
                }
                return Err(e);
            }
        };

        // the bridge now accounts the minted amount too
        let BridgeLocation::Evm(EvmContract { address, .. }) = &mint.bridge_location;
        let supply = self.read_bridge_circulating_supply(&evm_client, address);
        self.update_bfa_known_circulating_supply(txn, mint.contract_id.to_string(), supply)?;

        // the consignments were generated (and posted) by mint_begin
        let consignment_hashes = self.consignment_hashes(&transfer_dir, &info_contents)?;
        let batch_transfer_idx = self.finalize_transfer_end(
            txn,
            txid.clone(),
            signed_psbt,
            &info_contents,
            TransferStatus::WaitingConfirmations,
            &consignment_hashes,
            fascia,
            false,
        )?;

        Ok(OperationResult {
            txid,
            batch_transfer_idx,
            entropy: info_contents.entropy,
        })
    }
}

/// Online operations for a wallet.
#[cfg(feature = "_online")]
pub trait RgbWalletOpsOnline: RgbWalletOpsOffline + WalletOnline {
    /// Set the status for eligible transfers to [`TransferStatus::Failed`] and return true if any
    /// transfer has changed.
    ///
    /// An optional `batch_transfer_idx` can be provided to operate on a single batch transfer.
    ///
    /// If a `batch_transfer_idx` is provided and `no_asset_only` is true, transfers with an
    /// associated asset ID will not be failed and instead return an error.
    ///
    /// If no `batch_transfer_idx` is provided, only expired transfers will be failed,
    /// and if `no_asset_only` is true transfers with an associated asset ID will be skipped.
    ///
    /// Transfers are eligible if they remain in a fallible status after a `refresh` has been
    /// performed. A transfer in status [`TransferStatus::WaitingBroadcast`] is an exception: it can
    /// only be failed once it has expired, since the TX may still be broadcast before then. For a
    /// transfer ACKed via the sender proxy this is once its broadcast deadline (the operation
    /// expiration plus the sender proxy retention grace) and a further confirmation margin have
    /// passed.
    ///
    /// An outgoing transfer is considered expired only once its expiration has passed on the
    /// sender proxy's clock as well (a fixed clock skew margin is added), as the proxy may release
    /// its TX until then.
    ///
    /// If refreshing the transfer fails, the error is returned and the transfer is not failed
    /// until it has expired, as the error could be transient. This includes a receive whose TX the
    /// wallet's node refuses for its fee ([`Error::MinFeeNotMet`], [`Error::MaxFeeExceeded`]), as
    /// the TX may still be broadcast elsewhere. The same fee errors don't prevent failing an
    /// outgoing transfer.
    ///
    /// A mint, either sent and not ended yet or received and checked (see
    /// [`get_received_mint`](RgbWalletOpsOffline::get_received_mint)), doesn't expire by a
    /// timestamp but by the external chain block its lock has to be included before: the
    /// recipient fails it at refresh once its lock has expired, while a sent one is failed by this
    /// method (or by `mint_end`) once its lock is found expired, releasing its inputs, and is
    /// never failed before. Without a `batch_transfer_idx`, a sent mint whose lock can't be
    /// checked (e.g. no EVM RPC URL is configured for its chain) is skipped. When a
    /// `batch_transfer_idx` is provided, the signed TX of an outgoing transfer is revoked on the
    /// sender proxy before failing it: if a recipient already obtained it, the transfer cannot be
    /// failed. If the sender proxy no longer knows the operation (e.g.
    /// it lost its data), the transfer can only be failed once its broadcast deadline (its
    /// expiration plus the sender proxy retention grace) has passed on the proxy's clock too, and
    /// only if its TX is not found on-chain: this accepts the residual risk of a recipient that
    /// obtained the TX before the data loss broadcasting it later, which would spend the inputs of
    /// the failed transfer. Ruling that out requires invalidating the TX by spending one of its
    /// inputs, which this method does not do.
    fn fail_transfers(
        &mut self,
        online: Online,
        batch_transfer_idx: Option<i32>,
        no_asset_only: bool,
        skip_sync: bool,
    ) -> Result<bool, Error> {
        info!(
            self.logger(),
            "Failing batch transfer with idx {:?}...", batch_transfer_idx
        );
        self.check_online(online)?;
        let txn = self.database().begin_transaction()?;
        let outcome =
            self.fail_transfers_impl(&txn, batch_transfer_idx, no_asset_only, skip_sync)?;
        if outcome.transfers_changed {
            self.update_backup_info(&txn, false)?;
        }
        self.persist_and_commit(txn)?;
        info!(self.logger(), "Fail transfers completed");
        if outcome.cannot_fail {
            return Err(Error::CannotFailBatchTransfer);
        }
        Ok(outcome.transfers_changed)
    }

    /// Sync the wallet and save new colored UTXOs to the DB.
    ///
    /// Gets [`SyncOptions`] to configure the sync strategy and keychain.
    ///
    /// Callers that want both keychains synced must invoke this method once per keychain.
    fn sync(&mut self, online: Online, options: SyncOptions) -> Result<(), Error> {
        info!(self.logger(), "Syncing...");
        self.check_online(online)?;
        let txn = self.database().begin_transaction()?;
        self.sync_impl(&txn, options)?;
        self.persist_and_commit(txn)?;
        info!(self.logger(), "Sync completed");
        Ok(())
    }

    /// Return the fee estimation in sat/vB for the requested number of `blocks`.
    ///
    /// The `blocks` parameter must be between 1 and 1008.
    fn get_fee_estimation(&self, online: Online, blocks: u16) -> Result<f64, Error> {
        info!(self.logger(), "Getting fee estimation...");
        self.check_online(online)?;
        let estimation = self.get_fee_estimation_impl(blocks)?;
        info!(self.logger(), "Get fee estimation completed");
        Ok(estimation)
    }

    /// List the settled allocations of the asset with the given `asset_id` that its reject list
    /// rejects.
    ///
    /// These allocations can't be sent, but an operation spending their UTXO moves them to change.
    /// Balances still count them. The inputs of an operation waiting for confirmations are left out.
    ///
    /// An asset with no reject list returns an empty list. A reject list that can't be read returns
    /// an error.
    fn list_rejected_allocations(
        &self,
        online: Online,
        asset_id: String,
    ) -> Result<Vec<RejectedAllocation>, Error> {
        info!(
            self.logger(),
            "Listing rejected allocations for asset '{}'...", asset_id
        );
        self.check_online(online)?;
        let txn = self.database().begin_transaction()?;
        let asset = txn.check_asset_exists(asset_id)?;
        let allocations = self.list_rejected_allocations_impl(&txn, asset)?;
        txn.commit()?;
        info!(self.logger(), "List rejected allocations completed");
        Ok(allocations)
    }

    /// Update pending RGB transfers, based on their current status, and return a
    /// [`RefreshResult`].
    ///
    /// An optional `asset_id` can be provided to refresh transfers related to a specific asset.
    ///
    /// Each item in the [`RefreshFilter`] vector defines transfers to be refreshed. Transfers not
    /// matching any provided filter are skipped. If the vector is empty, all transfers are
    /// refreshed.
    ///
    /// Transfers created with the previous proxy protocol, which is not backward compatible, are
    /// failed since they can no longer be completed, unless their TX is found on-chain (in which
    /// case they proceed to wait for confirmations). A transfer waiting for the counterparty's
    /// broadcast is only failed once expired, as the counterparty may still broadcast until then.
    ///
    /// An outgoing transfer whose sender proxy no longer knows the operation, or serves an ACK with
    /// an invalid or missing signature (the refresh then reports [`Error::InvalidContentSignature`]
    /// for it), is failed once its broadcast deadline (its expiration plus the sender proxy
    /// retention grace) has passed on the proxy's clock as well (a fixed clock skew margin is
    /// added), unless its TX is found on-chain first, in which case it proceeds to wait for
    /// confirmations. While waiting, the refresh reports [`Error::OperationNotFound`] for a
    /// transfer the proxy no longer knows. This accepts the residual risk of a recipient that
    /// obtained the TX broadcasting it later.
    ///
    /// An incoming transfer whose signed TX is released via the sender proxy is NACKed if the
    /// sender proxy retention grace is shorter than a minimum (1 day). Its TX is broadcast as soon
    /// as it's obtained and again, if missing, until the broadcast deadline; if the TX is not
    /// confirmed once the broadcast deadline and a further confirmation margin (1 day) have passed,
    /// the transfer is failed.
    fn refresh(
        &mut self,
        online: Online,
        asset_id: Option<String>,
        filter: Vec<RefreshFilter>,
        skip_sync: bool,
    ) -> Result<RefreshResult, Error> {
        info!(self.logger(), "Refreshing asset {:?}...", asset_id);
        self.check_online(online)?;
        let txn = self.database().begin_transaction()?;
        if let Some(aid) = &asset_id {
            txn.check_asset_exists(aid.clone())?;
        }
        let res = self.refresh_impl(&txn, asset_id, filter, skip_sync)?;
        if res.transfers_changed() {
            self.update_backup_info(&txn, false)?;
        }
        self.persist_and_commit(txn)?;
        info!(self.logger(), "Refresh completed");
        Ok(res)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proxy_error(code: i64) -> JsonRpcError {
        JsonRpcError {
            code,
            message: s!("msg"),
            data: None,
        }
    }

    // the sender proxy's ack.clean response decides whether a deliberate fail can proceed
    #[test]
    fn clean_ack_outcome_decisions() {
        // the signed TXs were revoked
        assert_matches!(clean_ack_outcome(None).unwrap(), CleanAckOutcome::Revoked);
        // the proxy never had or no longer has the operation
        assert_matches!(
            clean_ack_outcome(Some(proxy_error(-104))).unwrap(),
            CleanAckOutcome::Unknown
        );
        // all the recipients already ACKed (-107): the TX may be in a recipient's hands
        assert_matches!(
            clean_ack_outcome(Some(proxy_error(-107))).unwrap(),
            CleanAckOutcome::Released
        );
        // any other response is surfaced rather than read as "nothing to revoke": a rejected
        // signature, or an error this version doesn't know (e.g. -500 from a proxy with a
        // different error set)
        assert_matches!(
            clean_ack_outcome(Some(proxy_error(-502))).unwrap_err(),
            Error::InvalidEndpointAuthSignature
        );
        assert_matches!(
            clean_ack_outcome(Some(proxy_error(-500))).unwrap_err(),
            Error::Proxy { .. }
        );
    }

    // only a lost operation is tolerated when polling ack.get
    #[test]
    fn check_get_ack_error_decisions() {
        assert!(check_get_ack_error(proxy_error(-104)).is_ok());
        assert_matches!(
            check_get_ack_error(proxy_error(-502)).unwrap_err(),
            Error::InvalidEndpointAuthSignature
        );
        assert_matches!(
            check_get_ack_error(proxy_error(-500)).unwrap_err(),
            Error::Proxy { .. }
        );
        // not a valid answer to ack.get: not to be mistaken for a batch settled as untrusted
        assert_matches!(
            check_get_ack_error(proxy_error(-503)).unwrap_err(),
            Error::Proxy { .. }
        );
    }

    fn batch_transfer(
        status: TransferStatus,
        expiration: Option<i64>,
        broadcast_deadline: Option<i64>,
    ) -> DbBatchTransfer {
        DbBatchTransfer {
            idx: 1,
            txid: None,
            status,
            created_at: 0,
            updated_at: 0,
            expiration,
            min_confirmations: 1,
            incoming: true,
            operation_secret_key: None,
            broadcast_deadline,
            retention_deadline: None,
        }
    }

    // the `expires_at` of an `ack.post` response comes from the sender proxy, which the sender
    // picks, so the deadline computed from it must not depend on the proxy being honest
    #[test]
    fn broadcast_deadline_refuses_untrusted_expirations() {
        let grace = MIN_SENDER_RETENTION_GRACE_SECS;
        let invoice_expiration = now().unix_timestamp() + 86400;
        let deadline = |expires_at: Option<&str>| {
            broadcast_deadline(expires_at, grace, Some(invoice_expiration))
        };

        // an expiration compliant with the invoice gives the deadline
        let expiration = invoice_expiration - i64::from(invoice_expiration_margin());
        assert_eq!(
            deadline(Some(&expiration.to_string())),
            Some(expiration + i64::from(grace))
        );

        // an expiration beyond the invoice one gives none: a far future deadline would make the
        // margins added to it by the deadline checks overflow, panicking on every refresh, and
        // the transfer could never be failed
        for expiration in [
            i64::MAX,
            i64::MAX - i64::from(grace),
            i64::MAX - i64::from(grace) - i64::from(CONFIRMATION_MARGIN_SECS),
            invoice_expiration + 1,
        ] {
            let refused = deadline(Some(&expiration.to_string()));
            assert_eq!(refused, None, "expiration {expiration} was not refused");
        }

        // an expiration already passed gives none as well, instead of a deadline that would fail
        // the transfer before its TX can be broadcast, and so do a missing or unparsable one
        for expires_at in [Some("-1"), Some("0"), Some("sooner or later"), None] {
            assert_eq!(deadline(expires_at), None, "{expires_at:?} was not refused");
        }

        // with no invoice expiration to bound it (e.g. a mint, whose TX the sender broadcasts)
        // there is no deadline either
        let expiration = (now().unix_timestamp() + 1).to_string();
        assert_eq!(broadcast_deadline(Some(&expiration), grace, None), None);
    }

    // a deadline saved by an older version from a hostile `expires_at` must not panic the checks
    // adding their margins to it, which would leave the transfer impossible to refresh or fail
    #[test]
    fn deadline_checks_tolerate_a_saved_hostile_deadline() {
        let now = now().unix_timestamp();
        let transfer = batch_transfer(
            TransferStatus::WaitingBroadcast,
            Some(now + 86400),
            Some(i64::MAX),
        );
        assert!(!broadcast_deadline_passed_beyond_skew_margin(&transfer));
        assert!(!confirmation_deadline_passed(&transfer));
        assert!(!incoming_expired(&transfer, now));

        // same for the expiration, which the skew margin is added to
        let transfer = batch_transfer(TransferStatus::WaitingCounterparty, Some(i64::MAX), None);
        assert!(!broadcast_deadline_passed_beyond_skew_margin(&transfer));
        assert!(!expired_beyond_skew_margin(&transfer));
        assert!(!incoming_expired(&transfer, now));
    }

    #[test]
    fn received_matches_requested() {
        let check = |requested: Assignment, policy, received: Assignment| {
            Wallet::received_matches_requested(&requested, policy, &received)
        };

        // amounts
        for (received, whatever, exact, at_least) in [
            (65, true, false, false),
            (66, true, true, true),
            (67, true, false, true),
        ] {
            for assignment in [
                Assignment::Fungible as fn(u64) -> Assignment,
                Assignment::InflationRight,
            ] {
                let requested = assignment(66);
                let received = assignment(received);
                assert_eq!(
                    check(
                        requested.clone(),
                        ReceiveAmountPolicy::Whatever,
                        received.clone()
                    ),
                    whatever
                );
                assert_eq!(
                    check(
                        requested.clone(),
                        ReceiveAmountPolicy::Exact,
                        received.clone()
                    ),
                    exact
                );
                assert_eq!(
                    check(requested, ReceiveAmountPolicy::AtLeast, received),
                    at_least
                );
            }
        }

        // no requested amount accepts any amount
        for policy in [
            ReceiveAmountPolicy::Whatever,
            ReceiveAmountPolicy::Exact,
            ReceiveAmountPolicy::AtLeast,
        ] {
            assert!(check(
                Assignment::Fungible(0),
                policy,
                Assignment::Fungible(1)
            ));
        }

        // a received assignment of a type different from the requested one is refused, regardless
        // of the policy and of the amount
        for policy in [
            ReceiveAmountPolicy::Whatever,
            ReceiveAmountPolicy::Exact,
            ReceiveAmountPolicy::AtLeast,
        ] {
            assert!(!check(
                Assignment::Fungible(66),
                policy,
                Assignment::InflationRight(66)
            ));
            assert!(!check(
                Assignment::Fungible(66),
                policy,
                Assignment::NonFungible
            ));
            assert!(!check(
                Assignment::InflationRight(5),
                policy,
                Assignment::Fungible(5)
            ));
            assert!(!check(
                Assignment::NonFungible,
                policy,
                Assignment::Fungible(1)
            ));
        }

        // same type without an amount is accepted
        assert!(check(
            Assignment::NonFungible,
            ReceiveAmountPolicy::Whatever,
            Assignment::NonFungible
        ));
    }
}
