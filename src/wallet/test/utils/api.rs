use super::*;

// a refresh that keeps changing transfers forever would be a bug: stop and report it
#[cfg(feature = "electrum")]
const MAX_REFRESH_PASSES: u8 = 20;

// singlesig party without an online handle (for offline-only test APIs)
pub(crate) struct OfflineSinglesigParty {
    pub(crate) wallet: Wallet,
}

// singlesig party (allows uniform access to some functionality via SigParty trait)
#[cfg(feature = "_online")]
pub(crate) struct SinglesigParty {
    pub(crate) wallet: Wallet,
    pub(crate) online: Online,
}

// convenience macro to instantiate OfflineSinglesigParty
macro_rules! offline_party {
    ($wallet:expr) => {
        OfflineSinglesigParty { wallet: $wallet }
    };
}

// convenience macro to instantiate SinglesigParty
#[cfg(feature = "_online")]
macro_rules! party {
    ($wallet:expr, $online:expr) => {
        SinglesigParty {
            wallet: $wallet,
            online: $online,
        }
    };
}

/// A transfer to wait on, identified by the recipient ID of a receive or the TXID of a send.
#[cfg(feature = "electrum")]
#[derive(Debug)]
pub(crate) enum TransferRef<'a> {
    Recipient(&'a str),
    Sender(&'a str),
}

// convenience trait to allow uniform access to offline functionality from all parties
pub(crate) trait OfflineSigParty {
    type W: RgbWalletOpsOffline;

    fn wlt(&self) -> &Self::W;

    fn wlt_mut(&mut self) -> &mut Self::W;

    /// Status of the receive transfer with the given recipient ID.
    #[cfg(feature = "electrum")]
    fn transfer_status_recipient(&self, recipient_id: &str) -> TransferStatus {
        let transfers = self.db_transfers();
        let mut recipient_transfers = transfers
            .iter()
            .filter(|t| t.recipient_id.as_deref() == Some(recipient_id));
        let transfer = recipient_transfers.next().unwrap();
        assert!(recipient_transfers.next().is_none());
        let (transfer_data, _) = self.get_test_transfer_data(transfer);
        transfer_data.status
    }

    /// Status of the send transfer with the given TXID.
    #[cfg(feature = "electrum")]
    fn transfer_status_sender(&self, txid: &str) -> TransferStatus {
        let batch_transfers: Vec<_> = self
            .db_batch_transfers()
            .into_iter()
            .filter(|b| b.txid == Some(txid.to_string()))
            .collect();
        assert_eq!(batch_transfers.len(), 1);
        batch_transfers.first().unwrap().status
    }

    /// Status of the transfer `transfer_ref` refers to.
    #[cfg(feature = "electrum")]
    fn transfer_status(&self, transfer_ref: &TransferRef) -> TransferStatus {
        match transfer_ref {
            TransferRef::Recipient(recipient_id) => self.transfer_status_recipient(recipient_id),
            TransferRef::Sender(txid) => self.transfer_status_sender(txid),
        }
    }

    #[cfg(feature = "electrum")]
    fn check_test_transfer_status_recipient(
        &self,
        recipient_id: &str,
        expected_status: TransferStatus,
    ) -> bool {
        let status = self.transfer_status_recipient(recipient_id);
        println!("receive with recipient_id {recipient_id} is in status {status:?}");
        status == expected_status
    }

    #[cfg(feature = "electrum")]
    fn check_test_transfer_status_sender(
        &self,
        txid: &str,
        expected_status: TransferStatus,
    ) -> bool {
        let status = self.transfer_status_sender(txid);
        println!("send with txid {txid} is in status {status:?}");
        status == expected_status
    }

    #[cfg(feature = "electrum")]
    fn check_test_wallet_data(
        &mut self,
        asset: &AssetNIA,
        custom_issued_supply: Option<u64>,
        transfer_num: usize,
        spent_amount: u64,
    ) {
        println!("checking wallet data...");
        let issued_supply = match custom_issued_supply {
            Some(supply) => supply,
            None => AMOUNT,
        };
        // asset list
        let assets = self.list_assets(&[]);
        let nia_assets = assets.nia.unwrap();
        let cfa_assets = assets.cfa.unwrap();
        assert_eq!(nia_assets.len(), 1);
        assert_eq!(cfa_assets.len(), 0);
        let nia_asset = nia_assets.first().unwrap();
        assert_eq!(nia_asset.asset_id, asset.asset_id);
        // asset balance
        let balance = self.get_asset_balance(&asset.asset_id);
        assert_eq!(
            balance,
            Balance {
                settled: asset.balance.settled - spent_amount,
                future: asset.balance.future - spent_amount,
                spendable: asset.balance.spendable - spent_amount,
            }
        );
        // asset metadata
        let metadata = self.get_asset_metadata(&asset.asset_id);
        assert_eq!(metadata.asset_schema, AssetSchema::Nia);
        assert_eq!(metadata.initial_supply, issued_supply);
        assert_eq!(metadata.name, asset.name);
        assert_eq!(metadata.precision, asset.precision);
        assert_eq!(metadata.ticker.unwrap(), asset.ticker);
        // transfer list
        let transfers = self.list_transfers(Some(&asset.asset_id));
        assert_eq!(transfers.len(), 1 + transfer_num);
        assert_eq!(transfers.first().unwrap().kind, TransferKind::Issuance);
        assert_eq!(transfers.last().unwrap().kind, TransferKind::Send);
        assert_eq!(transfers.last().unwrap().status, TransferStatus::Settled);
        // unspent list
        let unspents = self.list_unspents(false);
        assert_eq!(unspents.len(), 6);
    }

    // check the UDA carries both its contract terms media and its token media, with the related
    // files available locally
    #[cfg(feature = "electrum")]
    fn check_uda_medias(&self, terms_media_bytes: &[u8]) {
        let uda_assets = self.list_assets(&[AssetSchema::Uda]).uda.unwrap();
        let asset = uda_assets.first().unwrap();

        let terms_media = asset.media.as_ref().unwrap();
        assert_eq!(terms_media.mime, "image/png");
        assert_eq!(
            std::fs::read(PathBuf::from(&terms_media.file_path)).unwrap(),
            terms_media_bytes
        );

        let token_media = asset.token.as_ref().unwrap().media.as_ref().unwrap();
        assert_eq!(token_media.mime, "text/plain");
        assert_eq!(
            std::fs::read(PathBuf::from(&token_media.file_path)).unwrap(),
            std::fs::read(PathBuf::from(FILE_STR)).unwrap()
        );
    }

    #[cfg(feature = "electrum")]
    fn data_dir(&self) -> String {
        self.wlt().get_wallet_data().data_dir
    }

    #[cfg(feature = "electrum")]
    fn db_asset(&self, asset_id: &str) -> DbAsset {
        let txn = self.wlt().database().begin_transaction().unwrap();
        let asset = txn.get_asset(asset_id.to_string()).unwrap().unwrap();
        txn.commit().unwrap();
        asset
    }

    #[cfg(feature = "electrum")]
    fn db_asset_transfers(&self) -> Vec<DbAssetTransfer> {
        let txn = self.wlt().database().begin_transaction().unwrap();
        let asset_transfers = txn.iter_asset_transfers().unwrap();
        txn.commit().unwrap();
        asset_transfers
    }

    #[cfg(feature = "electrum")]
    fn db_asset_transfers_filtered(&self, batch_transfer_idx: i32) -> Vec<DbAssetTransfer> {
        self.db_asset_transfers()
            .into_iter()
            .filter(|at| at.batch_transfer_idx == batch_transfer_idx)
            .collect()
    }

    fn db_backup_info(&self) -> DbBackupInfo {
        let txn = self.wlt().database().begin_transaction().unwrap();
        let bak_info = txn.get_backup_info().unwrap().unwrap();
        txn.commit().unwrap();
        bak_info
    }

    fn db_backup_info_opt(&self) -> Option<DbBackupInfo> {
        let txn = self.wlt().database().begin_transaction().unwrap();
        let bak_info = txn.get_backup_info().unwrap();
        txn.commit().unwrap();
        bak_info
    }

    #[cfg(feature = "_online")]
    fn db_batch_transfers(&self) -> Vec<DbBatchTransfer> {
        let txn = self.wlt().database().begin_transaction().unwrap();
        let batch_transfers = txn.iter_batch_transfers().unwrap();
        txn.commit().unwrap();
        batch_transfers
    }

    #[cfg(feature = "electrum")]
    fn db_batch_transfer(&self, batch_transfer_idx: i32) -> DbBatchTransfer {
        self.db_batch_transfers()
            .into_iter()
            .find(|b| b.idx == batch_transfer_idx)
            .unwrap()
    }

    #[cfg(feature = "electrum")]
    fn db_batch_transfers_filtered(&self, txid: &str) -> Vec<DbBatchTransfer> {
        self.db_batch_transfers()
            .into_iter()
            .filter(|b| b.txid == Some(txid.to_string()))
            .collect()
    }

    #[cfg(feature = "electrum")]
    fn db_check_asset_exists(&self, asset_id: &str) -> Result<DbAsset, Error> {
        let txn = self.wlt().database().begin_transaction().unwrap();
        let res = txn.check_asset_exists(asset_id.to_string());
        txn.commit().unwrap();
        res
    }

    #[cfg(feature = "electrum")]
    fn db_colorings(&self) -> Vec<DbColoring> {
        let txn = self.wlt().database().begin_transaction().unwrap();
        let colorings = txn.iter_colorings().unwrap();
        txn.commit().unwrap();
        colorings
    }

    #[cfg(feature = "electrum")]
    fn db_colorings_filtered(&self, asset_transfer_idx: i32) -> Vec<DbColoring> {
        self.db_colorings()
            .into_iter()
            .filter(|c| c.asset_transfer_idx == asset_transfer_idx)
            .collect()
    }

    #[cfg(feature = "electrum")]
    fn db_data(&self, empty_transfers: bool) -> DbData {
        let txn = self.wlt().database().begin_transaction().unwrap();
        let db_data = txn.get_db_data(empty_transfers).unwrap();
        txn.commit().unwrap();
        db_data
    }

    #[cfg(feature = "electrum")]
    fn db_get_or_insert_media(&self, digest: &str, mime: &str) -> i32 {
        let txn = self.wlt().database().begin_transaction().unwrap();
        let media_idx = txn
            .get_or_insert_media(digest.to_string(), mime.to_string())
            .unwrap();
        txn.commit().unwrap();
        media_idx
    }

    #[cfg(feature = "electrum")]
    fn db_media(&self, media_idx: i32) -> DbMedia {
        let txn = self.wlt().database().begin_transaction().unwrap();
        let media = txn.get_media(media_idx).unwrap().unwrap();
        txn.commit().unwrap();
        media
    }

    #[cfg(feature = "electrum")]
    fn db_medias(&self) -> Vec<DbMedia> {
        let txn = self.wlt().database().begin_transaction().unwrap();
        let medias = txn.iter_media().unwrap();
        txn.commit().unwrap();
        medias
    }

    #[cfg(feature = "electrum")]
    fn db_pending_witness_scripts(&self) -> Vec<DbPendingWitnessScript> {
        let txn = self.wlt().database().begin_transaction().unwrap();
        let pending_witness_scripts = txn.iter_pending_witness_scripts().unwrap();
        txn.commit().unwrap();
        pending_witness_scripts
    }

    /// Whether the script is watched as paying a pending witness receive.
    #[cfg(feature = "electrum")]
    fn is_pending_witness_script(&self, script: &ScriptBuf) -> bool {
        let script = script.to_hex_string();
        self.db_pending_witness_scripts()
            .iter()
            .any(|s| s.script == script)
    }

    #[cfg(feature = "electrum")]
    fn db_reserved_txos(&self) -> Vec<DbReservedTxo> {
        let txn = self.wlt().database().begin_transaction().unwrap();
        let reserved_txos = txn.iter_reserved_txos().unwrap();
        txn.commit().unwrap();
        reserved_txos
    }

    #[cfg(feature = "electrum")]
    fn db_rgb_allocations(
        &self,
        utxos: Vec<DbTxo>,
        colorings: Option<Vec<DbColoring>>,
        batch_transfers: Option<Vec<DbBatchTransfer>>,
        asset_transfers: Option<Vec<DbAssetTransfer>>,
        transfers: Option<Vec<DbTransfer>>,
    ) -> Vec<LocalUnspent> {
        let txn = self.wlt().database().begin_transaction().unwrap();
        let rgb_allocations = txn
            .get_rgb_allocations(
                utxos,
                colorings,
                batch_transfers,
                asset_transfers,
                transfers,
            )
            .unwrap();
        txn.commit().unwrap();
        rgb_allocations
    }

    #[cfg(feature = "electrum")]
    fn db_token_medias(&self) -> Vec<DbTokenMedia> {
        let txn = self.wlt().database().begin_transaction().unwrap();
        let token_medias = txn.iter_token_medias().unwrap();
        txn.commit().unwrap();
        token_medias
    }

    #[cfg(feature = "electrum")]
    fn db_tokens(&self) -> Vec<DbToken> {
        let txn = self.wlt().database().begin_transaction().unwrap();
        let tokens = txn.iter_tokens().unwrap();
        txn.commit().unwrap();
        tokens
    }

    #[cfg(feature = "electrum")]
    fn db_transfer_transport_endpoints_data(
        &self,
        idx: i32,
    ) -> Vec<(DbTransferTransportEndpoint, DbTransportEndpoint)> {
        let txn = self.wlt().database().begin_transaction().unwrap();
        let tte_data = txn.get_transfer_transport_endpoints_data(idx).unwrap();
        txn.commit().unwrap();
        // v1.0 stores the sender's own proxy as an extra endpoint; the existing assertions only care
        // about the recipient proxies, so filter those in
        tte_data
            .into_iter()
            .filter(|(tte, _)| tte.kind == TransportEndpointKind::RecipientProxy)
            .collect()
    }

    #[cfg(feature = "electrum")]
    fn db_transfers(&self) -> Vec<DbTransfer> {
        let txn = self.wlt().database().begin_transaction().unwrap();
        let transfers = txn.iter_transfers().unwrap();
        txn.commit().unwrap();
        transfers
    }

    #[cfg(feature = "electrum")]
    fn db_transfers_filtered(&self, asset_transfer_idx: i32) -> Vec<DbTransfer> {
        self.db_transfers()
            .into_iter()
            .filter(|t| t.asset_transfer_idx == asset_transfer_idx)
            .collect()
    }

    #[cfg(feature = "electrum")]
    fn db_txo(&self, outpoint: &Outpoint) -> Option<DbTxo> {
        let txn = self.wlt().database().begin_transaction().unwrap();
        let txo = txn.get_txo(outpoint).unwrap();
        txn.commit().unwrap();
        txo
    }

    #[cfg(feature = "electrum")]
    fn db_txos(&self) -> Vec<DbTxo> {
        let txn = self.wlt().database().begin_transaction().unwrap();
        let txos = txn.iter_txos().unwrap();
        txn.commit().unwrap();
        txos
    }

    #[cfg(feature = "electrum")]
    fn db_unspent_txos(&self, txos: Vec<DbTxo>) -> Vec<DbTxo> {
        let txn = self.wlt().database().begin_transaction().unwrap();
        let unspent_txos = txn.get_unspent_txos(txos).unwrap();
        txn.commit().unwrap();
        unspent_txos
    }

    #[cfg(feature = "electrum")]
    fn db_update_asset(&self, asset: &mut DbAssetActMod) -> DbAsset {
        let txn = self.wlt().database().begin_transaction().unwrap();
        let asset = txn.update_asset(asset).unwrap();
        txn.commit().unwrap();
        asset
    }

    #[cfg(feature = "electrum")]
    fn db_wallet_transaction_with_reserved_txos_by_txid(
        &self,
        txid: &str,
    ) -> Option<(DbWalletTransaction, Vec<DbReservedTxo>)> {
        let txn = self.wlt().database().begin_transaction().unwrap();
        let res = txn
            .get_wallet_transaction_with_reserved_txos_by_txid(txid)
            .unwrap();
        txn.commit().unwrap();
        res
    }

    #[cfg(feature = "electrum")]
    fn db_wallet_transactions(&self) -> Vec<DbWalletTransaction> {
        let txn = self.wlt().database().begin_transaction().unwrap();
        let transactions = txn.iter_wallet_transactions().unwrap();
        txn.commit().unwrap();
        transactions
    }

    #[cfg(feature = "electrum")]
    fn delete_transfers(&mut self, batch_transfer_idx: Option<i32>, no_asset_only: bool) -> bool {
        self.delete_transfers_result(batch_transfer_idx, no_asset_only)
            .unwrap()
    }

    #[cfg(feature = "electrum")]
    fn delete_transfers_result(
        &self,
        batch_transfer_idx: Option<i32>,
        no_asset_only: bool,
    ) -> Result<bool, Error> {
        self.wlt()
            .delete_transfers(batch_transfer_idx, no_asset_only)
    }

    #[cfg(feature = "electrum")]
    fn extract_opouts_from_transfer(&self, asset_id: &str, txid: &str) -> Vec<Opout> {
        let batch_transfers = self.db_batch_transfers_filtered(txid);
        assert_eq!(batch_transfers.len(), 1);
        let batch_transfer = batch_transfers.first().unwrap();
        let asset_transfers = self.db_asset_transfers_filtered(batch_transfer.idx);
        let asset_transfers = asset_transfers
            .iter()
            .filter(|at| at.asset_id.as_ref() == Some(&asset_id.to_string()))
            .filter(|t| t.user_driven)
            .collect::<Vec<_>>();
        assert_eq!(asset_transfers.len(), 1);
        let asset_transfer = asset_transfers.first().unwrap();
        let colorings: Vec<DbColoring> = self
            .db_colorings()
            .into_iter()
            .filter(|c| c.asset_transfer_idx == asset_transfer.idx)
            .collect();
        if colorings.is_empty() {
            panic!("cannot find colorings for this transfer");
        }
        let txo_indices = colorings.iter().map(|c| c.txo_idx).collect::<Vec<_>>();
        let relevant_txos = self
            .db_txos()
            .into_iter()
            .filter(|t| txo_indices.contains(&t.idx));
        let mut outpoints = relevant_txos
            .map(|txo| OutPoint::from(txo.clone()))
            .peekable();
        if outpoints.peek().is_none() {
            panic!("cannot find outpoints for this transfer");
        }
        let contract_id = ContractId::from_str(asset_id).unwrap();
        let txn = self.wlt().database().begin_transaction().unwrap();
        let stock = self.wlt().rgb_stock(&txn).unwrap();
        let assignments = stock
            .contract_assignments_for(contract_id, outpoints)
            .unwrap();
        txn.commit().unwrap();
        let mut opouts = Vec::new();
        for (_explicit_seal, opout_state_map) in assignments {
            for (opout, _state) in opout_state_map {
                opouts.push(opout);
            }
        }
        opouts
    }

    /// opouts and states of the asset on each unspent UTXO hosting any, in input selection order
    #[cfg(feature = "electrum")]
    fn extract_opouts_by_utxo(
        &self,
        asset_id: &str,
    ) -> Vec<(OutPoint, Vec<(Opout, AllocatedState)>)> {
        let contract_id = ContractId::from_str(asset_id).unwrap();
        let txn = self.wlt().database().begin_transaction().unwrap();
        let unspent_txos = txn.get_unspent_txos(vec![]).unwrap();
        let stock = self.wlt().rgb_stock(&txn).unwrap();
        let mut opouts_by_utxo = Vec::new();
        for txo in unspent_txos {
            let outpoint = OutPoint::from(txo);
            let mut opouts = Vec::new();
            for (_explicit_seal, opout_state_map) in stock
                .contract_assignments_for(contract_id, [outpoint])
                .unwrap()
            {
                opouts.extend(opout_state_map);
            }
            if !opouts.is_empty() {
                opouts_by_utxo.push((outpoint, opouts));
            }
        }
        txn.commit().unwrap();
        opouts_by_utxo
    }

    #[cfg(feature = "electrum")]
    fn get_asset_balance(&self, asset_id: &str) -> Balance {
        self.get_asset_balance_result(asset_id).unwrap()
    }

    fn get_asset_balance_result(&self, asset_id: &str) -> Result<Balance, Error> {
        self.wlt().get_asset_balance(asset_id.to_string())
    }

    #[cfg(feature = "electrum")]
    fn get_asset_metadata(&self, asset_id: &str) -> Metadata {
        self.get_asset_metadata_result(asset_id).unwrap()
    }

    #[cfg(feature = "electrum")]
    fn get_asset_metadata_result(&self, asset_id: &str) -> Result<Metadata, Error> {
        self.wlt().get_asset_metadata(asset_id.to_string())
    }

    #[cfg(feature = "electrum")]
    fn get_btc_balance(&mut self) -> BtcBalance {
        self.wlt_mut().get_btc_balance(None, true).unwrap()
    }

    #[cfg(feature = "electrum")]
    fn get_pending_blind_transfers(&self) -> Vec<Transfer> {
        self.wlt()
            .list_transfers(AssetFilter::AnyOrNone, TransferScope::All)
            .unwrap()
            .into_iter()
            .filter(|t| t.status.pending() && t.kind == TransferKind::ReceiveBlind)
            .collect()
    }

    #[cfg(feature = "electrum")]
    fn get_test_asset_transfer(&self, batch_transfer_idx: i32) -> DbAssetTransfer {
        let asset_transfers = self.db_asset_transfers_filtered(batch_transfer_idx);
        let mut user_driven_transfers = asset_transfers.into_iter().filter(|t| t.user_driven);
        let user_driven_transfer = user_driven_transfers.next().unwrap();
        assert!(user_driven_transfers.next().is_none());
        user_driven_transfer
    }

    #[cfg(feature = "_online")]
    fn get_test_transfer_data(&self, transfer: &DbTransfer) -> (TransferData, DbAssetTransfer) {
        let txn = self.wlt().database().begin_transaction().unwrap();
        let db_data = txn.get_db_data(false).unwrap();
        txn.commit().unwrap();
        let (asset_transfer, batch_transfer) =
            transfer.related_transfers(&db_data.asset_transfers, &db_data.batch_transfers);
        let mut colorings: Vec<DbColoring> = db_data
            .colorings
            .into_iter()
            .filter(|c| c.asset_transfer_idx == asset_transfer.idx)
            .collect();
        colorings.sort_by_key(|c| c.idx);
        let txos: HashMap<i32, DbTxo> = db_data.txos.into_iter().map(|t| (t.idx, t)).collect();
        let coloring_info = AssetTransferColoringInfo::new(&colorings, &txos);
        let transfer_data = self
            .wlt()
            .get_transfer_data(transfer, &asset_transfer, &batch_transfer, &coloring_info)
            .unwrap();
        (transfer_data, asset_transfer)
    }

    #[cfg(feature = "_online")]
    fn get_test_transfer_recipient(&self, recipient_id: &str) -> DbTransfer {
        let txn = self.wlt().database().begin_transaction().unwrap();
        let asset_transfers = txn.iter_asset_transfers().unwrap();
        let batch_transfers = txn.iter_batch_transfers().unwrap();
        let transfers = txn.iter_transfers().unwrap();
        txn.commit().unwrap();
        let mut transfers = transfers.into_iter().filter(|t| {
            t.recipient_id == Some(recipient_id.to_string())
                && t.related_transfers(&asset_transfers, &batch_transfers)
                    .1
                    .incoming
        });
        let transfer = transfers.next().unwrap();
        assert!(transfers.next().is_none());
        transfer
    }

    #[cfg(feature = "_online")]
    fn get_test_transfer_related(
        &self,
        transfer: &DbTransfer,
    ) -> (DbAssetTransfer, DbBatchTransfer) {
        let txn = self.wlt().database().begin_transaction().unwrap();
        let db_data = txn.get_db_data(false).unwrap();
        txn.commit().unwrap();
        transfer.related_transfers(&db_data.asset_transfers, &db_data.batch_transfers)
    }

    #[cfg(feature = "_online")]
    fn get_test_transfer_sender(
        &self,
        txid: &str,
    ) -> (DbTransfer, DbAssetTransfer, DbBatchTransfer) {
        let txn = self.wlt().database().begin_transaction().unwrap();
        let batch_transfers: Vec<_> = txn
            .iter_batch_transfers()
            .unwrap()
            .into_iter()
            .filter(|b| b.txid == Some(txid.to_string()))
            .collect();
        assert_eq!(batch_transfers.len(), 1);
        let batch_transfer = batch_transfers.into_iter().next().unwrap();
        let asset_transfers: Vec<_> = txn
            .iter_asset_transfers()
            .unwrap()
            .into_iter()
            .filter(|at| at.batch_transfer_idx == batch_transfer.idx)
            .filter(|t| t.user_driven)
            .collect();
        let mut user_driven_transfers = asset_transfers.into_iter();
        let asset_transfer = user_driven_transfers.next().unwrap();
        assert!(user_driven_transfers.next().is_none());
        let transfers: Vec<_> = txn
            .iter_transfers()
            .unwrap()
            .into_iter()
            .filter(|t| t.asset_transfer_idx == asset_transfer.idx)
            .collect();
        txn.commit().unwrap();
        let mut transfers = transfers.into_iter();
        let transfer = transfers.next().unwrap();
        assert!(transfers.next().is_none());
        (transfer, asset_transfer, batch_transfer)
    }

    /// Sender-side: the consignment hash registered for the operation identified by `txid`.
    #[cfg(feature = "electrum")]
    fn consignment_hash_sender(&self, txid: &str) -> String {
        let (transfer, _, _) = self.get_test_transfer_sender(txid);
        transfer
            .consignment_hash
            .expect("consignment hash should be set")
    }

    /// Sender-side: the ID on the proxies of the (single) transfer of the operation with `txid`.
    #[cfg(feature = "electrum")]
    fn transfer_id_sender(&self, txid: &str) -> String {
        let (transfer, _, _) = self.get_test_transfer_sender(txid);
        transfer
            .proxy_transfer_id
            .expect("transfer ID should be set")
    }

    /// Recipient-side: sign a proxy ACK/NACK for the transfer with `transfer_id` to the receive
    /// with `recipient_id` with this wallet's operation key.
    #[cfg(feature = "electrum")]
    fn sign_proxy_ack(
        &self,
        recipient_id: &str,
        transfer_id: &str,
        ack: bool,
        consignment_hash: &str,
    ) -> String {
        let transfer = self.get_test_transfer_recipient(recipient_id);
        let (_, batch_transfer) = self.get_test_transfer_related(&transfer);
        let seed: [u8; 32] = batch_transfer
            .operation_secret_key
            .expect("operation secret key should be set")
            .try_into()
            .expect("32-byte seed");
        let sk = ed25519_from_seed(&seed);
        let msg = format!(
            "{transfer_id}{}{consignment_hash}",
            if ack { "true" } else { "false" }
        );
        let digest = sha256_digest(msg.as_bytes());
        hex::encode(sign_ed25519(&sk, &digest))
    }

    #[cfg(feature = "electrum")]
    fn get_test_transfers_sender(
        &self,
        txid: &str,
    ) -> (
        HashMap<String, Vec<DbTransfer>>,
        Vec<DbAssetTransfer>,
        DbBatchTransfer,
    ) {
        let batch_transfers = self.db_batch_transfers_filtered(txid);
        assert_eq!(batch_transfers.len(), 1);
        let batch_transfer = batch_transfers.into_iter().next().unwrap();
        let asset_transfers = self.db_asset_transfers_filtered(batch_transfer.idx);
        let mut transfers: HashMap<String, Vec<DbTransfer>> = HashMap::new();
        for asset_transfer in &asset_transfers {
            let asset_id = asset_transfer.asset_id.clone().unwrap();
            transfers.insert(asset_id, self.db_transfers_filtered(asset_transfer.idx));
        }
        (transfers, asset_transfers, batch_transfer)
    }

    fn get_wallet_data(&self) -> WalletData {
        self.wlt().get_wallet_data()
    }

    #[cfg(feature = "electrum")]
    fn list_assets(&self, filter_asset_schemas: &[AssetSchema]) -> Assets {
        self.wlt()
            .list_assets(filter_asset_schemas.to_vec())
            .unwrap()
    }

    #[cfg(feature = "electrum")]
    fn list_transactions(&mut self) -> Vec<Transaction> {
        self.wlt_mut().list_transactions(None, true).unwrap()
    }

    #[cfg(feature = "electrum")]
    fn list_transfers(&self, asset_id: Option<&str>) -> Vec<Transfer> {
        self.list_transfers_result(asset_id).unwrap()
    }

    fn list_transfers_result(&self, asset_id: Option<&str>) -> Result<Vec<Transfer>, Error> {
        let asset_filter = match asset_id {
            Some(a) => AssetFilter::Id(a.to_string()),
            None => AssetFilter::None,
        };
        self.wlt().list_transfers(asset_filter, TransferScope::All)
    }

    #[cfg(feature = "electrum")]
    fn list_transfers_filtered(
        &self,
        asset_filter: AssetFilter,
        scope: TransferScope,
    ) -> Vec<Transfer> {
        self.list_transfers_filtered_result(asset_filter, scope)
            .unwrap()
    }

    fn list_transfers_filtered_result(
        &self,
        asset_filter: AssetFilter,
        scope: TransferScope,
    ) -> Result<Vec<Transfer>, Error> {
        self.wlt().list_transfers(asset_filter, scope)
    }

    #[cfg(feature = "electrum")]
    fn list_unspents(&mut self, settled_only: bool) -> Vec<Unspent> {
        self.wlt_mut()
            .list_unspents(None, settled_only, true)
            .unwrap()
    }

    /// The UTXO the wallet lists for an output of the TX with the given ID, if any.
    #[cfg(feature = "electrum")]
    fn listed_utxo_of_tx(&mut self, txid: &str) -> Option<Utxo> {
        self.list_unspents(false)
            .into_iter()
            .map(|u| u.utxo)
            .find(|u| u.outpoint.txid == txid)
    }

    /// The UTXO the wallet lists for `outpoint`, if any.
    #[cfg(feature = "electrum")]
    fn listed_utxo(&mut self, outpoint: &Outpoint) -> Option<Utxo> {
        self.list_unspents(false)
            .into_iter()
            .map(|u| u.utxo)
            .find(|u| u.outpoint == *outpoint)
    }

    /// print the provided message, then get colorings for each wallet unspent and print their
    /// status, type, amount and asset
    #[cfg(feature = "electrum")]
    fn show_unspent_colorings(&mut self, msg: &str) {
        println!(
            "\nwallet {} unspent colorings ({msg})",
            self.wlt().get_wallet_data().data_dir
        );
        let unspents = self
            .wlt_mut()
            .list_unspents(None, false, true)
            .unwrap()
            .into_iter()
            .filter(|u| u.utxo.colorable);
        let db_txos = self.db_txos();
        let db_colorings = self.db_colorings();
        let db_asset_transfers = self.db_asset_transfers();
        let db_batch_transfers = self.db_batch_transfers();
        let pending_blind_transfers = self.get_pending_blind_transfers();
        for unspent in unspents {
            let outpoint = unspent.utxo.outpoint;
            let db_txo = db_txos
                .iter()
                .find(|t| t.txid == outpoint.txid && t.vout == outpoint.vout)
                .unwrap();
            let txo_pending_blind_transfers = pending_blind_transfers.iter().filter(|t| {
                if let Some(txo) = &t.receive_utxo {
                    db_txo.outpoint() == *txo
                } else {
                    false
                }
            });
            println!(
                "> {}:{}, {} sat{}",
                outpoint.txid,
                outpoint.vout,
                unspent.utxo.btc_amount,
                if !unspent.utxo.exists {
                    " - tx not broadcast yet"
                } else {
                    ""
                },
            );
            let txo_db_colorings = db_colorings.iter().filter(|c| c.txo_idx == db_txo.idx);
            for db_coloring in txo_db_colorings {
                let db_asset_transfer = db_asset_transfers
                    .iter()
                    .find(|a| a.idx == db_coloring.asset_transfer_idx)
                    .unwrap();
                let db_batch_transfer = db_batch_transfers
                    .iter()
                    .find(|b| b.idx == db_asset_transfer.batch_transfer_idx)
                    .unwrap();
                println!(
                    "\t- {:?} {:?} of {:?} for {:?}",
                    db_batch_transfer.status,
                    db_coloring.r#type,
                    db_coloring.assignment,
                    db_asset_transfer.asset_id.as_ref(),
                );
            }
            for pbt in txo_pending_blind_transfers {
                println!("\t- pending blind receive with transfer ID {}", pbt.idx);
            }
        }
    }

    #[cfg(feature = "electrum")]
    fn wait_for_asset_balance(&self, asset_id: &str, expected_balance: &Balance) {
        println!("waiting for asset balance");
        let mut current_balance = Balance::default();
        let check = || {
            current_balance = self.get_asset_balance(asset_id);
            &current_balance == expected_balance
        };
        if !wait_for_function(check, 10, 500) {
            println!("current balance: {current_balance:?}");
            println!("expected balance: {expected_balance:?}");
            panic!("asset balance is not becoming the expected one");
        }
    }
}

// convenience trait to allow uniform access to online functionality from all parties
#[cfg(feature = "_online")]
pub(crate) trait SigParty: OfflineSigParty<W: RgbWalletOpsOnline> {
    fn party_online(&self) -> Online;

    #[cfg(feature = "electrum")]
    fn fail_transfers(
        &mut self,
        batch_transfer_idx: Option<i32>,
        no_asset_only: bool,
        skip_sync: bool,
    ) -> Result<bool, Error> {
        let online = self.party_online();
        self.wlt_mut()
            .fail_transfers(online, batch_transfer_idx, no_asset_only, skip_sync)
    }

    #[cfg(feature = "electrum")]
    fn fail_transfers_all(&mut self) -> bool {
        let online = self.party_online();
        self.wlt_mut()
            .fail_transfers(online, None, false, false)
            .unwrap()
    }

    #[cfg(feature = "_online")]
    fn fail_transfers_single(&mut self, batch_transfer_idx: i32) -> bool {
        let online = self.party_online();
        self.wlt_mut()
            .fail_transfers(online, Some(batch_transfer_idx), false, false)
            .unwrap()
    }

    #[cfg(feature = "electrum")]
    fn get_btc_balance_with_sync(&mut self) -> BtcBalance {
        let online = self.party_online();
        self.wlt_mut().get_btc_balance(Some(online), false).unwrap()
    }

    #[cfg(feature = "electrum")]
    fn get_colorable_unspents_with_sync(&mut self, settled_only: bool) -> Vec<Unspent> {
        self.list_unspents_with_sync(settled_only)
            .into_iter()
            .filter(|u| u.utxo.colorable)
            .collect()
    }

    #[cfg(any(feature = "bitcoind", feature = "electrum"))]
    fn list_transactions_with_sync(&mut self) -> Vec<Transaction> {
        let online = self.party_online();
        self.wlt_mut()
            .list_transactions(Some(online), false)
            .unwrap()
    }

    fn list_unspents_with_sync(&mut self, settled_only: bool) -> Vec<Unspent> {
        let online = self.party_online();
        self.wlt_mut()
            .list_unspents(Some(online), settled_only, false)
            .unwrap()
    }

    fn wait_for_refresh(&mut self, asset_id: Option<&str>) {
        self.wait_for_refresh_raw(asset_id, None);
    }

    fn refresh_result(
        &mut self,
        asset_id: Option<&str>,
        filter: &[RefreshFilter],
    ) -> Result<RefreshResult, Error> {
        let online = self.party_online();
        self.wlt_mut().refresh(
            online,
            asset_id.map(|a| a.to_string()),
            filter.to_vec(),
            false,
        )
    }

    #[cfg(feature = "electrum")]
    fn sync(&mut self, options: SyncOptions) {
        self.sync_result(options).unwrap()
    }

    #[cfg(feature = "electrum")]
    fn sync_result(&mut self, options: SyncOptions) -> Result<(), Error> {
        let online = self.party_online();
        self.wlt_mut().sync(online, options)
    }

    /// Syncs both keychains with `strategy`.
    #[cfg(feature = "electrum")]
    fn sync_keychains(&mut self, strategy: SyncStrategy) {
        self.sync(SyncOptions {
            keychain: SyncKeychain::Colored,
            strategy,
        });
        self.sync(SyncOptions {
            keychain: SyncKeychain::Vanilla {
                lookback: INDEXER_SYNC_LOOKBACK as u32,
            },
            strategy,
        });
    }

    #[cfg(feature = "electrum")]
    fn wait_for_btc_balance(&mut self, expected_balance: &BtcBalance) {
        println!("waiting for BTC balance");
        let mut current_balance = BtcBalance::default();
        let check = || {
            current_balance = self.get_btc_balance_with_sync();
            &current_balance == expected_balance
        };
        if !wait_for_function(check, 10, 500) {
            println!("current balance: {current_balance:?}");
            println!("expected balance: {expected_balance:?}");
            panic!("BTC balance is not becoming the expected one");
        }
    }

    /// A single refresh, with the error handling shared by the waiting helpers: `None` means it
    /// hit an error the caller is expected to retry, while a fatal one panics.
    fn refresh_pass(&mut self, asset_id: Option<&str>) -> Option<RefreshResult> {
        let result = self.refresh_result(asset_id, &[]);
        let Ok(refresh_res) = result else {
            eprintln!("refresh error: {result:?}");
            return None;
        };
        let mut non_fatal_error = false;
        refresh_res.iter().for_each(|(i, rt)| {
            if let Some(ref e) = rt.failure {
                eprintln!("refresh of {i} failure: {e} ({e:?})");
                match e {
                    Error::InvalidTxid => {
                        println!("refresh of {i} invalid TXID: {e}");
                        non_fatal_error = true;
                    }
                    Error::Network { details } => {
                        println!("refresh of {i} network error: {e}, details: {details}");
                        non_fatal_error = true;
                    }
                    _ => panic!("refresh of {i} fatal error: {e}"),
                }
            }
        });
        if non_fatal_error {
            return None;
        }
        Some(refresh_res)
    }

    /// Refresh until a pass changes nothing, so that all the progress that is possible at this
    /// point has been applied.
    ///
    /// Each pass applies the progress that is possible when it runs, which can enable more (e.g. a
    /// batch recipient that ACKs before the last one moves to WaitingBroadcast, then picks up the
    /// released TX and reaches WaitingConfirmations), so a single pass can leave the wallet in a
    /// state that depends on which transfer happened to change first.
    ///
    /// Returns whether anything changed or there is nothing left to refresh (refresh only
    /// considers transfers in a waiting status, so an empty result means no change can ever
    /// happen: this is normal, as a transfer may have already been updated by an earlier refresh,
    /// e.g. settled on a block mined by another test, since mining is shared between tests running
    /// in parallel).
    #[cfg(feature = "electrum")]
    fn drain_refresh(&mut self, asset_id: Option<&str>) -> bool {
        let mut progressed = false;
        for _ in 0..MAX_REFRESH_PASSES {
            let Some(refresh_res) = self.refresh_pass(asset_id) else {
                return progressed;
            };
            if refresh_res.is_empty() {
                println!("no transfer left to refresh");
                return true;
            }
            if !refresh_res.transfers_changed() {
                return progressed;
            }
            progressed = true;
        }
        panic!("refresh is not reaching a stable state");
    }

    /// Refresh until the transfer `transfer_ref` refers to is in `expected_status`.
    ///
    /// This is for statuses a transfer cannot move past (Settled and Failed): waiting for an
    /// intermediate one can hang, as the transfer may have already left it by the time it's
    /// checked.
    #[cfg(feature = "electrum")]
    fn wait_for_transfer_status(
        &mut self,
        asset_id: Option<&str>,
        transfer_ref: TransferRef<'_>,
        expected_status: TransferStatus,
    ) {
        assert!(
            matches!(
                expected_status,
                TransferStatus::Settled | TransferStatus::Failed
            ),
            "only a final status can be waited for, got {expected_status:?}"
        );
        println!("waiting for {transfer_ref:?} to be {expected_status:?}");
        let check = || {
            // refresh even if the status already matches: the caller may be relying on the side
            // effects of the refresh this replaces (e.g. progress on another transfer)
            self.drain_refresh(asset_id);
            self.transfer_status(&transfer_ref) == expected_status
        };
        if !wait_for_function(check, 30, 500) {
            panic!(
                "{transfer_ref:?} is in status {:?}, it's not becoming {expected_status:?}",
                self.transfer_status(&transfer_ref)
            );
        }
    }

    /// Refresh until the receive transfer with the given recipient ID is in `expected_status`
    /// (see `wait_for_transfer_status`).
    #[cfg(feature = "electrum")]
    fn wait_for_transfer_status_recipient(
        &mut self,
        asset_id: Option<&str>,
        recipient_id: &str,
        expected_status: TransferStatus,
    ) {
        self.wait_for_transfer_status(
            asset_id,
            TransferRef::Recipient(recipient_id),
            expected_status,
        );
    }

    /// Refresh until the send transfer with the given TXID is in `expected_status` (see
    /// `wait_for_transfer_status`).
    #[cfg(feature = "electrum")]
    fn wait_for_transfer_status_sender(
        &mut self,
        asset_id: Option<&str>,
        txid: &str,
        expected_status: TransferStatus,
    ) {
        self.wait_for_transfer_status(asset_id, TransferRef::Sender(txid), expected_status);
    }

    /// Refresh until a transfer changes status, panicking if none does.
    ///
    /// When `transfer_ids` is given, it waits for each of those transfers to change instead.
    ///
    /// This waits for *some* progress, which is not necessarily the progress the caller is after,
    /// and it leaves the progress that the refresh enables pending (which is what tests checking
    /// the status a transfer goes through at each refresh expect). When waiting for a transfer to
    /// reach a final status, `wait_for_transfer_status` is both more precise and immune to another
    /// transfer changing first.
    fn wait_for_refresh_raw(&mut self, asset_id: Option<&str>, transfer_ids: Option<&[i32]>) {
        println!(
            "waiting for refresh ({})",
            self.wlt().get_wallet_data().data_dir
        );
        let mut seen = HashSet::new();
        let mut target_set = HashSet::new();
        if let Some(t_ids) = transfer_ids {
            assert!(!t_ids.is_empty());
            target_set = t_ids.iter().copied().collect();
        }
        let check = || {
            let Some(refresh_res) = self.refresh_pass(asset_id) else {
                return false;
            };
            // refresh only considers transfers in a waiting status, so an empty result means there
            // is nothing left to refresh and no change can ever happen: this is normal, as a
            // transfer may have already been updated by an earlier refresh; the caller's status
            // checks tell if the outcome is the expected one
            if refresh_res.is_empty() {
                println!("no transfer left to refresh");
                return true;
            }
            // a batch recipient that ACKs before the last one moves to WaitingBroadcast; one more
            // pass lets it pick up the released TX and reach WaitingConfirmations
            let has_waiting_broadcast = refresh_res
                .values()
                .any(|rt| rt.updated_status == Some(TransferStatus::WaitingBroadcast));
            if transfer_ids.is_some() {
                for (id, rt) in &refresh_res {
                    if rt.updated_status.is_some() && target_set.contains(id) {
                        seen.insert(*id);
                    }
                }
                // a target that is no longer waiting cannot be updated anymore, so it doesn't need
                // to have been seen changing
                let done = target_set
                    .iter()
                    .all(|id| seen.contains(id) || !refresh_res.contains_key(id));
                if done {
                    if has_waiting_broadcast {
                        self.refresh_pass(asset_id);
                    }
                    return true;
                }
            } else if refresh_res.transfers_changed() {
                if has_waiting_broadcast {
                    self.refresh_pass(asset_id);
                }
                return true;
            }
            false
        };
        if !wait_for_function(check, 10, 500) {
            panic!("transfer(s) are not refreshing");
        }
    }

    #[cfg(feature = "electrum")]
    fn wait_for_unspents(&mut self, settled_only: bool, expected_len: u8) {
        println!("waiting for unspents");
        let mut unspents = vec![];
        let check = || {
            unspents = self.list_unspents_with_sync(settled_only);
            unspents.len() == expected_len as usize
        };
        if !wait_for_function(check, 10, 500) {
            panic!(
                "UTXO num {} is not becoming the expected {expected_len}",
                unspents.len()
            );
        }
    }
}

// shared singlesig-party test helpers that call inherent Wallet methods
// (which OfflineSigParty's RgbWalletOpsOffline bound can't reach)
#[cfg(feature = "_online")]
pub(crate) trait SinglesigWalletParty {
    #[cfg(feature = "electrum")]
    fn abort_pending_vanilla_tx(&self, txid: &str);

    #[cfg(feature = "electrum")]
    fn abort_pending_vanilla_tx_result(&self, txid: &str) -> Result<(), Error>;

    /// Return the digests of the media of the given asset.
    #[cfg(feature = "electrum")]
    fn asset_media_digests(&self, asset_id: &str) -> HashSet<String>;

    /// Export the contract of the given asset into a new temporary directory, returning both.
    #[cfg(feature = "electrum")]
    fn export_contract_to_tempdir(&self, asset_id: &str) -> (TempDir, String);

    fn get_address(&mut self) -> String;

    fn go_online(&mut self, skip_consistency_check: bool, indexer_url: Option<&str>) -> Online;

    fn go_online_result(
        &mut self,
        skip_consistency_check: bool,
        indexer_url: Option<&str>,
    ) -> Result<Online, Error>;

    #[cfg(feature = "electrum")]
    fn issue_asset_bfa(
        &mut self,
        mint_rights: u8,
        contract_address: String,
        reject_list_address: Option<String>,
    ) -> AssetBFA;

    #[cfg(feature = "electrum")]
    fn issue_asset_bfa_result(
        &mut self,
        mint_rights: u8,
        contract_address: String,
        reject_list_address: Option<String>,
    ) -> Result<AssetBFA, Error>;

    #[cfg(feature = "electrum")]
    fn issue_asset_cfa(&mut self, amounts: Option<&[u64]>, file_path: Option<String>) -> AssetCFA;

    #[cfg(feature = "electrum")]
    fn issue_asset_cfa_result(
        &mut self,
        amounts: Option<&[u64]>,
        file_path: Option<String>,
    ) -> Result<AssetCFA, Error>;

    #[cfg(feature = "electrum")]
    fn issue_asset_ifa(
        &mut self,
        amounts: Option<&[u64]>,
        inflation_amounts: Option<&[u64]>,
        reject_list_url: Option<String>,
    ) -> AssetIFA;

    #[cfg(feature = "electrum")]
    fn issue_asset_ifa_result(
        &mut self,
        amounts: Option<&[u64]>,
        inflation_amounts: Option<&[u64]>,
        reject_list_url: Option<String>,
    ) -> Result<AssetIFA, Error>;

    /// Issue an asset of the given schema with default parameters, returning its ID.
    #[cfg(feature = "electrum")]
    fn issue_asset_of_schema(&mut self, schema: AssetSchema) -> String;

    #[cfg(feature = "electrum")]
    fn issue_asset_of_schema_result(&mut self, schema: AssetSchema) -> Result<String, Error>;

    fn issue_asset_nia(&mut self, amounts: Option<&[u64]>) -> AssetNIA;

    fn issue_asset_nia_result(&mut self, amounts: Option<&[u64]>) -> Result<AssetNIA, Error>;

    #[cfg(feature = "electrum")]
    fn issue_asset_uda(
        &mut self,
        details: Option<&str>,
        media_file_path: Option<&str>,
        attachments_file_paths: Vec<&str>,
    ) -> AssetUDA;

    #[cfg(feature = "electrum")]
    fn issue_asset_uda_result(
        &mut self,
        details: Option<&str>,
        media_file_path: Option<&str>,
        attachments_file_paths: Vec<&str>,
    ) -> Result<AssetUDA, Error>;
}

impl OfflineSigParty for OfflineSinglesigParty {
    type W = Wallet;

    fn wlt(&self) -> &Wallet {
        &self.wallet
    }

    fn wlt_mut(&mut self) -> &mut Wallet {
        &mut self.wallet
    }
}

#[cfg(feature = "_online")]
impl OfflineSigParty for SinglesigParty {
    type W = Wallet;

    fn wlt(&self) -> &Wallet {
        &self.wallet
    }

    fn wlt_mut(&mut self) -> &mut Wallet {
        &mut self.wallet
    }
}

#[cfg(feature = "_online")]
impl SigParty for SinglesigParty {
    fn party_online(&self) -> Online {
        self.online
    }
}

#[cfg(feature = "_online")]
impl<T: OfflineSigParty<W = Wallet>> SinglesigWalletParty for T {
    #[cfg(feature = "electrum")]
    fn abort_pending_vanilla_tx(&self, txid: &str) {
        self.abort_pending_vanilla_tx_result(txid).unwrap();
    }

    #[cfg(feature = "electrum")]
    fn abort_pending_vanilla_tx_result(&self, txid: &str) -> Result<(), Error> {
        self.wlt().abort_pending_vanilla_tx(txid.to_string())
    }

    #[cfg(feature = "electrum")]
    fn asset_media_digests(&self, asset_id: &str) -> HashSet<String> {
        self.wlt()
            .list_asset_media(asset_id.to_string())
            .unwrap()
            .into_iter()
            .map(|m| m.digest)
            .collect()
    }

    #[cfg(feature = "electrum")]
    fn export_contract_to_tempdir(&self, asset_id: &str) -> (TempDir, String) {
        let destination_dir = TempDir::new().unwrap();
        let contract_path = self
            .wlt()
            .export_contract(
                asset_id.to_string(),
                destination_dir.path().to_string_lossy().to_string(),
            )
            .unwrap();
        (destination_dir, contract_path)
    }

    fn get_address(&mut self) -> String {
        self.wlt_mut().get_address().unwrap()
    }

    fn go_online(&mut self, skip_consistency_check: bool, indexer_url: Option<&str>) -> Online {
        self.go_online_result(skip_consistency_check, indexer_url)
            .unwrap()
    }

    fn go_online_result(
        &mut self,
        skip_consistency_check: bool,
        indexer_url: Option<&str>,
    ) -> Result<Online, Error> {
        let mut online_options = test_go_online_options(indexer_url);
        online_options.skip_consistency_check = skip_consistency_check;
        self.wlt_mut().go_online(online_options)
    }

    #[cfg(feature = "electrum")]
    fn issue_asset_bfa(
        &mut self,
        mint_rights: u8,
        contract_address: String,
        reject_list_address: Option<String>,
    ) -> AssetBFA {
        self.issue_asset_bfa_result(mint_rights, contract_address, reject_list_address)
            .unwrap()
    }

    #[cfg(feature = "electrum")]
    fn issue_asset_bfa_result(
        &mut self,
        mint_rights: u8,
        contract_address: String,
        reject_list_address: Option<String>,
    ) -> Result<AssetBFA, Error> {
        self.wlt_mut().issue_asset_bfa(
            Some(TICKER.to_string()),
            NAME.to_string(),
            PRECISION,
            mint_rights,
            ANVIL_CHAIN_ID,
            contract_address,
            reject_list_address,
            false,
            None,
            false,
        )
    }

    #[cfg(feature = "electrum")]
    fn issue_asset_cfa(&mut self, amounts: Option<&[u64]>, file_path: Option<String>) -> AssetCFA {
        self.issue_asset_cfa_result(amounts, file_path).unwrap()
    }

    #[cfg(feature = "electrum")]
    fn issue_asset_cfa_result(
        &mut self,
        amounts: Option<&[u64]>,
        file_path: Option<String>,
    ) -> Result<AssetCFA, Error> {
        let amounts = if let Some(a) = amounts {
            a.to_vec()
        } else {
            vec![AMOUNT]
        };
        self.wlt_mut().issue_asset_cfa(
            NAME.to_string(),
            Some(DETAILS.to_string()),
            PRECISION,
            amounts,
            file_path,
        )
    }

    #[cfg(feature = "electrum")]
    fn issue_asset_ifa(
        &mut self,
        amounts: Option<&[u64]>,
        inflation_amounts: Option<&[u64]>,
        reject_list_url: Option<String>,
    ) -> AssetIFA {
        self.issue_asset_ifa_result(amounts, inflation_amounts, reject_list_url)
            .unwrap()
    }

    #[cfg(feature = "electrum")]
    fn issue_asset_ifa_result(
        &mut self,
        amounts: Option<&[u64]>,
        inflation_amounts: Option<&[u64]>,
        reject_list_url: Option<String>,
    ) -> Result<AssetIFA, Error> {
        let amounts = if let Some(a) = amounts {
            a.to_vec()
        } else {
            vec![AMOUNT]
        };
        let inflation_amounts = if let Some(a) = inflation_amounts {
            a.to_vec()
        } else {
            vec![AMOUNT_INFLATION]
        };
        self.wlt_mut().issue_asset_ifa(
            Some(TICKER.to_string()),
            NAME.to_string(),
            PRECISION,
            amounts,
            inflation_amounts,
            reject_list_url,
            false,
            None,
            false,
        )
    }

    #[cfg(feature = "electrum")]
    fn issue_asset_of_schema(&mut self, schema: AssetSchema) -> String {
        self.issue_asset_of_schema_result(schema).unwrap()
    }

    #[cfg(feature = "electrum")]
    fn issue_asset_of_schema_result(&mut self, schema: AssetSchema) -> Result<String, Error> {
        Ok(match schema {
            AssetSchema::Nia => self.issue_asset_nia_result(None)?.asset_id,
            AssetSchema::Uda => self.issue_asset_uda_result(None, None, vec![])?.asset_id,
            AssetSchema::Cfa => self.issue_asset_cfa_result(None, None)?.asset_id,
            AssetSchema::Ifa => self.issue_asset_ifa_result(None, None, None)?.asset_id,
            AssetSchema::Bfa => {
                self.issue_asset_bfa_result(1, FAKE_EVM_ADDRESS.to_string(), None)?
                    .asset_id
            }
        })
    }

    fn issue_asset_nia(&mut self, amounts: Option<&[u64]>) -> AssetNIA {
        self.issue_asset_nia_result(amounts).unwrap()
    }

    fn issue_asset_nia_result(&mut self, amounts: Option<&[u64]>) -> Result<AssetNIA, Error> {
        let amounts = if let Some(a) = amounts {
            a.to_vec()
        } else {
            vec![AMOUNT]
        };
        self.wlt_mut()
            .issue_asset_nia(TICKER.to_string(), NAME.to_string(), PRECISION, amounts)
    }

    #[cfg(feature = "electrum")]
    fn issue_asset_uda(
        &mut self,
        details: Option<&str>,
        media_file_path: Option<&str>,
        attachments_file_paths: Vec<&str>,
    ) -> AssetUDA {
        self.issue_asset_uda_result(details, media_file_path, attachments_file_paths)
            .unwrap()
    }

    #[cfg(feature = "electrum")]
    fn issue_asset_uda_result(
        &mut self,
        details: Option<&str>,
        media_file_path: Option<&str>,
        attachments_file_paths: Vec<&str>,
    ) -> Result<AssetUDA, Error> {
        self.wlt_mut().issue_asset_uda(
            TICKER.to_string(),
            NAME.to_string(),
            details.map(|d| d.to_string()),
            PRECISION,
            media_file_path.map(|m| m.to_string()),
            attachments_file_paths
                .iter()
                .map(|a| a.to_string())
                .collect(),
        )
    }
}

#[cfg(feature = "_online")]
impl SinglesigParty {
    /// Go online again with the same indexer, setting the given proxy authentication keys
    #[cfg(feature = "electrum")]
    pub(crate) fn set_proxy_auth_keys(&mut self, proxy_auth_keys: HashMap<String, String>) {
        let mut online_options = test_go_online_options(None);
        online_options.proxy_auth_keys = proxy_auth_keys;
        let online = self.wallet.go_online(online_options).unwrap();
        assert_eq!(online, self.online);
    }

    /// Go online again with the same indexer, setting the given EVM RPC endpoints
    #[cfg(feature = "electrum")]
    pub(crate) fn set_evm_rpc_urls(&mut self, evm_rpc_urls: HashMap<u64, String>) {
        self.set_evm_chains(test_evm_chains(evm_rpc_urls));
    }

    /// Go online again with the same indexer, setting the given EVM chains
    #[cfg(feature = "electrum")]
    pub(crate) fn set_evm_chains(&mut self, evm_chains: HashMap<u64, EvmChain>) {
        let mut online_options = test_go_online_options(None);
        online_options.evm_chains = evm_chains;
        let online = self.wallet.go_online(online_options).unwrap();
        assert_eq!(online, self.online);
    }

    pub(crate) fn blind_receive(&mut self) -> ReceiveData {
        self.blind_receive_result().unwrap()
    }

    /// Change the max number of allocations per UTXO, as reopening the wallet with another
    /// setting would.
    #[cfg(feature = "electrum")]
    pub(crate) fn set_max_allocations_per_utxo(&mut self, max_allocations_per_utxo: u32) {
        self.wallet.internals.wallet_data.max_allocations_per_utxo = max_allocations_per_utxo;
    }

    #[cfg(feature = "electrum")]
    pub(crate) fn blind_receive_asset_expiry(
        &mut self,
        asset_id: Option<String>,
        expiration: Option<u64>,
    ) -> ReceiveData {
        self.wallet
            .blind_receive(
                Some(self.online),
                asset_id,
                Assignment::Any,
                ReceiveAmountPolicy::Whatever,
                expiration.unwrap_or_else(default_rcv_expiration),
                TRANSPORT_ENDPOINTS.clone(),
                MIN_CONFIRMATIONS,
                None,
                None,
            )
            .unwrap()
    }

    pub(crate) fn blind_receive_result(&mut self) -> Result<ReceiveData, Error> {
        self.wallet.blind_receive(
            Some(self.online),
            None,
            Assignment::Any,
            ReceiveAmountPolicy::Whatever,
            default_rcv_expiration(),
            TRANSPORT_ENDPOINTS.clone(),
            MIN_CONFIRMATIONS,
            None,
            None,
        )
    }

    #[cfg(feature = "electrum")]
    pub(crate) fn blind_receive_with_endpoints(
        &mut self,
        expiration: Option<u64>,
        transport_endpoints: Vec<String>,
    ) -> ReceiveData {
        self.wallet
            .blind_receive(
                Some(self.online),
                None,
                Assignment::Any,
                ReceiveAmountPolicy::Whatever,
                expiration.unwrap_or_else(default_rcv_expiration),
                transport_endpoints,
                MIN_CONFIRMATIONS,
                None,
                None,
            )
            .unwrap()
    }

    pub(crate) fn witness_receive(&mut self) -> ReceiveData {
        self.witness_receive_result(TRANSPORT_ENDPOINTS.clone(), None)
            .unwrap()
    }

    /// A witness receive with the given transport endpoints, reusing the given address (or a new
    /// one) and the defaults of [`Self::witness_receive`] otherwise.
    pub(crate) fn witness_receive_result(
        &mut self,
        transport_endpoints: Vec<String>,
        address: Option<String>,
    ) -> Result<ReceiveData, Error> {
        self.wallet.witness_receive(
            Some(self.online),
            None,
            Assignment::Any,
            ReceiveAmountPolicy::Whatever,
            default_rcv_expiration(),
            transport_endpoints,
            MIN_CONFIRMATIONS,
            None,
            None,
            address,
        )
    }

    #[cfg(feature = "electrum")]
    pub(crate) fn get_keys(&self) -> SinglesigKeys {
        self.wallet.get_keys()
    }

    #[cfg(feature = "electrum")]
    pub(crate) fn burn(
        &mut self,
        asset_id: &str,
        amount: u64,
        burn_reason: Option<&str>,
    ) -> OperationResult {
        self.burn_result(asset_id, amount, burn_reason).unwrap()
    }

    #[cfg(feature = "electrum")]
    pub(crate) fn burn_begin(
        &mut self,
        asset_id: &str,
        amount: u64,
        burn_reason: Option<&str>,
    ) -> String {
        self.burn_begin_result(asset_id, amount, burn_reason)
            .unwrap()
            .psbt
    }

    #[cfg(feature = "electrum")]
    pub(crate) fn burn_begin_result(
        &mut self,
        asset_id: &str,
        amount: u64,
        burn_reason: Option<&str>,
    ) -> Result<BurnBeginResult, Error> {
        self.wallet.burn_begin(
            self.online,
            asset_id.to_string(),
            amount,
            burn_reason.map(str::to_string),
            FEE_RATE,
            MIN_CONFIRMATIONS,
            false,
        )
    }

    #[cfg(feature = "electrum")]
    pub(crate) fn burn_result(
        &mut self,
        asset_id: &str,
        amount: u64,
        burn_reason: Option<&str>,
    ) -> Result<OperationResult, Error> {
        self.wallet.burn(
            self.online,
            asset_id.to_string(),
            amount,
            burn_reason.map(str::to_string),
            FEE_RATE,
            MIN_CONFIRMATIONS,
        )
    }

    #[cfg(feature = "_online")]
    pub(crate) fn create_utxos(
        &mut self,
        up_to: bool,
        num: Option<u8>,
        size: Option<u32>,
        fee_rate: u64,
        expected: Option<u8>,
    ) {
        let unspents = self.list_unspents_with_sync(false);
        let colorable_before = unspents.iter().filter(|u| u.utxo.colorable).count();
        let expected = expected.unwrap_or(num.unwrap_or(UTXO_NUM));
        let _ = self
            .wallet
            .create_utxos(self.online, up_to, num, size, fee_rate, false)
            .unwrap();
        let check = || {
            let unspents = self.list_unspents_with_sync(false);
            let colorable = unspents.iter().filter(|u| u.utxo.colorable).count();
            (colorable - colorable_before) == expected as usize
        };
        if !wait_for_function(check, 10, 500) {
            panic!(
                "created utxo number ({}) didn't match the expected one ({expected})",
                num.unwrap_or(UTXO_NUM)
            );
        }
    }

    #[cfg(feature = "electrum")]
    pub(crate) fn create_utxos_begin_result(
        &mut self,
        up_to: bool,
        num: Option<u8>,
        size: Option<u32>,
        fee_rate: u64,
    ) -> Result<String, Error> {
        self.wallet
            .create_utxos_begin(self.online, up_to, num, size, fee_rate, false, false)
    }

    #[cfg(feature = "_online")]
    pub(crate) fn create_utxos_default(&mut self) {
        self.create_utxos(false, None, None, FEE_RATE, None);
    }

    #[cfg(feature = "electrum")]
    pub(crate) fn drain_to(&mut self, address: &str) -> String {
        self.wallet
            .drain_to(self.online, address.to_string(), FEE_RATE)
            .unwrap()
    }

    #[cfg(feature = "electrum")]
    pub(crate) fn inflate_begin(&mut self, asset_id: &str, inflation_amounts: &[u64]) -> String {
        self.inflate_begin_result(asset_id, inflation_amounts)
            .unwrap()
            .psbt
    }

    #[cfg(feature = "electrum")]
    pub(crate) fn inflate_begin_result(
        &mut self,
        asset_id: &str,
        inflation_amounts: &[u64],
    ) -> Result<InflateBeginResult, Error> {
        self.wallet.inflate_begin(
            self.online,
            asset_id.to_string(),
            inflation_amounts.to_vec(),
            FEE_RATE,
            MIN_CONFIRMATIONS,
            false,
        )
    }

    #[cfg(feature = "electrum")]
    pub(crate) fn inflate(&mut self, asset_id: &str, inflation_amounts: &[u64]) -> OperationResult {
        self.inflate_result(asset_id, inflation_amounts).unwrap()
    }

    #[cfg(feature = "electrum")]
    pub(crate) fn inflate_result(
        &mut self,
        asset_id: &str,
        inflation_amounts: &[u64],
    ) -> Result<OperationResult, Error> {
        self.wallet.inflate(
            self.online,
            asset_id.to_string(),
            inflation_amounts.to_vec(),
            FEE_RATE,
            MIN_CONFIRMATIONS,
        )
    }

    #[cfg(feature = "electrum")]
    pub(crate) fn mint_begin(
        &mut self,
        online: Online,
        asset_id: &str,
        recipient: Recipient,
    ) -> MintBeginResult {
        self.mint_begin_result(online, asset_id, recipient).unwrap()
    }

    #[cfg(feature = "electrum")]
    pub(crate) fn mint_begin_result(
        &mut self,
        online: Online,
        asset_id: &str,
        recipient: Recipient,
    ) -> Result<MintBeginResult, Error> {
        self.mint_begin_before_result(online, asset_id, recipient, default_before_block())
    }

    #[cfg(feature = "electrum")]
    pub(crate) fn mint_begin_before_result(
        &mut self,
        online: Online,
        asset_id: &str,
        recipient: Recipient,
        before_block: u64,
    ) -> Result<MintBeginResult, Error> {
        self.wallet.mint_begin(
            online,
            asset_id.to_string(),
            recipient,
            before_block,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            PROXY_ENDPOINT.clone(),
        )
    }

    #[cfg(feature = "electrum")]
    pub(crate) fn mint_end(&mut self, online: Online, signed_psbt: String) -> OperationResult {
        self.mint_end_result(online, signed_psbt).unwrap()
    }

    #[cfg(feature = "electrum")]
    pub(crate) fn mint_end_result(
        &mut self,
        online: Online,
        signed_psbt: String,
    ) -> Result<OperationResult, Error> {
        self.wallet.mint_end(online, signed_psbt)
    }

    #[cfg(feature = "electrum")]
    pub(crate) fn list_unspents_vanilla(
        &mut self,
        min_confirmations: Option<u8>,
    ) -> Vec<LocalOutput> {
        let min_confirmations = min_confirmations.unwrap_or(MIN_CONFIRMATIONS);
        self.wallet
            .list_unspents_vanilla(self.online, min_confirmations, false)
            .unwrap()
    }

    #[cfg(feature = "_online")]
    pub(crate) fn refresh_asset(&mut self, asset_id: &str) -> bool {
        self.refresh_result(Some(asset_id), &[])
            .unwrap()
            .transfers_changed()
    }

    #[cfg(feature = "_online")]
    pub(crate) fn refresh_all(&mut self) -> bool {
        let res = self.refresh_result(None, &[]).unwrap();
        let mut changed = res.transfers_changed();
        // a batch recipient that ACKs before the last one moves to WaitingBroadcast; do one more
        // pass so it can pick up the released TX and reach WaitingConfirmations
        if res
            .iter()
            .any(|(_, rt)| rt.updated_status == Some(TransferStatus::WaitingBroadcast))
        {
            changed |= self.refresh_result(None, &[]).unwrap().transfers_changed();
        }
        changed
    }

    #[cfg(feature = "electrum")]
    pub(crate) fn check_save_new_asset(
        &mut self,
        rcv_party: &mut SinglesigParty,
        asset_id: &str,
        assignment: Assignment,
    ) {
        let receive_data = rcv_party.witness_receive();
        let recipient_map = HashMap::from([(
            asset_id.to_owned(),
            vec![Recipient {
                assignment,
                recipient_id: receive_data.recipient_id.clone(),
                public_key: Some(receive_data.public_key.clone()),
                expiration_timestamp: Some(receive_data.expiration_timestamp),
                encryption: Encryption::Optional,
                witness_data: Some(WitnessData {
                    amount_sat: 1000,
                    blinding: None,
                }),
                transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            }],
        )]);
        let txid = self.send_retry(&recipient_map);
        assert!(!txid.is_empty());

        let consignment_path = self.wallet.get_send_consignment_path(asset_id, &txid);
        let consignment = RgbTransfer::load_file(consignment_path).unwrap();

        rcv_party
            .wallet
            .save_new_asset(rcv_party.online, consignment, txid)
            .unwrap();
    }

    #[cfg(feature = "_online")]
    pub(crate) fn send_retry(&mut self, recipient_map: &HashMap<String, Vec<Recipient>>) -> String {
        let start = Instant::now();
        let timeout = Duration::from_secs(10);
        loop {
            if start.elapsed() > timeout {
                panic!("send failed")
            }
            let result = self.send_result(recipient_map);
            if let Err(e) = result {
                println!("send error: {e}");
                std::thread::sleep(Duration::from_millis(500));
                self.wallet
                    .sync(
                        self.online,
                        SyncOptions {
                            keychain: SyncKeychain::Colored,
                            strategy: SyncStrategy::FastSync,
                        },
                    )
                    .unwrap();
                continue;
            }
            break result.unwrap().txid;
        }
    }

    #[cfg(feature = "_online")]
    pub(crate) fn send_result(
        &mut self,
        recipient_map: &HashMap<String, Vec<Recipient>>,
    ) -> Result<OperationResult, Error> {
        self.wallet.send(
            self.online,
            recipient_map.clone(),
            false,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            Some(PROXY_ENDPOINT.clone()),
        )
    }

    #[cfg(feature = "electrum")]
    pub(crate) fn send_begin_result(
        &mut self,
        recipient_map: &HashMap<String, Vec<Recipient>>,
    ) -> Result<SendBeginResult, Error> {
        self.wallet.send_begin(
            self.online,
            recipient_map.clone(),
            false,
            FEE_RATE,
            MIN_CONFIRMATIONS,
            default_send_expiration(),
            Some(PROXY_ENDPOINT.clone()),
            false,
        )
    }

    #[cfg(feature = "electrum")]
    pub(crate) fn send_btc(&mut self, address: &str, amount: u64) -> String {
        self.send_btc_result(address, amount).unwrap()
    }

    #[cfg(feature = "electrum")]
    pub(crate) fn send_btc_result(&mut self, address: &str, amount: u64) -> Result<String, Error> {
        self.wallet
            .send_btc(self.online, address.to_string(), amount, FEE_RATE, false)
    }

    #[cfg(feature = "electrum")]
    pub(crate) fn inflate_end_result(
        &mut self,
        signed_psbt: &str,
    ) -> Result<OperationResult, Error> {
        self.wallet
            .inflate_end(self.online, signed_psbt.to_string())
    }

    #[cfg(feature = "electrum")]
    pub(crate) fn drain_wallet(&mut self) {
        let mut rcv_wallet = get_test_wallet(false, None);
        self.drain_to(&rcv_wallet.get_address().unwrap());
    }

    #[cfg(feature = "electrum")]
    pub(crate) fn drain_to_result(&mut self, address: &str) -> Result<String, Error> {
        self.wallet
            .drain_to(self.online, address.to_string(), FEE_RATE)
    }

    #[cfg(feature = "electrum")]
    pub(crate) fn send(
        &mut self,
        recipient_map: HashMap<String, Vec<Recipient>>,
        fee_rate: u64,
        expiration_timestamp: Option<u64>,
    ) -> OperationResult {
        self.wallet
            .send(
                self.online,
                recipient_map,
                false,
                fee_rate,
                MIN_CONFIRMATIONS,
                expiration_timestamp.unwrap_or_else(default_send_expiration),
                Some(PROXY_ENDPOINT.clone()),
            )
            .unwrap()
    }

    #[cfg(feature = "electrum")]
    pub(crate) fn burn_end_result(&mut self, signed_psbt: &str) -> Result<OperationResult, Error> {
        self.wallet.burn_end(self.online, signed_psbt.to_string())
    }

    #[cfg(feature = "electrum")]
    pub(crate) fn drain_to_begin_result(
        &mut self,
        address: &str,
        fee_rate: u64,
    ) -> Result<String, Error> {
        self.wallet
            .drain_to_begin(self.online, address.to_string(), fee_rate, false)
    }

    /// The first script of the keychain, the one reused for the outputs the wallet creates for
    /// itself.
    #[cfg(feature = "electrum")]
    pub(crate) fn first_script(&self, keychain: KeychainKind) -> ScriptBuf {
        self.wallet
            .bdk_wallet()
            .peek_address(keychain, 0)
            .script_pubkey()
    }

    /// The first address of the keychain, the one reused for the outputs the wallet creates for
    /// itself.
    #[cfg(feature = "electrum")]
    pub(crate) fn first_address(&self, keychain: KeychainKind) -> String {
        self.wallet
            .bdk_wallet()
            .peek_address(keychain, 0)
            .address
            .to_string()
    }

    /// The scripts of the unspent outputs of the keychain.
    #[cfg(feature = "electrum")]
    pub(crate) fn unspent_scripts(&self, keychain: KeychainKind) -> Vec<ScriptBuf> {
        self.wallet
            .bdk_wallet()
            .list_unspent()
            .filter(|o| o.keychain == keychain)
            .map(|o| o.txout.script_pubkey)
            .collect()
    }

    /// The outputs of the wallet's TX with the given ID.
    #[cfg(feature = "electrum")]
    pub(crate) fn tx_outputs(&self, txid: &str) -> Vec<TxOut> {
        let bdk_txid: bdk_wallet::bitcoin::Txid = txid.parse().unwrap();
        self.wallet
            .bdk_wallet()
            .get_tx(bdk_txid)
            .unwrap()
            .tx_node
            .tx
            .output
            .clone()
    }

    /// The TXO of the colored output of the TX with the given ID, which must be the only one.
    #[cfg(feature = "electrum")]
    pub(crate) fn only_txo_of(&self, txid: &str) -> DbTxo {
        let mut txos = self.db_txos().into_iter().filter(|t| t.txid == txid);
        let txo = txos.next().unwrap();
        assert!(txos.next().is_none());
        txo
    }

    /// Fast sync of the colored keychain.
    #[cfg(feature = "electrum")]
    pub(crate) fn colored_fast_sync(&mut self) {
        self.sync(SyncOptions {
            keychain: SyncKeychain::Colored,
            strategy: SyncStrategy::FastSync,
        });
    }

    /// Check the status of the receive described by `receive_data` and that it was credited the
    /// given amount of the asset with ID `asset_id`.
    #[cfg(feature = "electrum")]
    pub(crate) fn check_receive(
        &self,
        asset_id: &str,
        receive_data: &ReceiveData,
        amount: u64,
        status: TransferStatus,
    ) {
        let transfers = self.list_transfers(Some(asset_id));
        let transfer = transfers
            .iter()
            .find(|t| t.batch_transfer_idx == receive_data.batch_transfer_idx)
            .unwrap();
        assert_eq!(transfer.status, status);
        assert_eq!(transfer.assignments, vec![Assignment::Fungible(amount)]);
    }
}
