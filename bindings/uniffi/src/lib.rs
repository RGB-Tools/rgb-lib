#![allow(clippy::large_const_arrays)]
#![allow(clippy::too_many_arguments)]

use std::{
    collections::HashMap,
    str::FromStr,
    sync::{Mutex, MutexGuard, RwLock, RwLockReadGuard},
};

use rgb_lib::{
    AssetSchema, Assignment as RgbLibAssignment, BitcoinNetwork, CloseMethod, Encryption,
    Error as RgbLibError, TransferStatus, TransportType, WalletTransactionType,
    keys::{Keys, WitnessVersion},
    no_wallet::{
        BundleFilter as RgbLibBundleFilter, ConsignmentInspection as RgbLibConsignmentInspection,
        Opout as RgbLibOpout, RgbBridgeLocationInfo as RgbLibRgbBridgeLocationInfo,
        RgbEvmContractInfo, RgbGenesisInfo as RgbLibRgbGenesisInfo, RgbMediaInfo,
        RgbRejectListInfo as RgbLibRgbRejectListInfo,
        TransitionMetadata as RgbLibTransitionMetadata,
    },
    wallet::{
        Address as RgbLibAddress, AssetBFA as RgbLibAssetBFA, AssetCFA,
        AssetFilter as RgbLibAssetFilter, AssetIFA as RgbLibAssetIFA, AssetNIA, AssetUDA,
        Assets as RgbLibAssets, AssignmentsCollection, Balance, BitcoindAuth as RgbLibBitcoindAuth,
        BlockTime, BtcBalance, BurnBeginResult, BurnDetails,
        ConsignmentValidation as RgbLibConsignmentValidation, Cosigner as CosignerData,
        EmbeddedMedia, EvmChain, HubInfo, IndexerConfig as RgbLibIndexerConfig,
        IndexerProtocol, InflateBeginResult, InflateDetails, InitOperationResult,
        Invoice as RgbLibInvoice, InvoiceData as RgbLibInvoiceData, LinkBeginResult, LinkDetails,
        Media, Metadata as RgbLibMetadata, MintBeginResult, MintDetails, MultisigKeys,
        MultisigOnlineOptions, MultisigVotingStatus as RgbLibMultisigVotingStatus,
        MultisigWallet as RgbLibMultisigWallet, Online, OnlineOptions as RgbLibOnlineOptions,
        Operation as RgbLibOperation, OperationInfo as RgbLibOperationInfo, OperationResult,
        Outpoint, PendingVanillaTx, ProofOfReserves, PsbtInputInfo, PsbtInspection, PsbtOutputInfo,
        ReceiveData, ReceivedMint, Recipient as RgbLibRecipient,
        RecipientInfo as RgbLibRecipientInfo, RecipientType, RefreshFilter, RefreshTransferStatus,
        RefreshedTransfer, RespondToOperation as RgbLibRespondToOperation,
        RgbAllocation as RgbLibRgbAllocation, RgbInputInfo as RgbLibRgbInputInfo,
        RgbInspection as RgbLibRgbInspection, RgbOperationInfo as RgbLibRgbOperationInfo,
        RgbOutputInfo as RgbLibRgbOutputInfo, RgbTransitionInfo as RgbLibRgbTransitionInfo,
        RgbWalletOpsOffline, RgbWalletOpsOnline, SendBeginResult, SendDetails, SinglesigKeys,
        SpvProofFill, SyncKeychain as RgbLibSyncKeychain, SyncOptions as RgbLibSyncOptions,
        SyncStrategy, Token, TokenLight, Transaction, TransactionType, Transfer as RgbLibTransfer,
        TransferKind, TransferScope as RgbLibTransferScope, TransferTransportEndpoint,
        TransitionGlobal as RgbLibTransitionGlobal, TransportEndpoint as RgbLibTransportEndpoint,
        TypeOfAssignment, TypeOfTransition, Unspent as RgbLibUnspent, UserRole, Utxo,
        ValidatedWitness as RgbLibValidatedWitness, ValidationOptions,
        ValidationWarning as RgbLibValidationWarning, Wallet as RgbLibWallet,
        WalletDescriptors, WitnessData, WitnessValidationStatus as RgbLibWitnessValidationStatus,
        WitnessWithoutProof,
    },
};

uniffi::include_scaffolding!("rgb-lib");

// temporary solution needed because the UDL Enum and Remote attributes are incompatible with each other
pub enum BitcoindAuth {
    UserPass { username: String, password: String },
    CookieFile { path: String },
}
impl From<BitcoindAuth> for RgbLibBitcoindAuth {
    fn from(orig: BitcoindAuth) -> Self {
        match orig {
            BitcoindAuth::UserPass { username, password } => {
                RgbLibBitcoindAuth::UserPass { username, password }
            }
            BitcoindAuth::CookieFile { path } => RgbLibBitcoindAuth::CookieFile { path },
        }
    }
}
pub enum IndexerConfig {
    Bitcoind { url: String, auth: BitcoindAuth },
    Electrum { url: String },
    Esplora { url: String },
}
impl From<IndexerConfig> for RgbLibIndexerConfig {
    fn from(orig: IndexerConfig) -> Self {
        match orig {
            IndexerConfig::Bitcoind { url, auth } => RgbLibIndexerConfig::Bitcoind {
                url,
                auth: auth.into(),
            },
            IndexerConfig::Electrum { url } => RgbLibIndexerConfig::Electrum { url },
            IndexerConfig::Esplora { url } => RgbLibIndexerConfig::Esplora { url },
        }
    }
}
pub struct OnlineOptions {
    pub indexer_config: IndexerConfig,
    pub skip_consistency_check: bool,
    pub vanilla_sync_lookback: u32,
    pub failed_witness_receive_grace_secs: u32,
    pub proxy_auth_keys: HashMap<String, String>,
    pub evm_chains: HashMap<u64, EvmChain>,
}
impl From<OnlineOptions> for RgbLibOnlineOptions {
    fn from(orig: OnlineOptions) -> Self {
        Self {
            indexer_config: orig.indexer_config.into(),
            skip_consistency_check: orig.skip_consistency_check,
            vanilla_sync_lookback: orig.vanilla_sync_lookback,
            failed_witness_receive_grace_secs: orig.failed_witness_receive_grace_secs,
            proxy_auth_keys: orig.proxy_auth_keys,
            evm_chains: orig.evm_chains,
        }
    }
}

// temporary solution needed because the UDL Enum and Remote attributes are incompatible with each
// other
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostgresConfig {
    pub url: String,
    pub schema: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DatabaseType {
    Sqlite,
    Postgres { config: PostgresConfig },
}

impl From<DatabaseType> for rgb_lib::wallet::DatabaseType {
    fn from(orig: DatabaseType) -> Self {
        match orig {
            DatabaseType::Sqlite => rgb_lib::wallet::DatabaseType::Sqlite,
            DatabaseType::Postgres { config } => {
                rgb_lib::wallet::DatabaseType::Postgres(rgb_lib::wallet::PostgresConfig {
                    url: config.url,
                    schema: config.schema,
                })
            }
        }
    }
}

impl From<rgb_lib::wallet::DatabaseType> for DatabaseType {
    fn from(orig: rgb_lib::wallet::DatabaseType) -> Self {
        match orig {
            rgb_lib::wallet::DatabaseType::Sqlite => DatabaseType::Sqlite,
            rgb_lib::wallet::DatabaseType::Postgres(config) => DatabaseType::Postgres {
                config: PostgresConfig {
                    url: config.url,
                    schema: config.schema,
                },
            },
        }
    }
}

#[derive(Debug, Clone)]
pub struct WalletData {
    pub data_dir: String,
    pub bitcoin_network: BitcoinNetwork,
    pub database_type: DatabaseType,
    pub max_allocations_per_utxo: u32,
    pub supported_schemas: Vec<AssetSchema>,
    pub allow_reckless_schemas: bool,
    pub address_reuse_vanilla: bool,
    pub address_reuse_colored_auto: bool,
}

impl From<WalletData> for rgb_lib::wallet::WalletData {
    fn from(orig: WalletData) -> Self {
        Self {
            data_dir: orig.data_dir,
            bitcoin_network: orig.bitcoin_network,
            database_type: orig.database_type.into(),
            max_allocations_per_utxo: orig.max_allocations_per_utxo,
            supported_schemas: orig.supported_schemas,
            allow_reckless_schemas: orig.allow_reckless_schemas,
            address_reuse_vanilla: orig.address_reuse_vanilla,
            address_reuse_colored_auto: orig.address_reuse_colored_auto,
        }
    }
}

impl From<rgb_lib::wallet::WalletData> for WalletData {
    fn from(orig: rgb_lib::wallet::WalletData) -> Self {
        Self {
            data_dir: orig.data_dir,
            bitcoin_network: orig.bitcoin_network,
            database_type: orig.database_type.into(),
            max_allocations_per_utxo: orig.max_allocations_per_utxo,
            supported_schemas: orig.supported_schemas,
            allow_reckless_schemas: orig.allow_reckless_schemas,
            address_reuse_vanilla: orig.address_reuse_vanilla,
            address_reuse_colored_auto: orig.address_reuse_colored_auto,
        }
    }
}

// temporary solution needed because the UDL Enum and Remote attributes are incompatible with each
// other
pub enum SyncKeychain {
    Colored,
    Vanilla { lookback: u32 },
}
impl From<RgbLibSyncKeychain> for SyncKeychain {
    fn from(orig: RgbLibSyncKeychain) -> Self {
        match orig {
            RgbLibSyncKeychain::Colored => SyncKeychain::Colored,
            RgbLibSyncKeychain::Vanilla { lookback } => SyncKeychain::Vanilla { lookback },
        }
    }
}
impl From<SyncKeychain> for RgbLibSyncKeychain {
    fn from(orig: SyncKeychain) -> Self {
        match orig {
            SyncKeychain::Colored => RgbLibSyncKeychain::Colored,
            SyncKeychain::Vanilla { lookback } => RgbLibSyncKeychain::Vanilla { lookback },
        }
    }
}
pub struct SyncOptions {
    pub keychain: SyncKeychain,
    pub strategy: SyncStrategy,
}
impl From<SyncOptions> for RgbLibSyncOptions {
    fn from(orig: SyncOptions) -> Self {
        Self {
            keychain: orig.keychain.into(),
            strategy: orig.strategy,
        }
    }
}

pub enum AssetFilter {
    AnyOrNone,
    None,
    Id { asset_id: String },
}
impl From<AssetFilter> for RgbLibAssetFilter {
    fn from(orig: AssetFilter) -> Self {
        match orig {
            AssetFilter::AnyOrNone => RgbLibAssetFilter::AnyOrNone,
            AssetFilter::None => RgbLibAssetFilter::None,
            AssetFilter::Id { asset_id } => RgbLibAssetFilter::Id(asset_id),
        }
    }
}

// temporary solution needed because the UDL Enum and Remote attributes are incompatible with each other
pub enum TransferScope {
    All,
    Txid { txid: String },
    BatchTransfer { batch_transfer_idx: i32 },
}
impl From<TransferScope> for RgbLibTransferScope {
    fn from(orig: TransferScope) -> Self {
        match orig {
            TransferScope::All => RgbLibTransferScope::All,
            TransferScope::Txid { txid } => RgbLibTransferScope::Txid(txid),
            TransferScope::BatchTransfer { batch_transfer_idx } => {
                RgbLibTransferScope::BatchTransfer(batch_transfer_idx)
            }
        }
    }
}

// temporary solution needed because the UDL Enum and Remote attributes are incompatible with each other
pub enum Assignment {
    Fungible { amount: u64 },
    NonFungible,
    InflationRight { amount: u64 },
    LinkRight,
    MintRight,
    Any,
}
impl From<RgbLibAssignment> for Assignment {
    fn from(orig: RgbLibAssignment) -> Self {
        match orig {
            RgbLibAssignment::Fungible(amount) => Assignment::Fungible { amount },
            RgbLibAssignment::NonFungible => Assignment::NonFungible,
            RgbLibAssignment::InflationRight(amount) => Assignment::InflationRight { amount },
            RgbLibAssignment::LinkRight => Assignment::LinkRight,
            RgbLibAssignment::MintRight => Assignment::MintRight,
            RgbLibAssignment::Any => Assignment::Any,
        }
    }
}
impl From<Assignment> for RgbLibAssignment {
    fn from(orig: Assignment) -> Self {
        match orig {
            Assignment::Fungible { amount } => RgbLibAssignment::Fungible(amount),
            Assignment::NonFungible => RgbLibAssignment::NonFungible,
            Assignment::InflationRight { amount } => RgbLibAssignment::InflationRight(amount),
            Assignment::LinkRight => RgbLibAssignment::LinkRight,
            Assignment::MintRight => RgbLibAssignment::MintRight,
            Assignment::Any => RgbLibAssignment::Any,
        }
    }
}
pub struct ConsignmentValidation {
    pub consignment_id: String,
    pub is_transfer: bool,
    pub asset_id: String,
    pub asset_schema: AssetSchema,
    pub safe_height: Option<u32>,
    pub witnesses: Vec<ValidatedWitness>,
    pub warnings: Vec<ValidationWarning>,
}
impl From<RgbLibConsignmentValidation> for ConsignmentValidation {
    fn from(orig: RgbLibConsignmentValidation) -> Self {
        Self {
            consignment_id: orig.consignment_id,
            is_transfer: orig.is_transfer,
            asset_id: orig.asset_id,
            asset_schema: orig.asset_schema,
            safe_height: orig.safe_height,
            witnesses: orig.witnesses.into_iter().map(|w| w.into()).collect(),
            warnings: orig.warnings.into_iter().map(|w| w.into()).collect(),
        }
    }
}

pub struct ValidatedWitness {
    pub txid: String,
    pub status: WitnessValidationStatus,
    pub from_consignment: bool,
}
impl From<RgbLibValidatedWitness> for ValidatedWitness {
    fn from(orig: RgbLibValidatedWitness) -> Self {
        Self {
            txid: orig.txid,
            status: orig.status.into(),
            from_consignment: orig.from_consignment,
        }
    }
}

// temporary solution needed because the UDL Enum and Remote attributes are incompatible with each other
pub enum WitnessValidationStatus {
    Mined { height: u32, timestamp: i64 },
    Tentative,
    Ignored,
    Archived,
}
impl From<RgbLibWitnessValidationStatus> for WitnessValidationStatus {
    fn from(orig: RgbLibWitnessValidationStatus) -> Self {
        match orig {
            RgbLibWitnessValidationStatus::Mined { height, timestamp } => {
                WitnessValidationStatus::Mined { height, timestamp }
            }
            RgbLibWitnessValidationStatus::Tentative => WitnessValidationStatus::Tentative,
            RgbLibWitnessValidationStatus::Ignored => WitnessValidationStatus::Ignored,
            RgbLibWitnessValidationStatus::Archived => WitnessValidationStatus::Archived,
        }
    }
}

// temporary solution needed because the UDL Enum and Remote attributes are incompatible with each other
pub enum ValidationWarning {
    UnsafeHistory { txids: Vec<String> },
    InvalidSpvProof { bundle_id: String, txid: String },
    Other { details: String },
}
impl From<RgbLibValidationWarning> for ValidationWarning {
    fn from(orig: RgbLibValidationWarning) -> Self {
        match orig {
            RgbLibValidationWarning::UnsafeHistory { txids } => {
                ValidationWarning::UnsafeHistory { txids }
            }
            RgbLibValidationWarning::InvalidSpvProof { bundle_id, txid } => {
                ValidationWarning::InvalidSpvProof { bundle_id, txid }
            }
            RgbLibValidationWarning::Other { details } => ValidationWarning::Other { details },
        }
    }
}

pub struct InvoiceData {
    pub recipient_id: String,
    pub asset_schema: Option<AssetSchema>,
    pub asset_id: Option<String>,
    pub assignment: Assignment,
    pub assignment_name: Option<String>,
    pub network: BitcoinNetwork,
    pub expiration_timestamp: Option<u64>,
    pub transport_endpoints: Vec<String>,
    pub public_key: Option<String>,
    pub encryption: Encryption,
    pub unknown_query_params: HashMap<String, String>,
}
impl From<RgbLibInvoiceData> for InvoiceData {
    fn from(orig: RgbLibInvoiceData) -> Self {
        Self {
            recipient_id: orig.recipient_id,
            asset_schema: orig.asset_schema,
            asset_id: orig.asset_id,
            assignment: orig.assignment.into(),
            assignment_name: orig.assignment_name,
            network: orig.network,
            expiration_timestamp: orig.expiration_timestamp,
            transport_endpoints: orig.transport_endpoints,
            public_key: orig.public_key,
            encryption: orig.encryption,
            unknown_query_params: orig.unknown_query_params,
        }
    }
}
impl From<InvoiceData> for RgbLibInvoiceData {
    fn from(orig: InvoiceData) -> Self {
        RgbLibInvoiceData {
            recipient_id: orig.recipient_id,
            asset_schema: orig.asset_schema,
            asset_id: orig.asset_id,
            assignment: orig.assignment.into(),
            assignment_name: orig.assignment_name,
            network: orig.network,
            expiration_timestamp: orig.expiration_timestamp,
            transport_endpoints: orig.transport_endpoints,
            public_key: orig.public_key,
            encryption: orig.encryption,
            unknown_query_params: orig.unknown_query_params,
        }
    }
}
pub struct Recipient {
    pub recipient_id: String,
    pub witness_data: Option<WitnessData>,
    pub assignment: Assignment,
    pub transport_endpoints: Vec<String>,
    pub public_key: Option<String>,
    pub encryption: Encryption,
    pub expiration_timestamp: Option<u64>,
}
impl From<RgbLibRecipient> for Recipient {
    fn from(orig: RgbLibRecipient) -> Self {
        Self {
            recipient_id: orig.recipient_id,
            witness_data: orig.witness_data,
            assignment: orig.assignment.into(),
            transport_endpoints: orig.transport_endpoints,
            public_key: orig.public_key,
            encryption: orig.encryption,
            expiration_timestamp: orig.expiration_timestamp,
        }
    }
}
impl From<Recipient> for RgbLibRecipient {
    fn from(orig: Recipient) -> Self {
        Self {
            recipient_id: orig.recipient_id,
            witness_data: orig.witness_data,
            assignment: orig.assignment.into(),
            transport_endpoints: orig.transport_endpoints,
            public_key: orig.public_key,
            encryption: orig.encryption,
            expiration_timestamp: orig.expiration_timestamp,
        }
    }
}
pub struct RgbAllocation {
    pub asset_id: Option<String>,
    pub assignment: Assignment,
    pub settled: bool,
}
impl From<RgbLibRgbAllocation> for RgbAllocation {
    fn from(orig: RgbLibRgbAllocation) -> Self {
        Self {
            asset_id: orig.asset_id,
            assignment: orig.assignment.into(),
            settled: orig.settled,
        }
    }
}
impl From<RgbAllocation> for RgbLibRgbAllocation {
    fn from(orig: RgbAllocation) -> Self {
        Self {
            asset_id: orig.asset_id,
            assignment: orig.assignment.into(),
            settled: orig.settled,
        }
    }
}
pub struct Transfer {
    pub idx: i32,
    pub batch_transfer_idx: i32,
    pub created_at: i64,
    pub updated_at: i64,
    pub status: TransferStatus,
    pub requested_assignment: Option<Assignment>,
    pub assignments: Vec<Assignment>,
    pub kind: TransferKind,
    pub txid: Option<String>,
    pub recipient_id: Option<String>,
    pub receive_utxo: Option<Outpoint>,
    pub change_utxos: Vec<Outpoint>,
    pub expiration_timestamp: Option<u64>,
    pub transport_endpoints: Vec<TransferTransportEndpoint>,
    pub sender_transport_endpoint: Option<String>,
    pub invoice_string: Option<String>,
    pub consignment_path: Option<String>,
    pub psbt_path: Option<String>,
}
impl From<RgbLibTransfer> for Transfer {
    fn from(orig: RgbLibTransfer) -> Self {
        Self {
            idx: orig.idx,
            batch_transfer_idx: orig.batch_transfer_idx,
            created_at: orig.created_at,
            updated_at: orig.updated_at,
            status: orig.status,
            requested_assignment: orig.requested_assignment.map(|a| a.into()),
            assignments: orig.assignments.into_iter().map(|a| a.into()).collect(),
            kind: orig.kind,
            txid: orig.txid,
            recipient_id: orig.recipient_id,
            receive_utxo: orig.receive_utxo,
            change_utxos: orig.change_utxos,
            expiration_timestamp: orig.expiration_timestamp,
            transport_endpoints: orig.transport_endpoints,
            sender_transport_endpoint: orig.sender_transport_endpoint,
            invoice_string: orig.invoice_string.clone(),
            consignment_path: orig.consignment_path.clone(),
            psbt_path: orig.psbt_path.clone(),
        }
    }
}
impl From<Transfer> for RgbLibTransfer {
    fn from(orig: Transfer) -> Self {
        Self {
            idx: orig.idx,
            batch_transfer_idx: orig.batch_transfer_idx,
            created_at: orig.created_at,
            updated_at: orig.updated_at,
            status: orig.status,
            requested_assignment: orig.requested_assignment.map(|a| a.into()),
            assignments: orig.assignments.into_iter().map(|a| a.into()).collect(),
            kind: orig.kind,
            txid: orig.txid,
            recipient_id: orig.recipient_id,
            receive_utxo: orig.receive_utxo,
            change_utxos: orig.change_utxos,
            expiration_timestamp: orig.expiration_timestamp,
            transport_endpoints: orig.transport_endpoints,
            sender_transport_endpoint: orig.sender_transport_endpoint,
            invoice_string: orig.invoice_string.clone(),
            consignment_path: orig.consignment_path.clone(),
            psbt_path: orig.psbt_path.clone(),
        }
    }
}
pub struct Unspent {
    pub utxo: Utxo,
    pub rgb_allocations: Vec<RgbAllocation>,
    pub pending_blinded: u32,
}
impl From<RgbLibUnspent> for Unspent {
    fn from(orig: RgbLibUnspent) -> Self {
        Self {
            utxo: orig.utxo,
            rgb_allocations: orig.rgb_allocations.into_iter().map(|a| a.into()).collect(),
            pending_blinded: orig.pending_blinded,
        }
    }
}
impl From<Unspent> for RgbLibUnspent {
    fn from(orig: Unspent) -> Self {
        Self {
            utxo: orig.utxo,
            rgb_allocations: orig.rgb_allocations.into_iter().map(|a| a.into()).collect(),
            pending_blinded: orig.pending_blinded,
        }
    }
}
pub struct Opout {
    pub opid: String,
    pub assignment_type: TypeOfAssignment,
    pub index: u16,
}
impl From<RgbLibOpout> for Opout {
    fn from(orig: RgbLibOpout) -> Self {
        Self {
            opid: orig.opid,
            assignment_type: orig.assignment_type,
            index: orig.index,
        }
    }
}
impl From<Opout> for RgbLibOpout {
    fn from(orig: Opout) -> Self {
        Self {
            opid: orig.opid,
            assignment_type: orig.assignment_type,
            index: orig.index,
        }
    }
}
pub struct RgbInputInfo {
    pub opout: Opout,
    pub vin: Option<u32>,
    pub assignment: Option<Assignment>,
}
impl From<RgbLibRgbInputInfo> for RgbInputInfo {
    fn from(orig: RgbLibRgbInputInfo) -> Self {
        Self {
            opout: orig.opout.into(),
            vin: orig.vin,
            assignment: orig.assignment.map(|a| a.into()),
        }
    }
}
impl From<RgbInputInfo> for RgbLibRgbInputInfo {
    fn from(orig: RgbInputInfo) -> Self {
        Self {
            opout: orig.opout.into(),
            vin: orig.vin,
            assignment: orig.assignment.map(|a| a.into()),
        }
    }
}
pub struct RgbOutputInfo {
    pub txid: Option<String>,
    pub vout: Option<u32>,
    pub blinding: Option<u64>,
    pub assignment: Assignment,
    pub is_concealed: bool,
    pub recipient_id: Option<String>,
    pub is_ours: Option<bool>,
    pub is_terminal: Option<bool>,
}
impl From<RgbLibRgbOutputInfo> for RgbOutputInfo {
    fn from(orig: RgbLibRgbOutputInfo) -> Self {
        Self {
            txid: orig.txid,
            vout: orig.vout,
            blinding: orig.blinding,
            assignment: orig.assignment.into(),
            is_concealed: orig.is_concealed,
            recipient_id: orig.recipient_id,
            is_ours: orig.is_ours,
            is_terminal: orig.is_terminal,
        }
    }
}
impl From<RgbOutputInfo> for RgbLibRgbOutputInfo {
    fn from(orig: RgbOutputInfo) -> Self {
        Self {
            txid: orig.txid,
            vout: orig.vout,
            blinding: orig.blinding,
            assignment: orig.assignment.into(),
            is_concealed: orig.is_concealed,
            recipient_id: orig.recipient_id,
            is_ours: orig.is_ours,
            is_terminal: orig.is_terminal,
        }
    }
}
pub enum TransitionGlobal {
    IssuedSupply { amount: u64 },
    BurnedAsset { amount: u64 },
    BurnedInflation { amount: u64 },
    BurnReason { reason: String },
    LinkedToContract { contract_id: String },
}
impl From<RgbLibTransitionGlobal> for TransitionGlobal {
    fn from(orig: RgbLibTransitionGlobal) -> Self {
        match orig {
            RgbLibTransitionGlobal::IssuedSupply(amount) => {
                TransitionGlobal::IssuedSupply { amount }
            }
            RgbLibTransitionGlobal::BurnedAsset(amount) => TransitionGlobal::BurnedAsset { amount },
            RgbLibTransitionGlobal::BurnedInflation(amount) => {
                TransitionGlobal::BurnedInflation { amount }
            }
            RgbLibTransitionGlobal::BurnReason(reason) => TransitionGlobal::BurnReason { reason },
            RgbLibTransitionGlobal::LinkedToContract(contract_id) => {
                TransitionGlobal::LinkedToContract { contract_id }
            }
        }
    }
}
impl From<TransitionGlobal> for RgbLibTransitionGlobal {
    fn from(orig: TransitionGlobal) -> Self {
        match orig {
            TransitionGlobal::IssuedSupply { amount } => {
                RgbLibTransitionGlobal::IssuedSupply(amount)
            }
            TransitionGlobal::BurnedAsset { amount } => RgbLibTransitionGlobal::BurnedAsset(amount),
            TransitionGlobal::BurnedInflation { amount } => {
                RgbLibTransitionGlobal::BurnedInflation(amount)
            }
            TransitionGlobal::BurnReason { reason } => RgbLibTransitionGlobal::BurnReason(reason),
            TransitionGlobal::LinkedToContract { contract_id } => {
                RgbLibTransitionGlobal::LinkedToContract(contract_id)
            }
        }
    }
}
pub enum BundleFilter {
    All,
    Terminals,
    Witness { txid: String },
}
impl From<BundleFilter> for RgbLibBundleFilter {
    fn from(orig: BundleFilter) -> Self {
        match orig {
            BundleFilter::All => RgbLibBundleFilter::All,
            BundleFilter::Terminals => RgbLibBundleFilter::Terminals,
            BundleFilter::Witness { txid } => RgbLibBundleFilter::Witness(txid),
        }
    }
}
pub enum TransitionMetadata {
    AllowedInflation { amount: u64 },
    BeforeBlock { block: u64 },
}
impl From<RgbLibTransitionMetadata> for TransitionMetadata {
    fn from(orig: RgbLibTransitionMetadata) -> Self {
        match orig {
            RgbLibTransitionMetadata::AllowedInflation(amount) => {
                TransitionMetadata::AllowedInflation { amount }
            }
            RgbLibTransitionMetadata::BeforeBlock(block) => {
                TransitionMetadata::BeforeBlock { block }
            }
        }
    }
}
impl From<TransitionMetadata> for RgbLibTransitionMetadata {
    fn from(orig: TransitionMetadata) -> Self {
        match orig {
            TransitionMetadata::AllowedInflation { amount } => {
                RgbLibTransitionMetadata::AllowedInflation(amount)
            }
            TransitionMetadata::BeforeBlock { block } => {
                RgbLibTransitionMetadata::BeforeBlock(block)
            }
        }
    }
}
pub struct RgbTransitionInfo {
    pub r#type: TypeOfTransition,
    pub opid: String,
    pub inputs: Vec<RgbInputInfo>,
    pub outputs: Vec<RgbOutputInfo>,
    pub globals: Vec<TransitionGlobal>,
    pub metadata: Vec<TransitionMetadata>,
}
impl From<RgbLibRgbTransitionInfo> for RgbTransitionInfo {
    fn from(orig: RgbLibRgbTransitionInfo) -> Self {
        Self {
            r#type: orig.r#type,
            opid: orig.opid,
            inputs: orig.inputs.into_iter().map(|i| i.into()).collect(),
            outputs: orig.outputs.into_iter().map(|o| o.into()).collect(),
            globals: orig.globals.into_iter().map(|g| g.into()).collect(),
            metadata: orig.metadata.into_iter().map(|m| m.into()).collect(),
        }
    }
}
impl From<RgbTransitionInfo> for RgbLibRgbTransitionInfo {
    fn from(orig: RgbTransitionInfo) -> Self {
        Self {
            r#type: orig.r#type,
            opid: orig.opid,
            inputs: orig.inputs.into_iter().map(|i| i.into()).collect(),
            outputs: orig.outputs.into_iter().map(|o| o.into()).collect(),
            globals: orig.globals.into_iter().map(|g| g.into()).collect(),
            metadata: orig.metadata.into_iter().map(|m| m.into()).collect(),
        }
    }
}
pub struct RgbOperationInfo {
    pub asset_id: String,
    pub committed_transition_count: u32,
    pub committed_input_count: u32,
    pub transitions: Vec<RgbTransitionInfo>,
}
impl From<RgbLibRgbOperationInfo> for RgbOperationInfo {
    fn from(orig: RgbLibRgbOperationInfo) -> Self {
        Self {
            asset_id: orig.asset_id,
            committed_transition_count: orig.committed_transition_count,
            committed_input_count: orig.committed_input_count,
            transitions: orig.transitions.into_iter().map(|t| t.into()).collect(),
        }
    }
}
impl From<RgbOperationInfo> for RgbLibRgbOperationInfo {
    fn from(orig: RgbOperationInfo) -> Self {
        Self {
            asset_id: orig.asset_id,
            committed_transition_count: orig.committed_transition_count,
            committed_input_count: orig.committed_input_count,
            transitions: orig.transitions.into_iter().map(|t| t.into()).collect(),
        }
    }
}
pub struct RgbInspection {
    pub txid: String,
    pub close_method: CloseMethod,
    pub commitment_hex: String,
    pub operations: Vec<RgbOperationInfo>,
}
impl From<RgbLibRgbInspection> for RgbInspection {
    fn from(orig: RgbLibRgbInspection) -> Self {
        Self {
            txid: orig.txid,
            close_method: orig.close_method,
            commitment_hex: orig.commitment_hex,
            operations: orig.operations.into_iter().map(|a| a.into()).collect(),
        }
    }
}
impl From<RgbInspection> for RgbLibRgbInspection {
    fn from(orig: RgbInspection) -> Self {
        Self {
            txid: orig.txid,
            close_method: orig.close_method,
            commitment_hex: orig.commitment_hex,
            operations: orig.operations.into_iter().map(|a| a.into()).collect(),
        }
    }
}
pub enum RgbBridgeLocationInfo {
    Evm { contract: RgbEvmContractInfo },
}
impl From<RgbLibRgbBridgeLocationInfo> for RgbBridgeLocationInfo {
    fn from(orig: RgbLibRgbBridgeLocationInfo) -> Self {
        match orig {
            RgbLibRgbBridgeLocationInfo::Evm(contract) => RgbBridgeLocationInfo::Evm { contract },
        }
    }
}
impl From<RgbBridgeLocationInfo> for RgbLibRgbBridgeLocationInfo {
    fn from(orig: RgbBridgeLocationInfo) -> Self {
        match orig {
            RgbBridgeLocationInfo::Evm { contract } => RgbLibRgbBridgeLocationInfo::Evm(contract),
        }
    }
}
pub enum RgbRejectListInfo {
    Url { url: String },
    Evm { contract: RgbEvmContractInfo },
}
impl From<RgbLibRgbRejectListInfo> for RgbRejectListInfo {
    fn from(orig: RgbLibRgbRejectListInfo) -> Self {
        match orig {
            RgbLibRgbRejectListInfo::Url(url) => RgbRejectListInfo::Url { url },
            RgbLibRgbRejectListInfo::Evm(contract) => RgbRejectListInfo::Evm { contract },
        }
    }
}
impl From<RgbRejectListInfo> for RgbLibRgbRejectListInfo {
    fn from(orig: RgbRejectListInfo) -> Self {
        match orig {
            RgbRejectListInfo::Url { url } => RgbLibRgbRejectListInfo::Url(url),
            RgbRejectListInfo::Evm { contract } => RgbLibRgbRejectListInfo::Evm(contract),
        }
    }
}
pub struct AssetIFA {
    pub asset_id: String,
    pub ticker: String,
    pub name: String,
    pub details: Option<String>,
    pub precision: u8,
    pub initial_supply: u64,
    pub max_supply: u64,
    pub known_circulating_supply: u64,
    pub timestamp: i64,
    pub added_at: i64,
    pub balance: Balance,
    pub media: Option<Media>,
    pub reject_list: Option<RgbRejectListInfo>,
}
impl From<RgbLibAssetIFA> for AssetIFA {
    fn from(orig: RgbLibAssetIFA) -> Self {
        Self {
            asset_id: orig.asset_id,
            ticker: orig.ticker,
            name: orig.name,
            details: orig.details,
            precision: orig.precision,
            initial_supply: orig.initial_supply,
            max_supply: orig.max_supply,
            known_circulating_supply: orig.known_circulating_supply,
            timestamp: orig.timestamp,
            added_at: orig.added_at,
            balance: orig.balance,
            media: orig.media,
            reject_list: orig.reject_list.map(|l| l.into()),
        }
    }
}
pub struct AssetBFA {
    pub asset_id: String,
    pub ticker: String,
    pub name: String,
    pub details: Option<String>,
    pub precision: u8,
    pub known_circulating_supply: u64,
    pub timestamp: i64,
    pub added_at: i64,
    pub balance: Balance,
    pub media: Option<Media>,
    pub bridge_location: RgbBridgeLocationInfo,
    pub reject_list: Option<RgbRejectListInfo>,
}
impl From<RgbLibAssetBFA> for AssetBFA {
    fn from(orig: RgbLibAssetBFA) -> Self {
        Self {
            asset_id: orig.asset_id,
            ticker: orig.ticker,
            name: orig.name,
            details: orig.details,
            precision: orig.precision,
            known_circulating_supply: orig.known_circulating_supply,
            timestamp: orig.timestamp,
            added_at: orig.added_at,
            balance: orig.balance,
            media: orig.media,
            bridge_location: orig.bridge_location.into(),
            reject_list: orig.reject_list.map(|l| l.into()),
        }
    }
}
pub struct Assets {
    pub nia: Option<Vec<AssetNIA>>,
    pub uda: Option<Vec<AssetUDA>>,
    pub cfa: Option<Vec<AssetCFA>>,
    pub ifa: Option<Vec<AssetIFA>>,
    pub bfa: Option<Vec<AssetBFA>>,
}
impl From<RgbLibAssets> for Assets {
    fn from(orig: RgbLibAssets) -> Self {
        Self {
            nia: orig.nia,
            uda: orig.uda,
            cfa: orig.cfa,
            ifa: orig
                .ifa
                .map(|assets| assets.into_iter().map(|a| a.into()).collect()),
            bfa: orig
                .bfa
                .map(|assets| assets.into_iter().map(|a| a.into()).collect()),
        }
    }
}
pub struct Metadata {
    pub asset_schema: AssetSchema,
    pub initial_supply: u64,
    pub max_supply: u64,
    pub known_circulating_supply: u64,
    pub timestamp: i64,
    pub name: String,
    pub precision: u8,
    pub ticker: Option<String>,
    pub details: Option<String>,
    pub token: Option<Token>,
    pub bridge_location: Option<RgbBridgeLocationInfo>,
    pub reject_list: Option<RgbRejectListInfo>,
    pub linked_from_contract: Option<String>,
    pub linked_to_contract: Option<String>,
}
impl From<RgbLibMetadata> for Metadata {
    fn from(orig: RgbLibMetadata) -> Self {
        Self {
            asset_schema: orig.asset_schema,
            initial_supply: orig.initial_supply,
            max_supply: orig.max_supply,
            known_circulating_supply: orig.known_circulating_supply,
            timestamp: orig.timestamp,
            name: orig.name,
            precision: orig.precision,
            ticker: orig.ticker,
            details: orig.details,
            token: orig.token,
            bridge_location: orig.bridge_location.map(|l| l.into()),
            reject_list: orig.reject_list.map(|l| l.into()),
            linked_from_contract: orig.linked_from_contract,
            linked_to_contract: orig.linked_to_contract,
        }
    }
}
pub struct RgbGenesisInfo {
    pub chain_net: String,
    pub timestamp: i64,
    pub issuer: String,
    pub name: String,
    pub ticker: Option<String>,
    pub details: Option<String>,
    pub precision: u8,
    pub issued_supply: Option<u64>,
    pub max_supply: Option<u64>,
    pub linked_from_contract: Option<String>,
    pub bridge_location: Option<RgbBridgeLocationInfo>,
    pub reject_list: Option<RgbRejectListInfo>,
    pub media: Vec<RgbMediaInfo>,
    pub outputs: Vec<RgbOutputInfo>,
}
impl From<RgbLibRgbGenesisInfo> for RgbGenesisInfo {
    fn from(orig: RgbLibRgbGenesisInfo) -> Self {
        Self {
            chain_net: orig.chain_net,
            timestamp: orig.timestamp,
            issuer: orig.issuer,
            name: orig.name,
            ticker: orig.ticker,
            details: orig.details,
            precision: orig.precision,
            issued_supply: orig.issued_supply,
            max_supply: orig.max_supply,
            linked_from_contract: orig.linked_from_contract,
            bridge_location: orig.bridge_location.map(|l| l.into()),
            reject_list: orig.reject_list.map(|l| l.into()),
            media: orig.media,
            outputs: orig.outputs.into_iter().map(|o| o.into()).collect(),
        }
    }
}
impl From<RgbGenesisInfo> for RgbLibRgbGenesisInfo {
    fn from(orig: RgbGenesisInfo) -> Self {
        Self {
            chain_net: orig.chain_net,
            timestamp: orig.timestamp,
            issuer: orig.issuer,
            name: orig.name,
            ticker: orig.ticker,
            details: orig.details,
            precision: orig.precision,
            issued_supply: orig.issued_supply,
            max_supply: orig.max_supply,
            linked_from_contract: orig.linked_from_contract,
            bridge_location: orig.bridge_location.map(|l| l.into()),
            reject_list: orig.reject_list.map(|l| l.into()),
            media: orig.media,
            outputs: orig.outputs.into_iter().map(|o| o.into()).collect(),
        }
    }
}
pub struct ConsignmentInspection {
    pub consignment_id: String,
    pub version: u8,
    pub is_transfer: bool,
    pub asset_id: String,
    pub asset_schema: AssetSchema,
    pub genesis: RgbGenesisInfo,
    pub witnesses: Vec<RgbInspection>,
}
impl From<RgbLibConsignmentInspection> for ConsignmentInspection {
    fn from(orig: RgbLibConsignmentInspection) -> Self {
        Self {
            consignment_id: orig.consignment_id,
            version: orig.version,
            is_transfer: orig.is_transfer,
            asset_id: orig.asset_id,
            asset_schema: orig.asset_schema,
            genesis: orig.genesis.into(),
            witnesses: orig.witnesses.into_iter().map(|w| w.into()).collect(),
        }
    }
}
impl From<ConsignmentInspection> for RgbLibConsignmentInspection {
    fn from(orig: ConsignmentInspection) -> Self {
        Self {
            consignment_id: orig.consignment_id,
            version: orig.version,
            is_transfer: orig.is_transfer,
            asset_id: orig.asset_id,
            asset_schema: orig.asset_schema,
            genesis: orig.genesis.into(),
            witnesses: orig.witnesses.into_iter().map(|w| w.into()).collect(),
        }
    }
}

// temporary solution needed because the UDL Enum and Remote attributes are incompatible with each other
pub enum Operation {
    CreateUtxosToReview {
        psbt: String,
        status: MultisigVotingStatus,
    },
    CreateUtxosPending {
        status: MultisigVotingStatus,
    },
    CreateUtxosCompleted {
        txid: String,
        status: MultisigVotingStatus,
    },
    CreateUtxosDiscarded {
        status: MultisigVotingStatus,
    },
    SendBtcToReview {
        psbt: String,
        status: MultisigVotingStatus,
    },
    SendBtcPending {
        status: MultisigVotingStatus,
    },
    SendBtcCompleted {
        txid: String,
        status: MultisigVotingStatus,
    },
    SendBtcDiscarded {
        status: MultisigVotingStatus,
    },
    SendToReview {
        psbt: String,
        details: SendDetails,
        status: MultisigVotingStatus,
    },
    SendPending {
        details: SendDetails,
        status: MultisigVotingStatus,
    },
    SendCompleted {
        txid: String,
        details: SendDetails,
        status: MultisigVotingStatus,
    },
    SendDiscarded {
        details: SendDetails,
        status: MultisigVotingStatus,
    },
    InflationToReview {
        psbt: String,
        details: InflateDetails,
        status: MultisigVotingStatus,
    },
    InflationPending {
        details: InflateDetails,
        status: MultisigVotingStatus,
    },
    InflationCompleted {
        txid: String,
        details: InflateDetails,
        status: MultisigVotingStatus,
    },
    InflationDiscarded {
        details: InflateDetails,
        status: MultisigVotingStatus,
    },
    BurnToReview {
        psbt: String,
        details: BurnDetails,
        status: MultisigVotingStatus,
    },
    BurnPending {
        details: BurnDetails,
        status: MultisigVotingStatus,
    },
    BurnCompleted {
        txid: String,
        details: BurnDetails,
        status: MultisigVotingStatus,
    },
    BurnDiscarded {
        details: BurnDetails,
        status: MultisigVotingStatus,
    },
    IssuanceCompleted {
        asset_id: String,
    },
    BlindReceiveCompleted {
        details: ReceiveData,
    },
    WitnessReceiveCompleted {
        details: ReceiveData,
    },
}
pub struct MultisigVotingStatus {
    pub acked_by: Vec<String>,
    pub nacked_by: Vec<String>,
    pub threshold: u8,
    pub my_response: Option<bool>,
}

impl From<RgbLibMultisigVotingStatus> for MultisigVotingStatus {
    fn from(orig: RgbLibMultisigVotingStatus) -> Self {
        Self {
            acked_by: orig.acked_by.into_iter().collect(),
            nacked_by: orig.nacked_by.into_iter().collect(),
            threshold: orig.threshold,
            my_response: orig.my_response,
        }
    }
}
impl From<MultisigVotingStatus> for RgbLibMultisigVotingStatus {
    fn from(orig: MultisigVotingStatus) -> Self {
        Self {
            acked_by: orig.acked_by.into_iter().collect(),
            nacked_by: orig.nacked_by.into_iter().collect(),
            threshold: orig.threshold,
            my_response: orig.my_response,
        }
    }
}

impl From<RgbLibOperation> for Operation {
    fn from(orig: RgbLibOperation) -> Self {
        match orig {
            RgbLibOperation::CreateUtxosToReview { psbt, status } => {
                Operation::CreateUtxosToReview {
                    psbt,
                    status: status.into(),
                }
            }
            RgbLibOperation::CreateUtxosPending { status } => Operation::CreateUtxosPending {
                status: status.into(),
            },
            RgbLibOperation::CreateUtxosCompleted { txid, status } => {
                Operation::CreateUtxosCompleted {
                    txid,
                    status: status.into(),
                }
            }
            RgbLibOperation::CreateUtxosDiscarded { status } => Operation::CreateUtxosDiscarded {
                status: status.into(),
            },
            RgbLibOperation::SendBtcToReview { psbt, status } => Operation::SendBtcToReview {
                psbt,
                status: status.into(),
            },
            RgbLibOperation::SendBtcPending { status } => Operation::SendBtcPending {
                status: status.into(),
            },
            RgbLibOperation::SendBtcCompleted { txid, status } => Operation::SendBtcCompleted {
                txid,
                status: status.into(),
            },
            RgbLibOperation::SendBtcDiscarded { status } => Operation::SendBtcDiscarded {
                status: status.into(),
            },
            RgbLibOperation::SendToReview {
                psbt,
                details,
                status,
            } => Operation::SendToReview {
                psbt,
                details,
                status: status.into(),
            },
            RgbLibOperation::SendPending { details, status } => Operation::SendPending {
                details,
                status: status.into(),
            },
            RgbLibOperation::SendCompleted {
                txid,
                details,
                status,
            } => Operation::SendCompleted {
                txid,
                details,
                status: status.into(),
            },
            RgbLibOperation::SendDiscarded { details, status } => Operation::SendDiscarded {
                details,
                status: status.into(),
            },
            RgbLibOperation::InflationToReview {
                psbt,
                details,
                status,
            } => Operation::InflationToReview {
                psbt,
                details,
                status: status.into(),
            },
            RgbLibOperation::InflationPending { status, details } => Operation::InflationPending {
                details,
                status: status.into(),
            },
            RgbLibOperation::InflationCompleted {
                txid,
                details,
                status,
            } => Operation::InflationCompleted {
                txid,
                details,
                status: status.into(),
            },
            RgbLibOperation::InflationDiscarded { details, status } => {
                Operation::InflationDiscarded {
                    details,
                    status: status.into(),
                }
            }
            RgbLibOperation::BurnToReview {
                psbt,
                details,
                status,
            } => Operation::BurnToReview {
                psbt,
                details,
                status: status.into(),
            },
            RgbLibOperation::BurnPending { status, details } => Operation::BurnPending {
                details,
                status: status.into(),
            },
            RgbLibOperation::BurnCompleted {
                txid,
                details,
                status,
            } => Operation::BurnCompleted {
                txid,
                details,
                status: status.into(),
            },
            RgbLibOperation::BurnDiscarded { details, status } => Operation::BurnDiscarded {
                details,
                status: status.into(),
            },
            RgbLibOperation::IssuanceCompleted { asset_id } => {
                Operation::IssuanceCompleted { asset_id }
            }
            RgbLibOperation::BlindReceiveCompleted { details } => {
                Operation::BlindReceiveCompleted { details }
            }
            RgbLibOperation::WitnessReceiveCompleted { details } => {
                Operation::WitnessReceiveCompleted { details }
            }
        }
    }
}
impl From<Operation> for RgbLibOperation {
    fn from(orig: Operation) -> Self {
        match orig {
            Operation::CreateUtxosToReview { psbt, status } => {
                RgbLibOperation::CreateUtxosToReview {
                    psbt,
                    status: status.into(),
                }
            }
            Operation::CreateUtxosPending { status } => RgbLibOperation::CreateUtxosPending {
                status: status.into(),
            },
            Operation::CreateUtxosCompleted { txid, status } => {
                RgbLibOperation::CreateUtxosCompleted {
                    txid,
                    status: status.into(),
                }
            }
            Operation::CreateUtxosDiscarded { status } => RgbLibOperation::CreateUtxosDiscarded {
                status: status.into(),
            },
            Operation::SendBtcToReview { psbt, status } => RgbLibOperation::SendBtcToReview {
                psbt,
                status: status.into(),
            },
            Operation::SendBtcPending { status } => RgbLibOperation::SendBtcPending {
                status: status.into(),
            },
            Operation::SendBtcCompleted { txid, status } => RgbLibOperation::SendBtcCompleted {
                txid,
                status: status.into(),
            },
            Operation::SendBtcDiscarded { status } => RgbLibOperation::SendBtcDiscarded {
                status: status.into(),
            },
            Operation::SendToReview {
                psbt,
                details,
                status,
            } => RgbLibOperation::SendToReview {
                psbt,
                details,
                status: status.into(),
            },
            Operation::SendPending { details, status } => RgbLibOperation::SendPending {
                details,
                status: status.into(),
            },
            Operation::SendCompleted {
                txid,
                details,
                status,
            } => RgbLibOperation::SendCompleted {
                txid,
                details,
                status: status.into(),
            },
            Operation::SendDiscarded { details, status } => RgbLibOperation::SendDiscarded {
                details,
                status: status.into(),
            },
            Operation::InflationToReview {
                psbt,
                details,
                status,
            } => RgbLibOperation::InflationToReview {
                psbt,
                details,
                status: status.into(),
            },
            Operation::InflationPending { status, details } => RgbLibOperation::InflationPending {
                details,
                status: status.into(),
            },
            Operation::InflationCompleted {
                txid,
                details,
                status,
            } => RgbLibOperation::InflationCompleted {
                txid,
                details,
                status: status.into(),
            },
            Operation::InflationDiscarded { details, status } => {
                RgbLibOperation::InflationDiscarded {
                    details,
                    status: status.into(),
                }
            }
            Operation::BurnToReview {
                psbt,
                details,
                status,
            } => RgbLibOperation::BurnToReview {
                psbt,
                details,
                status: status.into(),
            },
            Operation::BurnPending { status, details } => RgbLibOperation::BurnPending {
                details,
                status: status.into(),
            },
            Operation::BurnCompleted {
                txid,
                details,
                status,
            } => RgbLibOperation::BurnCompleted {
                txid,
                details,
                status: status.into(),
            },
            Operation::BurnDiscarded { details, status } => RgbLibOperation::BurnDiscarded {
                details,
                status: status.into(),
            },
            Operation::IssuanceCompleted { asset_id } => {
                RgbLibOperation::IssuanceCompleted { asset_id }
            }
            Operation::BlindReceiveCompleted { details } => {
                RgbLibOperation::BlindReceiveCompleted { details }
            }
            Operation::WitnessReceiveCompleted { details } => {
                RgbLibOperation::WitnessReceiveCompleted { details }
            }
        }
    }
}
pub struct OperationInfo {
    pub operation_idx: i32,
    pub initiator_xpub: String,
    pub operation: Operation,
}
impl From<RgbLibOperationInfo> for OperationInfo {
    fn from(orig: RgbLibOperationInfo) -> Self {
        Self {
            operation_idx: orig.operation_idx,
            initiator_xpub: orig.initiator_xpub,
            operation: orig.operation.into(),
        }
    }
}

// temporary solution needed because the UDL Enum and Remote attributes are incompatible with each other
pub enum RespondToOperation {
    Ack { signed_psbt: String },
    Nack,
}
impl From<RgbLibRespondToOperation> for RespondToOperation {
    fn from(orig: RgbLibRespondToOperation) -> Self {
        match orig {
            RgbLibRespondToOperation::Ack(signed_psbt) => RespondToOperation::Ack { signed_psbt },
            RgbLibRespondToOperation::Nack => RespondToOperation::Nack,
        }
    }
}
impl From<RespondToOperation> for RgbLibRespondToOperation {
    fn from(orig: RespondToOperation) -> Self {
        match orig {
            RespondToOperation::Ack { signed_psbt } => RgbLibRespondToOperation::Ack(signed_psbt),
            RespondToOperation::Nack => RgbLibRespondToOperation::Nack,
        }
    }
}

fn check_indexer_url(
    indexer_url: String,
    bitcoind_auth: Option<BitcoindAuth>,
    bitcoin_network: BitcoinNetwork,
) -> Result<IndexerProtocol, RgbLibError> {
    let bitcoind_auth = bitcoind_auth.map(RgbLibBitcoindAuth::from);
    rgb_lib::wallet::check_indexer_url(&indexer_url, bitcoind_auth.as_ref(), bitcoin_network)
}

fn generate_keys(bitcoin_network: BitcoinNetwork, witness_version: WitnessVersion) -> Keys {
    rgb_lib::keys::generate_keys(bitcoin_network, witness_version)
}

fn restore_keys(
    bitcoin_network: BitcoinNetwork,
    mnemonic: String,
    witness_version: WitnessVersion,
) -> Result<Keys, RgbLibError> {
    rgb_lib::keys::restore_keys(bitcoin_network, mnemonic, witness_version)
}

fn restore_backup(
    backup_path: String,
    password: String,
    data_dir: String,
) -> Result<(), RgbLibError> {
    rgb_lib::wallet::restore_backup(&backup_path, &password, &data_dir)
}

fn inspect_consignment(
    consignment_path: String,
    bundle_filter: BundleFilter,
) -> Result<ConsignmentInspection, RgbLibError> {
    rgb_lib::no_wallet::inspect_consignment(consignment_path, bundle_filter.into())
        .map(|i| i.into())
}

fn inspect_fascia(
    psbt: String,
    fascia_path: String,
    entropy: Option<u64>,
    max_fascia_size: u64,
    max_bundles: u32,
    bitcoin_network: BitcoinNetwork,
) -> Result<RgbInspection, RgbLibError> {
    rgb_lib::no_wallet::inspect_fascia(
        psbt,
        fascia_path,
        entropy,
        max_fascia_size,
        max_bundles,
        bitcoin_network,
    )
    .map(|i| i.into())
}

fn validate_consignment(
    consignment_path: String,
    indexer_config: IndexerConfig,
    evm_rpc_urls: HashMap<u64, String>,
    min_confirmations: Option<u8>,
    options: ValidationOptions,
) -> Result<ConsignmentValidation, RgbLibError> {
    rgb_lib::no_wallet::validate_consignment(
        &consignment_path,
        &indexer_config.into(),
        &evm_rpc_urls,
        min_confirmations,
        &options,
    )
    .map(|v| v.into())
}

fn fill_spv_proofs(
    consignment_path: String,
    indexer_config: IndexerConfig,
) -> Result<SpvProofFill, RgbLibError> {
    rgb_lib::no_wallet::fill_spv_proofs(&consignment_path, &indexer_config.into())
}

struct RecipientInfo {
    recipient_info: RwLock<RgbLibRecipientInfo>,
}

impl RecipientInfo {
    fn new(recipient_id: String) -> Result<Self, RgbLibError> {
        Ok(RecipientInfo {
            recipient_info: RwLock::new(RgbLibRecipientInfo::new(recipient_id)?),
        })
    }

    fn _get_recipient_info(&self) -> RwLockReadGuard<'_, RgbLibRecipientInfo> {
        self.recipient_info.read().expect("recipient_info")
    }

    fn network(&self) -> BitcoinNetwork {
        self._get_recipient_info().network
    }

    fn recipient_type(&self) -> RecipientType {
        self._get_recipient_info().recipient_type
    }
}

struct TransportEndpoint {
    transport_endpoint: RwLock<RgbLibTransportEndpoint>,
}

impl TransportEndpoint {
    fn new(transport_endpoint: String) -> Result<Self, RgbLibError> {
        Ok(TransportEndpoint {
            transport_endpoint: RwLock::new(RgbLibTransportEndpoint::new(transport_endpoint)?),
        })
    }

    fn _get_transport_endpoint(&self) -> RwLockReadGuard<'_, RgbLibTransportEndpoint> {
        self.transport_endpoint.read().expect("transport_endpoint")
    }

    fn transport_type(&self) -> TransportType {
        self._get_transport_endpoint().transport_type()
    }
}

struct Address {
    _address: RwLock<RgbLibAddress>,
}

impl Address {
    fn new(address_string: String, bitcoin_network: BitcoinNetwork) -> Result<Self, RgbLibError> {
        Ok(Address {
            _address: RwLock::new(RgbLibAddress::new(address_string, bitcoin_network)?),
        })
    }
}

struct Cosigner {
    cosigner: RwLock<CosignerData>,
}

impl Cosigner {
    fn new(cosigner_string: String) -> Result<Self, RgbLibError> {
        Ok(Cosigner {
            cosigner: RwLock::new(CosignerData::from_str(&cosigner_string)?),
        })
    }

    fn from_data(data: CosignerData) -> Result<Self, RgbLibError> {
        Ok(Cosigner {
            cosigner: RwLock::new(data),
        })
    }

    fn _get_cosigner(&self) -> RwLockReadGuard<'_, CosignerData> {
        self.cosigner.read().expect("cosigner")
    }

    fn cosigner_string(&self) -> String {
        self._get_cosigner().to_string()
    }

    fn cosigner_data(&self) -> CosignerData {
        self._get_cosigner().clone()
    }
}

struct Invoice {
    invoice: RwLock<RgbLibInvoice>,
}

impl Invoice {
    fn new(invoice_string: String) -> Result<Self, RgbLibError> {
        Ok(Invoice {
            invoice: RwLock::new(RgbLibInvoice::new(invoice_string)?),
        })
    }

    fn _get_invoice(&self) -> RwLockReadGuard<'_, RgbLibInvoice> {
        self.invoice.read().expect("invoice")
    }

    fn invoice_data(&self) -> InvoiceData {
        self._get_invoice().invoice_data().into()
    }

    fn invoice_string(&self) -> String {
        self._get_invoice().invoice_string()
    }
}

struct Wallet {
    wallet_mutex: Mutex<RgbLibWallet>,
}

impl Wallet {
    fn new(wallet_data: WalletData, keys: SinglesigKeys) -> Result<Self, RgbLibError> {
        Ok(Wallet {
            wallet_mutex: Mutex::new(RgbLibWallet::new(wallet_data.into(), keys)?),
        })
    }

    fn load(
        data_dir: String,
        master_fingerprint: String,
        mnemonic: Option<String>,
    ) -> Result<Self, RgbLibError> {
        Ok(Wallet {
            wallet_mutex: Mutex::new(RgbLibWallet::load(
                &data_dir,
                &master_fingerprint,
                mnemonic,
            )?),
        })
    }

    fn _get_wallet(&self) -> MutexGuard<'_, RgbLibWallet> {
        self.wallet_mutex.lock().expect("wallet")
    }

    fn get_wallet_data(&self) -> WalletData {
        self._get_wallet().get_wallet_data().into()
    }

    fn get_keys(&self) -> SinglesigKeys {
        self._get_wallet().get_keys()
    }

    fn get_descriptors(&self) -> WalletDescriptors {
        self._get_wallet().get_descriptors()
    }

    fn get_wallet_dir(&self) -> String {
        self._get_wallet()
            .get_wallet_dir()
            .to_string_lossy()
            .to_string()
    }

    fn get_media_dir(&self) -> String {
        self._get_wallet()
            .get_media_dir()
            .to_string_lossy()
            .to_string()
    }

    fn backup(&self, backup_path: String, password: String) -> Result<(), RgbLibError> {
        self._get_wallet().backup(&backup_path, &password)
    }

    fn backup_info(&self) -> Result<bool, RgbLibError> {
        self._get_wallet().backup_info()
    }

    fn blind_receive(
        &self,
        online: Option<Online>,
        asset_id: Option<String>,
        assignment: Assignment,
        expiration_timestamp: u64,
        transport_endpoints: Vec<String>,
        min_confirmations: u8,
        encryption: Option<Encryption>,
        quota: Option<u32>,
    ) -> Result<ReceiveData, RgbLibError> {
        self._get_wallet().blind_receive(
            online,
            asset_id,
            assignment.into(),
            expiration_timestamp,
            transport_endpoints,
            min_confirmations,
            encryption,
            quota,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn witness_receive(
        &self,
        online: Option<Online>,
        asset_id: Option<String>,
        assignment: Assignment,
        expiration_timestamp: u64,
        transport_endpoints: Vec<String>,
        min_confirmations: u8,
        encryption: Option<Encryption>,
        quota: Option<u32>,
        address: Option<String>,
    ) -> Result<ReceiveData, RgbLibError> {
        self._get_wallet().witness_receive(
            online,
            asset_id,
            assignment.into(),
            expiration_timestamp,
            transport_endpoints,
            min_confirmations,
            encryption,
            quota,
            address,
        )
    }

    fn finalize_psbt(&self, signed_psbt: String) -> Result<String, RgbLibError> {
        self._get_wallet().finalize_psbt(signed_psbt, None)
    }

    fn sign_psbt(&self, unsigned_psbt: String) -> Result<String, RgbLibError> {
        self._get_wallet().sign_psbt(unsigned_psbt, None)
    }

    fn create_utxos(
        &self,
        online: Online,
        up_to: bool,
        num: Option<u8>,
        size: Option<u32>,
        fee_rate: u64,
        skip_sync: bool,
    ) -> Result<u8, RgbLibError> {
        self._get_wallet()
            .create_utxos(online, up_to, num, size, fee_rate, skip_sync)
    }

    fn create_utxos_begin(
        &self,
        online: Online,
        up_to: bool,
        num: Option<u8>,
        size: Option<u32>,
        fee_rate: u64,
        skip_sync: bool,
        dry_run: bool,
    ) -> Result<String, RgbLibError> {
        self._get_wallet()
            .create_utxos_begin(online, up_to, num, size, fee_rate, skip_sync, dry_run)
    }

    fn create_utxos_end(&self, online: Online, signed_psbt: String) -> Result<u8, RgbLibError> {
        self._get_wallet().create_utxos_end(online, signed_psbt)
    }

    fn delete_transfers(
        &self,
        batch_transfer_idx: Option<i32>,
        no_asset_only: bool,
    ) -> Result<bool, RgbLibError> {
        self._get_wallet()
            .delete_transfers(batch_transfer_idx, no_asset_only)
    }

    fn drain_to(
        &self,
        online: Online,
        address: String,
        fee_rate: u64,
    ) -> Result<String, RgbLibError> {
        self._get_wallet().drain_to(online, address, fee_rate)
    }

    fn drain_to_begin(
        &self,
        online: Online,
        address: String,
        fee_rate: u64,
        dry_run: bool,
    ) -> Result<String, RgbLibError> {
        self._get_wallet()
            .drain_to_begin(online, address, fee_rate, dry_run)
    }

    fn drain_to_end(&self, online: Online, signed_psbt: String) -> Result<String, RgbLibError> {
        self._get_wallet().drain_to_end(online, signed_psbt)
    }

    fn export_contract(
        &self,
        asset_id: String,
        destination_dir: String,
    ) -> Result<String, RgbLibError> {
        self._get_wallet()
            .export_contract(asset_id, destination_dir)
    }

    fn fail_transfers(
        &self,
        online: Online,
        batch_transfer_idx: Option<i32>,
        no_asset_only: bool,
        skip_sync: bool,
    ) -> Result<bool, RgbLibError> {
        self._get_wallet()
            .fail_transfers(online, batch_transfer_idx, no_asset_only, skip_sync)
    }

    fn get_address(&self) -> Result<String, RgbLibError> {
        self._get_wallet().get_address()
    }

    fn get_asset_balance(&self, asset_id: String) -> Result<Balance, RgbLibError> {
        self._get_wallet().get_asset_balance(asset_id)
    }

    fn get_btc_balance(
        &self,
        online: Option<Online>,
        skip_sync: bool,
    ) -> Result<BtcBalance, RgbLibError> {
        self._get_wallet().get_btc_balance(online, skip_sync)
    }

    fn get_asset_metadata(&self, asset_id: String) -> Result<Metadata, RgbLibError> {
        self._get_wallet()
            .get_asset_metadata(asset_id)
            .map(|m| m.into())
    }

    fn get_fee_estimation(&self, online: Online, blocks: u16) -> Result<f64, RgbLibError> {
        self._get_wallet().get_fee_estimation(online, blocks)
    }

    fn go_online(&self, online_options: OnlineOptions) -> Result<Online, RgbLibError> {
        self._get_wallet().go_online(online_options.into())
    }

    fn burn(
        &self,
        online: Online,
        asset_id: String,
        amount: u64,
        burn_reason: Option<String>,
        fee_rate: u64,
        min_confirmations: u8,
    ) -> Result<OperationResult, RgbLibError> {
        self._get_wallet().burn(
            online,
            asset_id,
            amount,
            burn_reason,
            fee_rate,
            min_confirmations,
        )
    }

    fn burn_begin(
        &self,
        online: Online,
        asset_id: String,
        amount: u64,
        burn_reason: Option<String>,
        fee_rate: u64,
        min_confirmations: u8,
        dry_run: bool,
    ) -> Result<BurnBeginResult, RgbLibError> {
        self._get_wallet().burn_begin(
            online,
            asset_id,
            amount,
            burn_reason,
            fee_rate,
            min_confirmations,
            dry_run,
        )
    }

    fn burn_end(
        &self,
        online: Online,
        signed_psbt: String,
    ) -> Result<OperationResult, RgbLibError> {
        self._get_wallet().burn_end(online, signed_psbt)
    }

    fn import_contract(
        &self,
        contract_path: String,
        media_file_paths: Vec<String>,
    ) -> Result<(), RgbLibError> {
        self._get_wallet()
            .import_contract(contract_path, media_file_paths)
    }

    fn inflate(
        &self,
        online: Online,
        asset_id: String,
        inflation_amounts: Vec<u64>,
        fee_rate: u64,
        min_confirmations: u8,
    ) -> Result<OperationResult, RgbLibError> {
        self._get_wallet().inflate(
            online,
            asset_id,
            inflation_amounts,
            fee_rate,
            min_confirmations,
        )
    }

    fn inflate_begin(
        &self,
        online: Online,
        asset_id: String,
        inflation_amounts: Vec<u64>,
        fee_rate: u64,
        min_confirmations: u8,
        dry_run: bool,
    ) -> Result<InflateBeginResult, RgbLibError> {
        self._get_wallet().inflate_begin(
            online,
            asset_id,
            inflation_amounts,
            fee_rate,
            min_confirmations,
            dry_run,
        )
    }

    fn inflate_end(
        &self,
        online: Online,
        signed_psbt: String,
    ) -> Result<OperationResult, RgbLibError> {
        self._get_wallet().inflate_end(online, signed_psbt)
    }

    fn issue_asset_nia(
        &self,
        ticker: String,
        name: String,
        precision: u8,
        amounts: Vec<u64>,
    ) -> Result<AssetNIA, RgbLibError> {
        self._get_wallet()
            .issue_asset_nia(ticker, name, precision, amounts)
    }

    fn issue_asset_uda(
        &self,
        ticker: String,
        name: String,
        details: Option<String>,
        precision: u8,
        media_file_path: Option<String>,
        attachments_file_paths: Vec<String>,
    ) -> Result<AssetUDA, RgbLibError> {
        self._get_wallet().issue_asset_uda(
            ticker,
            name,
            details,
            precision,
            media_file_path,
            attachments_file_paths,
        )
    }

    fn issue_asset_cfa(
        &self,
        name: String,
        details: Option<String>,
        precision: u8,
        amounts: Vec<u64>,
        file_path: Option<String>,
    ) -> Result<AssetCFA, RgbLibError> {
        self._get_wallet()
            .issue_asset_cfa(name, details, precision, amounts, file_path)
    }

    #[allow(clippy::too_many_arguments)]
    fn issue_asset_ifa(
        &self,
        ticker: String,
        name: String,
        precision: u8,
        amounts: Vec<u64>,
        inflation_amounts: Vec<u64>,
        reject_list_url: Option<String>,
        link_right: bool,
        linked_from_contract: Option<String>,
        skip_contract_checks: bool,
    ) -> Result<AssetIFA, RgbLibError> {
        self._get_wallet()
            .issue_asset_ifa(
                ticker,
                name,
                precision,
                amounts,
                inflation_amounts,
                reject_list_url,
                link_right,
                linked_from_contract,
                skip_contract_checks,
            )
            .map(|a| a.into())
    }

    #[allow(clippy::too_many_arguments)]
    fn issue_asset_bfa(
        &self,
        ticker: String,
        name: String,
        precision: u8,
        mint_rights: u8,
        chain_id: u64,
        contract_address: String,
        reject_list_address: Option<String>,
        link_right: bool,
        linked_from_contract: Option<String>,
        skip_contract_checks: bool,
    ) -> Result<AssetBFA, RgbLibError> {
        self._get_wallet()
            .issue_asset_bfa(
                ticker,
                name,
                precision,
                mint_rights,
                chain_id,
                contract_address,
                reject_list_address,
                link_right,
                linked_from_contract,
                skip_contract_checks,
            )
            .map(|a| a.into())
    }

    fn link(
        &self,
        online: Online,
        asset_id: String,
        linked_to_contract: String,
        fee_rate: u64,
        min_confirmations: u8,
        skip_contract_checks: bool,
    ) -> Result<OperationResult, RgbLibError> {
        self._get_wallet().link(
            online,
            asset_id,
            linked_to_contract,
            fee_rate,
            min_confirmations,
            skip_contract_checks,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn link_begin(
        &self,
        online: Online,
        asset_id: String,
        linked_to_contract: String,
        fee_rate: u64,
        min_confirmations: u8,
        skip_contract_checks: bool,
        dry_run: bool,
    ) -> Result<LinkBeginResult, RgbLibError> {
        self._get_wallet().link_begin(
            online,
            asset_id,
            linked_to_contract,
            fee_rate,
            min_confirmations,
            skip_contract_checks,
            dry_run,
        )
    }

    fn link_end(
        &self,
        online: Online,
        signed_psbt: String,
    ) -> Result<OperationResult, RgbLibError> {
        self._get_wallet().link_end(online, signed_psbt)
    }

    fn list_assets(&self, filter_asset_schemas: Vec<AssetSchema>) -> Result<Assets, RgbLibError> {
        self._get_wallet()
            .list_assets(filter_asset_schemas)
            .map(|a| a.into())
    }

    fn list_transactions(
        &self,
        online: Option<Online>,
        skip_sync: bool,
    ) -> Result<Vec<Transaction>, RgbLibError> {
        self._get_wallet().list_transactions(online, skip_sync)
    }

    fn list_transfers(
        &self,
        asset_filter: AssetFilter,
        scope: TransferScope,
    ) -> Result<Vec<Transfer>, RgbLibError> {
        Ok(self
            ._get_wallet()
            .list_transfers(asset_filter.into(), scope.into())?
            .into_iter()
            .map(|t| t.into())
            .collect())
    }

    fn list_unspents(
        &self,
        online: Option<Online>,
        settled_only: bool,
        skip_sync: bool,
    ) -> Result<Vec<Unspent>, RgbLibError> {
        Ok(self
            ._get_wallet()
            .list_unspents(online, settled_only, skip_sync)?
            .into_iter()
            .map(|u| u.into())
            .collect())
    }

    fn mint_begin(
        &self,
        online: Online,
        asset_id: String,
        recipient: Recipient,
        before_block: u64,
        fee_rate: u64,
        min_confirmations: u8,
        sender_transport_endpoint: String,
    ) -> Result<MintBeginResult, RgbLibError> {
        self._get_wallet().mint_begin(
            online,
            asset_id,
            recipient.into(),
            before_block,
            fee_rate,
            min_confirmations,
            sender_transport_endpoint,
        )
    }

    fn mint_end(
        &self,
        online: Online,
        signed_psbt: String,
    ) -> Result<OperationResult, RgbLibError> {
        self._get_wallet().mint_end(online, signed_psbt)
    }

    fn refresh(
        &self,
        online: Online,
        asset_id: Option<String>,
        filter: Vec<RefreshFilter>,
        skip_sync: bool,
    ) -> Result<HashMap<i32, RefreshedTransfer>, RgbLibError> {
        self._get_wallet()
            .refresh(online, asset_id, filter, skip_sync)
    }

    fn send(
        &self,
        online: Online,
        recipient_map: HashMap<String, Vec<Recipient>>,
        donation: bool,
        fee_rate: u64,
        min_confirmations: u8,
        expiration_timestamp: u64,
        sender_transport_endpoint: Option<String>,
    ) -> Result<OperationResult, RgbLibError> {
        self._get_wallet().send(
            online,
            _convert_recipient_map(recipient_map),
            donation,
            fee_rate,
            min_confirmations,
            expiration_timestamp,
            sender_transport_endpoint,
        )
    }

    fn send_begin(
        &self,
        online: Online,
        recipient_map: HashMap<String, Vec<Recipient>>,
        donation: bool,
        fee_rate: u64,
        min_confirmations: u8,
        expiration_timestamp: u64,
        sender_transport_endpoint: Option<String>,
        dry_run: bool,
    ) -> Result<SendBeginResult, RgbLibError> {
        self._get_wallet().send_begin(
            online,
            _convert_recipient_map(recipient_map),
            donation,
            fee_rate,
            min_confirmations,
            expiration_timestamp,
            sender_transport_endpoint,
            dry_run,
        )
    }

    fn send_end(
        &self,
        online: Online,
        signed_psbt: String,
    ) -> Result<OperationResult, RgbLibError> {
        self._get_wallet().send_end(online, signed_psbt)
    }

    fn provide_out_of_band_consignment(
        &self,
        online: Online,
        consignment_path: String,
        media_file_paths: Vec<String>,
    ) -> Result<HashMap<i32, RefreshedTransfer>, RgbLibError> {
        self._get_wallet().provide_out_of_band_consignment(
            online,
            consignment_path,
            media_file_paths,
        )
    }

    fn provide_out_of_band_ack(
        &self,
        online: Online,
        recipient_id: String,
    ) -> Result<Option<OperationResult>, RgbLibError> {
        self._get_wallet()
            .provide_out_of_band_ack(online, recipient_id)
    }

    fn send_btc(
        &self,
        online: Online,
        address: String,
        amount: u64,
        fee_rate: u64,
        skip_sync: bool,
    ) -> Result<String, RgbLibError> {
        self._get_wallet()
            .send_btc(online, address, amount, fee_rate, skip_sync)
    }

    fn send_btc_begin(
        &self,
        online: Online,
        address: String,
        amount: u64,
        fee_rate: u64,
        skip_sync: bool,
        dry_run: bool,
    ) -> Result<String, RgbLibError> {
        self._get_wallet()
            .send_btc_begin(online, address, amount, fee_rate, skip_sync, dry_run)
    }

    fn send_btc_end(&self, online: Online, signed_psbt: String) -> Result<String, RgbLibError> {
        self._get_wallet().send_btc_end(online, signed_psbt)
    }

    fn sync(&self, online: Online, options: SyncOptions) -> Result<(), RgbLibError> {
        self._get_wallet().sync(online, options.into())
    }

    fn get_received_mint(&self, recipient_id: String) -> Result<Vec<ReceivedMint>, RgbLibError> {
        self._get_wallet().get_received_mint(recipient_id)
    }

    fn inspect_psbt(&self, psbt: String) -> Result<PsbtInspection, RgbLibError> {
        self._get_wallet().inspect_psbt(psbt)
    }

    fn inspect_fascia(
        &self,
        psbt: String,
        fascia_path: String,
        entropy: Option<u64>,
        max_fascia_size: u64,
        max_bundles: u32,
    ) -> Result<RgbInspection, RgbLibError> {
        Ok(self
            ._get_wallet()
            .inspect_fascia(psbt, fascia_path, entropy, max_fascia_size, max_bundles)?
            .into())
    }

    fn list_pending_vanilla_txs(&self) -> Result<Vec<PendingVanillaTx>, RgbLibError> {
        self._get_wallet().list_pending_vanilla_txs()
    }

    fn abort_pending_vanilla_tx(&self, txid: String) -> Result<(), RgbLibError> {
        self._get_wallet().abort_pending_vanilla_tx(txid)
    }
}

fn _convert_recipient_map(
    recipient_map: HashMap<String, Vec<Recipient>>,
) -> HashMap<String, Vec<RgbLibRecipient>> {
    recipient_map
        .into_iter()
        .map(|(key, recipients)| {
            let new_recipients = recipients.into_iter().map(Into::into).collect();
            (key, new_recipients)
        })
        .collect()
}

uniffi::deps::static_assertions::assert_impl_all!(Wallet: Sync, Send);

struct MultisigWallet {
    wallet_mutex: Mutex<RgbLibMultisigWallet>,
}

impl MultisigWallet {
    fn new(wallet_data: WalletData, keys: MultisigKeys) -> Result<Self, RgbLibError> {
        Ok(MultisigWallet {
            wallet_mutex: Mutex::new(RgbLibMultisigWallet::new(wallet_data.into(), keys)?),
        })
    }

    fn _get_wallet(&self) -> MutexGuard<'_, RgbLibMultisigWallet> {
        self.wallet_mutex.lock().expect("wallet")
    }

    fn get_wallet_data(&self) -> WalletData {
        self._get_wallet().get_wallet_data().into()
    }

    fn get_keys(&self) -> MultisigKeys {
        self._get_wallet().get_keys()
    }

    fn get_descriptors(&self) -> WalletDescriptors {
        self._get_wallet().get_descriptors()
    }

    fn get_local_last_processed_operation_idx(&self) -> Result<i32, RgbLibError> {
        self._get_wallet().get_local_last_processed_operation_idx()
    }

    fn get_wallet_dir(&self) -> String {
        self._get_wallet()
            .get_wallet_dir()
            .to_string_lossy()
            .to_string()
    }

    fn get_media_dir(&self) -> String {
        self._get_wallet()
            .get_media_dir()
            .to_string_lossy()
            .to_string()
    }

    fn backup(&self, backup_path: String, password: String) -> Result<(), RgbLibError> {
        self._get_wallet().backup(&backup_path, &password)
    }

    fn backup_info(&self) -> Result<bool, RgbLibError> {
        self._get_wallet().backup_info()
    }

    fn blind_receive(
        &self,
        online: Online,
        asset_id: Option<String>,
        assignment: Assignment,
        expiration_timestamp: u64,
        transport_endpoints: Vec<String>,
        min_confirmations: u8,
        encryption: Option<Encryption>,
    ) -> Result<ReceiveData, RgbLibError> {
        self._get_wallet().blind_receive(
            online,
            asset_id,
            assignment.into(),
            expiration_timestamp,
            transport_endpoints,
            min_confirmations,
            encryption,
        )
    }

    fn witness_receive(
        &self,
        online: Online,
        asset_id: Option<String>,
        assignment: Assignment,
        expiration_timestamp: u64,
        transport_endpoints: Vec<String>,
        min_confirmations: u8,
        encryption: Option<Encryption>,
    ) -> Result<ReceiveData, RgbLibError> {
        self._get_wallet().witness_receive(
            online,
            asset_id,
            assignment.into(),
            expiration_timestamp,
            transport_endpoints,
            min_confirmations,
            encryption,
        )
    }

    fn finalize_psbt(&self, signed_psbt: String) -> Result<String, RgbLibError> {
        self._get_wallet().finalize_psbt(signed_psbt, None)
    }

    fn create_utxos_init(
        &self,
        online: Online,
        up_to: bool,
        num: Option<u8>,
        size: Option<u32>,
        fee_rate: u64,
        skip_sync: bool,
    ) -> Result<InitOperationResult, RgbLibError> {
        self._get_wallet()
            .create_utxos_init(online, up_to, num, size, fee_rate, skip_sync)
    }

    fn delete_transfers(
        &self,
        batch_transfer_idx: Option<i32>,
        no_asset_only: bool,
    ) -> Result<bool, RgbLibError> {
        self._get_wallet()
            .delete_transfers(batch_transfer_idx, no_asset_only)
    }

    fn export_contract(
        &self,
        asset_id: String,
        destination_dir: String,
    ) -> Result<String, RgbLibError> {
        self._get_wallet()
            .export_contract(asset_id, destination_dir)
    }

    fn fail_transfers(
        &self,
        online: Online,
        batch_transfer_idx: Option<i32>,
        no_asset_only: bool,
        skip_sync: bool,
    ) -> Result<bool, RgbLibError> {
        self._get_wallet()
            .fail_transfers(online, batch_transfer_idx, no_asset_only, skip_sync)
    }

    fn get_asset_balance(&self, asset_id: String) -> Result<Balance, RgbLibError> {
        self._get_wallet().get_asset_balance(asset_id)
    }

    fn get_btc_balance(
        &self,
        online: Option<Online>,
        skip_sync: bool,
    ) -> Result<BtcBalance, RgbLibError> {
        self._get_wallet().get_btc_balance(online, skip_sync)
    }

    fn get_asset_metadata(&self, asset_id: String) -> Result<Metadata, RgbLibError> {
        self._get_wallet()
            .get_asset_metadata(asset_id)
            .map(|m| m.into())
    }

    fn get_fee_estimation(&self, online: Online, blocks: u16) -> Result<f64, RgbLibError> {
        self._get_wallet().get_fee_estimation(online, blocks)
    }

    fn go_online(
        &self,
        online_options: OnlineOptions,
        multisig_online_options: MultisigOnlineOptions,
    ) -> Result<Online, RgbLibError> {
        let mut wallet = self.wallet_mutex.lock().expect("wallet");
        wallet.go_online(online_options.into(), multisig_online_options)
    }

    fn hub_info(&self, online: Online) -> Result<HubInfo, RgbLibError> {
        self._get_wallet().hub_info(online)
    }

    fn burn_init(
        &self,
        online: Online,
        asset_id: String,
        amount: u64,
        burn_reason: Option<String>,
        fee_rate: u64,
        min_confirmations: u8,
    ) -> Result<InitOperationResult, RgbLibError> {
        self._get_wallet().burn_init(
            online,
            asset_id,
            amount,
            burn_reason,
            fee_rate,
            min_confirmations,
        )
    }

    fn inflate_init(
        &self,
        online: Online,
        asset_id: String,
        inflation_amounts: Vec<u64>,
        fee_rate: u64,
        min_confirmations: u8,
    ) -> Result<InitOperationResult, RgbLibError> {
        self._get_wallet().inflate_init(
            online,
            asset_id,
            inflation_amounts,
            fee_rate,
            min_confirmations,
        )
    }

    fn issue_asset_nia(
        &self,
        online: Online,
        ticker: String,
        name: String,
        precision: u8,
        amounts: Vec<u64>,
    ) -> Result<AssetNIA, RgbLibError> {
        self._get_wallet()
            .issue_asset_nia(online, ticker, name, precision, amounts)
    }

    fn issue_asset_uda(
        &self,
        online: Online,
        ticker: String,
        name: String,
        details: Option<String>,
        precision: u8,
        media_file_path: Option<String>,
        attachments_file_paths: Vec<String>,
    ) -> Result<AssetUDA, RgbLibError> {
        self._get_wallet().issue_asset_uda(
            online,
            ticker,
            name,
            details,
            precision,
            media_file_path,
            attachments_file_paths,
        )
    }

    fn issue_asset_cfa(
        &self,
        online: Online,
        name: String,
        details: Option<String>,
        precision: u8,
        amounts: Vec<u64>,
        file_path: Option<String>,
    ) -> Result<AssetCFA, RgbLibError> {
        self._get_wallet()
            .issue_asset_cfa(online, name, details, precision, amounts, file_path)
    }

    fn issue_asset_ifa(
        &self,
        online: Online,
        ticker: String,
        name: String,
        precision: u8,
        amounts: Vec<u64>,
        inflation_amounts: Vec<u64>,
        reject_list_url: Option<String>,
    ) -> Result<AssetIFA, RgbLibError> {
        self._get_wallet()
            .issue_asset_ifa(
                online,
                ticker,
                name,
                precision,
                amounts,
                inflation_amounts,
                reject_list_url,
            )
            .map(|a| a.into())
    }

    fn list_assets(&self, filter_asset_schemas: Vec<AssetSchema>) -> Result<Assets, RgbLibError> {
        self._get_wallet()
            .list_assets(filter_asset_schemas)
            .map(|a| a.into())
    }

    fn list_transactions(
        &self,
        online: Option<Online>,
        skip_sync: bool,
    ) -> Result<Vec<Transaction>, RgbLibError> {
        self._get_wallet().list_transactions(online, skip_sync)
    }

    fn list_transfers(
        &self,
        asset_filter: AssetFilter,
        scope: TransferScope,
    ) -> Result<Vec<Transfer>, RgbLibError> {
        Ok(self
            ._get_wallet()
            .list_transfers(asset_filter.into(), scope.into())?
            .into_iter()
            .map(|t| t.into())
            .collect())
    }

    fn list_unspents(
        &self,
        online: Option<Online>,
        settled_only: bool,
        skip_sync: bool,
    ) -> Result<Vec<Unspent>, RgbLibError> {
        Ok(self
            ._get_wallet()
            .list_unspents(online, settled_only, skip_sync)?
            .into_iter()
            .map(|u| u.into())
            .collect())
    }

    fn refresh(
        &self,
        online: Online,
        asset_id: Option<String>,
        filter: Vec<RefreshFilter>,
        skip_sync: bool,
    ) -> Result<HashMap<i32, RefreshedTransfer>, RgbLibError> {
        self._get_wallet()
            .refresh(online, asset_id, filter, skip_sync)
    }

    fn send_init(
        &self,
        online: Online,
        recipient_map: HashMap<String, Vec<Recipient>>,
        donation: bool,
        fee_rate: u64,
        min_confirmations: u8,
        expiration_timestamp: u64,
        sender_transport_endpoint: String,
    ) -> Result<InitOperationResult, RgbLibError> {
        self._get_wallet().send_init(
            online,
            _convert_recipient_map(recipient_map),
            donation,
            fee_rate,
            min_confirmations,
            expiration_timestamp,
            sender_transport_endpoint,
        )
    }

    fn send_btc_init(
        &self,
        online: Online,
        address: String,
        amount: u64,
        fee_rate: u64,
        skip_sync: bool,
    ) -> Result<InitOperationResult, RgbLibError> {
        self._get_wallet()
            .send_btc_init(online, address, amount, fee_rate, skip_sync)
    }

    fn sync(&self, online: Online, options: SyncOptions) -> Result<(), RgbLibError> {
        let mut wallet = self.wallet_mutex.lock().expect("wallet");
        wallet.sync(online, options.into())
    }

    fn get_address(&self, online: Online) -> Result<String, RgbLibError> {
        let mut wallet = self.wallet_mutex.lock().expect("wallet");
        wallet.get_address(online)
    }

    fn sync_with_hub(&self, online: Online) -> Result<Option<OperationInfo>, RgbLibError> {
        let mut wallet = self.wallet_mutex.lock().expect("wallet");
        Ok(wallet.sync_with_hub(online)?.map(|op_info| op_info.into()))
    }

    fn respond_to_operation(
        &self,
        online: Online,
        operation_idx: i32,
        respond_to_operation: RespondToOperation,
    ) -> Result<OperationInfo, RgbLibError> {
        let mut wallet = self.wallet_mutex.lock().expect("wallet");
        Ok(wallet
            .respond_to_operation(online, operation_idx, respond_to_operation.into())?
            .into())
    }

    fn get_received_mint(&self, recipient_id: String) -> Result<Vec<ReceivedMint>, RgbLibError> {
        self._get_wallet().get_received_mint(recipient_id)
    }

    fn inspect_psbt(&self, psbt: String) -> Result<PsbtInspection, RgbLibError> {
        self._get_wallet().inspect_psbt(psbt)
    }

    fn inspect_fascia(
        &self,
        psbt: String,
        fascia_path: String,
        entropy: Option<u64>,
        max_fascia_size: u64,
        max_bundles: u32,
    ) -> Result<RgbInspection, RgbLibError> {
        Ok(self
            ._get_wallet()
            .inspect_fascia(psbt, fascia_path, entropy, max_fascia_size, max_bundles)?
            .into())
    }
}

uniffi::deps::static_assertions::assert_impl_all!(MultisigWallet: Sync, Send);
