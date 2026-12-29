#![allow(clippy::too_many_arguments)]
#![deny(missing_docs)]

//! A library to manage wallets for RGB assets.
//!
//! ## Wallet
//! The main components of the library are the
#![cfg_attr(
    feature = "wallet",
    doc = "[`wallet::Wallet`] and [`wallet::MultisigWallet`]."
)]
#![cfg_attr(
    not(feature = "wallet"),
    doc = "`wallet::Wallet` and `wallet::MultisigWallet`."
)]
//!
//! They allow to create and operate RGB wallets that can issue and operate on NIA, CFA, IFA, BFA
//! and UDA assets. The library also manages UTXOs and asset allocations.
//!
//! ## Backend
//! The library uses BDK for walleting operations and several components from the RGB ecosystem for
//! RGB asset operations.
//!
//! ## Database
//! A SQLite database is used to persist data to disk, including the BDK wallet data.
//!
//! Database support is designed in order to support multiple database backends. At the moment only
//! SQLite is supported but adding more should be relatively easy.
//!
//! ## External services
//! The library uses an external indexer to get information about the Bitcoin network.
//! At the moment Bitcoin Core, Electrum, Esplora and Waterfalls are supported.
//!
//! RGB asset operations may require the exchange of off-chain data in the form of consignment or
//! media files with a counterparty. To do so the library is able to interact with a proxy server to
//! support these data exchanges between the parties.
//!
//! The library also supports the use of a multisig hub to support multisig wallets and the use
//! of a reject list service.
//!
//! ## Features
//! The wallet functionality requires the `wallet` feature (enabled by default and by all the
//! indexer features: `bitcoind`, `electrum`, `esplora` and `waterfalls`). Without it the library
//! only provides the APIs that don't need a wallet, like [`no_wallet::inspect_consignment`],
//! [`no_wallet::inspect_fascia`] (which checks what the PSBT of an operation commits to) and
//! [`no_wallet::validate_consignment_with_resolver`] (consignment validation with resolvers
//! provided by the caller, for witnesses, mints and reject lists), depending on few crates other
//! than the RGB ones and on no network client. Validating with an indexer, like
//! `no_wallet::validate_consignment`, requires an indexer validation feature
//! (`bitcoind_validation`, `electrum_validation`, `esplora_validation` or `waterfalls_validation`,
//! enabled by the corresponding indexer feature), which adds the indexer client and an HTTP client
//! (to confirm mints and read reject lists), without enabling the `wallet` feature.
//!
//! The [`no_wallet`] module also provides the objects and helpers that don't need a wallet at all,
//! which the wallet APIs also use and re-export: [`no_wallet::Outpoint`], the recipient ID ones
//! ([`no_wallet::RecipientInfo`], [`no_wallet::script_buf_from_recipient_id`] and
//! [`no_wallet::recipient_id_from_script_buf`]) and the parsing ones for invoices
//! ([`no_wallet::Invoice`]) and transport endpoints ([`no_wallet::TransportEndpoint`]).
//!
//! ## Errors
//! Errors are handled with the crate `thiserror`.
//!
//! ## FFI
//! Library functionality is exposed for other languages via FFI bindings.
//!
//! ## Examples
//! ### Create an RGB singlesig wallet
//! ```
//! # #[cfg(feature = "wallet")]
//! use rgb_lib::keys::{WitnessVersion, generate_keys};
//! # #[cfg(feature = "wallet")]
//! use rgb_lib::wallet::{DatabaseType, SinglesigKeys, Wallet, WalletData};
//! # #[cfg(feature = "wallet")]
//! use rgb_lib::{AssetSchema, BitcoinNetwork};
//!
//! # #[cfg(not(feature = "wallet"))]
//! # fn main() {}
//! # #[cfg(feature = "wallet")]
//! fn main() -> Result<(), rgb_lib::Error> {
//!     let data_dir = tempfile::tempdir()?;
//!     let keys = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot);
//!     let single_sig_keys = SinglesigKeys::from_keys(&keys, None);
//!     let wallet_data = WalletData {
//!         data_dir: data_dir.path().to_str().unwrap().to_string(),
//!         bitcoin_network: BitcoinNetwork::Regtest,
//!         database_type: DatabaseType::Sqlite,
//!         max_allocations_per_utxo: 5,
//!         supported_schemas: vec![AssetSchema::Nia],
//!         allow_reckless_schemas: false,
//!         address_reuse_vanilla: false,
//!         address_reuse_colored_auto: false,
//!     };
//!     let wallet = Wallet::new(wallet_data, single_sig_keys)?;
//!
//!     Ok(())
//! }
//! ```
//!
//! ### Load an existing RGB singlesig wallet
#![cfg_attr(feature = "wallet", doc = "[`wallet::Wallet::new`]")]
#![cfg_attr(not(feature = "wallet"), doc = "`wallet::Wallet::new`")]
//! records the wallet settings in the wallet directory, so an existing
//! wallet can be re-opened with just its location, its master fingerprint and its mnemonic.
//! Passing no mnemonic loads the wallet in watch-only mode.
//! ```
//! # #[cfg(feature = "wallet")]
//! use rgb_lib::keys::{WitnessVersion, generate_keys};
//! # #[cfg(feature = "wallet")]
//! use rgb_lib::wallet::{DatabaseType, SinglesigKeys, Wallet, WalletData};
//! # #[cfg(feature = "wallet")]
//! use rgb_lib::{AssetSchema, BitcoinNetwork};
//!
//! # #[cfg(not(feature = "wallet"))]
//! # fn main() {}
//! # #[cfg(feature = "wallet")]
//! fn main() -> Result<(), rgb_lib::Error> {
//!     let data_dir = tempfile::tempdir()?;
//!     let data_dir = data_dir.path().to_str().unwrap();
//!     let keys = generate_keys(BitcoinNetwork::Regtest, WitnessVersion::Taproot);
//!     let wallet_data = WalletData {
//!         data_dir: data_dir.to_string(),
//!         bitcoin_network: BitcoinNetwork::Regtest,
//!         database_type: DatabaseType::Sqlite,
//!         max_allocations_per_utxo: 5,
//!         supported_schemas: vec![AssetSchema::Nia],
//!         allow_reckless_schemas: false,
//!         address_reuse_vanilla: false,
//!         address_reuse_colored_auto: false,
//!     };
//!     let wallet = Wallet::new(wallet_data, SinglesigKeys::from_keys(&keys, None))?;
//!     drop(wallet);
//!
//!     let wallet = Wallet::load(
//!         data_dir,
//!         &keys.master_fingerprint,
//!         Some(keys.mnemonic.clone()),
//!     )?;
//!
//!     Ok(())
//! }
//! ```

// the `_online` feature is implied by each indexer feature and stands for "this build can reach
// the network": enabling it on its own leaves no indexer to talk to
#[cfg(all(
    feature = "_online",
    not(any(
        feature = "bitcoind",
        feature = "electrum",
        feature = "esplora",
        feature = "waterfalls"
    ))
))]
compile_error!(
    "the `_online` feature cannot be enabled on its own: enable one of `bitcoind`, `electrum`, \
     `esplora` or `waterfalls` instead"
);
// the `_validation` feature is implied by each indexer validation feature and stands for "this
// build can validate consignments reaching the network": enabling it on its own leaves no indexer
// to talk to
#[cfg(all(
    feature = "_validation",
    not(any(
        feature = "bitcoind_validation",
        feature = "electrum_validation",
        feature = "esplora_validation",
        feature = "waterfalls_validation"
    ))
))]
compile_error!(
    "the `_validation` feature cannot be enabled on its own: enable one of \
     `bitcoind_validation`, `electrum_validation`, `esplora_validation` or \
     `waterfalls_validation` instead"
);

// defined here, rather than with the wallet test helpers, to be available to the tests of every
// feature set
/// Panic if the given expression doesn't match the provided pattern, logging the unexpected result
#[cfg(test)]
#[macro_export]
macro_rules! assert_matches {
    ($expression:expr, $pattern:pat $(if $guard:expr)? $(,)?) => {{
        #[allow(unreachable_patterns)]
        match $expression {
            $pattern $(if $guard)? => {},
            _ => {
                panic!("received unexpected result: {}", format!("{:?}", $expression));
            }
        }
    }};
}

#[cfg(feature = "_validation")]
pub(crate) mod api;
#[cfg(feature = "wallet")]
pub(crate) mod database;
// without the wallet only the database enums are needed, as some are shared with inspection
#[cfg(not(feature = "wallet"))]
pub(crate) mod database {
    use super::*;

    pub(crate) mod enums;
}
#[cfg(feature = "wallet")]
pub(crate) mod encryption;
pub(crate) mod error;
#[cfg(feature = "wallet")]
pub mod keys;
pub mod no_wallet;
#[cfg(any(feature = "wallet", feature = "_validation"))]
pub(crate) mod utils;
#[cfg(feature = "wallet")]
pub mod wallet;

#[cfg(feature = "wallet")]
pub use bdk_wallet;
#[cfg(feature = "wallet")]
pub use bdk_wallet::bitcoin;
#[cfg(not(feature = "wallet"))]
pub use rgbstd::bitcoin;
pub use rgbstd::{
    AssignmentType, ChainNet, ContractId, Genesis, GraphSeal, OpId, Txid as RgbTxid,
    containers::{
        BuilderSeal, ConsignmentExt, Fascia, FileContent, LoadError, SpvProof,
        Transfer as RgbTransfer, WitnessBundle,
    },
    indexers::ResolveSpvProof,
    persistence::{RetrievedSpvProofs, UpdateRes},
    schema::SchemaId,
    txout::CloseMethod,
    validation::{ResolveWitness, WitnessResolverError, WitnessStatus},
    vm::{WitnessOrd, WitnessPos},
};
pub use rgbstd::{
    Opout,
    containers::{ClaimResolverError, LockId, ResolveClaim},
    stl::{BridgeLocation, EvmAddress, EvmContract},
    validation::Claim,
};

pub use crate::{
    database::enums::{
        AssetSchema, Assignment, Encryption, TransportType, TypeOfAssignment, TypeOfTransition,
    },
    error::Error,
    no_wallet::BitcoinNetwork,
};
#[cfg(feature = "wallet")]
pub use crate::{
    database::enums::{ReceiveAmountPolicy, TransferStatus, WalletTransactionType},
    wallet::utils::block_on,
};

#[cfg(feature = "_validation")]
use std::cell::Cell;
use std::cell::RefCell;
// `cmp::Ordering` is qualified, as the crate also imports `sync::atomic::Ordering`
#[cfg(any(feature = "esplora", feature = "waterfalls"))]
use std::cmp;
#[cfg(all(test, unix, feature = "wallet"))]
use std::os::unix::fs::{PermissionsExt, symlink};
#[cfg(any(feature = "wallet", feature = "_validation"))]
use std::path::PathBuf;
#[cfg(all(test, feature = "wallet"))]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(feature = "_online")]
use std::{
    cmp::{max, min},
    collections::hash_map::Entry,
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt, fs,
    io::{self, Read, Seek},
    num::NonZeroU32,
    path::Path,
    str::FromStr,
};
#[cfg(feature = "wallet")]
use std::{
    hash::Hash,
    io::Write,
    panic,
    rc::Rc,
    sync::{Arc, LazyLock, Mutex},
};
// also needed without the wallet, to fill in the SPV proofs a consignment is missing
#[cfg(any(feature = "wallet", feature = "_validation"))]
use std::{collections::BTreeSet, time::Duration};

#[cfg(any(feature = "wallet", feature = "waterfalls_validation"))]
use amplify::confinement::Confined;
use amplify::confinement::MediumOrdMap;
#[cfg(test)]
use amplify::confinement::NonEmptyVec;
use amplify::{ByteArray, Wrapper, s};
#[cfg(feature = "wallet")]
use amplify::{Bytes32, bmap};
#[cfg(feature = "_online")]
use base64::{Engine as _, engine::general_purpose};
#[cfg(feature = "bitcoind")]
use bdk_bitcoind_rpc::{Emitter as BitcoindEmitter, bip158::FilterIter as BitcoindFilterIter};
#[cfg(feature = "electrum")]
use bdk_electrum::BdkElectrumClient;
#[cfg(feature = "esplora")]
use bdk_esplora::EsploraExt;
#[cfg(feature = "_online")]
use bdk_wallet::Update;
#[cfg(all(test, feature = "wallet"))]
use bdk_wallet::bitcoin::{TxIn, absolute::LockTime, transaction::Version};
#[cfg(any(feature = "electrum", feature = "esplora", feature = "waterfalls"))]
use bdk_wallet::chain::spk_client::{FullScanRequest, FullScanResponse, SyncRequest, SyncResponse};
#[cfg(feature = "bitcoind")]
use bdk_wallet::chain::{Indexer as _, keychain_txout::KeychainTxOutIndex};
#[cfg(feature = "bdk_file_store_migration")]
use bdk_wallet::file_store::Store;
#[cfg(feature = "wallet")]
use bdk_wallet::{
    ChangeSet, KeychainKind, LocalOutput, SignOptions, Wallet as BdkWallet,
    bitcoin::{
        Address as BdkAddress, Amount as BdkAmount, BlockHash, Network as BdkNetwork, NetworkKind,
        OutPoint as BdkOutPoint, TxOut,
        bip32::{ChildNumber, DerivationPath, Fingerprint, KeySource, Xpriv, Xpub},
        consensus::{Decodable, Encodable},
        hashes::{Hash as Sha256Hash, HashEngine, sha256},
        psbt::{ExtractTxError, Psbt, PsbtParseError},
        secp256k1::Secp256k1,
    },
    chain::{
        BlockId, CanonicalizationParams, ChainPosition, ConfirmationBlockTime, DescriptorId, Merge,
    },
    descriptor::{IntoWalletDescriptor, Segwitv0},
    keys::{
        DerivableKey, DescriptorKey,
        DescriptorKey::{Public, Secret},
        ExtendedKey, GeneratableKey,
        bip39::{Language, Mnemonic, WordCount},
    },
    miniscript::{Descriptor, DescriptorPublicKey},
    signer::SignersContainer,
};
#[cfg(feature = "_online")]
use bdk_wallet::{
    bitcoin::blockdata::fee_rate::FeeRate, chain::DescriptorExt, coin_selection::InsufficientFunds,
};
#[cfg(feature = "waterfalls_validation")]
use bdk_waterfalls::{
    BdkWaterfallsClient, Error as WaterfallsError, waterfalls_client::Builder as WaterfallsBuilder,
};
#[cfg(feature = "wallet")]
use chacha20poly1305::{Key, KeyInit, XChaCha20Poly1305, XNonce, aead::Aead};
#[cfg(feature = "wallet")]
use ed25519_dalek::SigningKey;
#[cfg(feature = "_online")]
use ed25519_dalek::{Signature, Signer, Verifier, VerifyingKey};
#[cfg(feature = "wallet")]
use file_format::FileFormat;
#[cfg(feature = "_online")]
use hkdf::Hkdf;
#[cfg(feature = "_online")]
use hmac::{Mac, SimpleHmac};
#[cfg(feature = "wallet")]
use psrgbt::{PSBT_MPC_PREFIX, PSBT_OPRET_PREFIX, PSBT_RGB_PREFIX, PSBT_TAPRET_PREFIX};
#[cfg(feature = "wallet")]
use psrgbt::{RgbOutExt, RgbPsbtExt};
#[cfg(feature = "wallet")]
use rand::{RngExt, TryRng, distr::Alphanumeric, rngs::SysRng};
#[cfg(feature = "_online")]
use reqwest::blocking::multipart;
#[cfg(feature = "_validation")]
use reqwest::{
    StatusCode,
    blocking::{Client as RestClient, Response},
    header::CONTENT_TYPE,
};
#[cfg(feature = "wallet")]
use rgb_lib_migration::{
    ArrayType, ColumnType, ConsignmentExtensionMigration, MigrationName, Migrator, MigratorTrait,
    Nullable, Value, ValueTypeErr,
};
#[cfg(feature = "wallet")]
use rgbinvoice::RgbInvoiceBuilder;
use rgbinvoice::{AddressPayload, Beneficiary, RgbInvoice, RgbTransport, XChainNet};
#[cfg(feature = "wallet")]
use rgbstd::SecretSeal;
#[cfg(all(feature = "waterfalls_validation", not(feature = "wallet")))]
use rgbstd::bitcoin::hashes::Hash as _;
#[cfg(not(feature = "wallet"))]
use rgbstd::bitcoin::psbt::{Psbt, PsbtParseError};
#[cfg(feature = "waterfalls_validation")]
use rgbstd::bitcoin::{TxMerkleNode, constants::ChainHash};
#[cfg(feature = "rgb_fs_store_migration")]
use rgbstd::containers::legacy::ConsignmentV0;
#[cfg(feature = "rgb_fs_store_migration")]
use rgbstd::contract::{KnownState, OpWitness, OutputAssignment};
#[cfg(any(
    feature = "bitcoind_validation",
    feature = "electrum_validation",
    feature = "esplora_validation"
))]
use rgbstd::indexers::AnyResolver;
#[cfg(feature = "_validation")]
use rgbstd::indexers::Indexer as RgbIndexer;
#[cfg(feature = "bitcoind")]
use rgbstd::indexers::bitcoind_blocking::bitcoincore_rpc::jsonrpc::Error as BitcoindJsonRpcError;
#[cfg(feature = "bitcoind_validation")]
use rgbstd::indexers::bitcoind_blocking::bitcoincore_rpc::{
    Auth as BitcoindRpcAuth, Client as BitcoindRpcClient, Error as BitcoindRpcError, RpcApi,
    json::IndexStatus as BitcoindIndexStatus,
};
#[cfg(feature = "electrum")]
use rgbstd::indexers::electrum_blocking::electrum_client::Param;
#[cfg(feature = "electrum_validation")]
use rgbstd::indexers::electrum_blocking::electrum_client::{
    Client as ElectrumClient, Config as ElectrumConfig, ConfigBuilder, ElectrumApi,
    Error as ElectrumError,
};
#[cfg(feature = "esplora_validation")]
use rgbstd::indexers::esplora_blocking::esplora_client::{
    BlockingClient as EsploraClient, Builder as EsploraBuilder, Error as EsploraError,
};
#[cfg(feature = "rgb_fs_store_migration")]
use rgbstd::persistence::LegacyFsStore;
#[cfg(feature = "wallet")]
use rgbstd::{
    Allocation, BundleId, ExposedState as _, Identity, OutputSeal, OwnedFraction, RevealedData,
    RevealedState, TokenIndex, Vout,
    containers::{Contract, SealWitness},
    contract::{
        AllocatedState, ContractBuilder, ContractData, FilteredContractState, LinkError,
        LinkableSchemaWrapper, SchemaWrapper, TransitionBuilder,
    },
    info::SchemaInfo,
    persistence::{
        AllocKind, AllocSeal, AllocationFilter, AllocationRow, AllocationWrite,
        ContractAssignments, ContractStateSnapshot, GlobalStateRow, GlobalStateWrite, Lib, LibId,
        RgbStore, Stock, StockError, TxBegin, TxMode, Visibility, decode, encode,
    },
    rgbcore::commit_verify::Conceal,
    stl::{
        EmbeddedMedia as RgbEmbeddedMedia, MediaType, ProofOfReserves as RgbProofOfReserves,
        RicardianContract, Ticker,
    },
    txout::ExplicitSeal,
    validation::{SchemaDefinition, WitnessOrdProvider},
    vm::ContractStateEvolve as _,
};
use rgbstd::{
    Amount, Assignments, ExposedSeal, GlobalStateType, KnownTransition, Layer1, Operation as _,
    Opout as RgbOpout, Precision, Schema, Transition, TransitionBundle, TransitionType,
    TypedAssigns,
    bitcoin::{
        OutPoint, ScriptBuf, Transaction as BdkTransaction, Txid, block::Header as BlockHeader,
    },
    containers::{
        CheckedClaimResolver, Consignment, PendingConsignment, UniversalFile, ValidConsignment,
        ValidContract, ValidTransfer,
    },
    contract::IssuerWrapper,
    daggy::NodeIndex,
    invoice::{InvoiceState, Pay2Vout},
    rgbcore::{
        commit_verify::{
            CommitId, TryCommitVerify,
            mpc::{Commitment, MerkleTree, Message, MultiSource, ProtocolId},
        },
        dbc::Proof as _,
    },
    stl::{
        AssetSpec, Attachment, BlockNumber, BurnReason, ContractTerms, Details, Name,
        RejectListLocation, RejectListUrl, TokenData, UnicodeTicker,
    },
    txout::{BlindSeal, SealTxid, TxPtr, TxoSeal},
    validation::{
        DbcProof, OpsDag, SchemaRules, StructurallyValid, ValidationConfig, ValidationError,
        Warning,
    },
    vm::OrdOpRef,
};
#[cfg(test)]
use rgbstd::{Assign, VoidState, assignments::AssignVec};
#[cfg(feature = "_online")]
use rgbstd::{contract::FilterIncludeAll, validation::Validity};
#[cfg(feature = "wallet")]
use schemata::{BfaWrapper, CfaWrapper, IfaWrapper, NiaWrapper, UdaWrapper};
use schemata::{
    BridgedFungibleAsset, CollectibleFungibleAsset, InflatableFungibleAsset, NonInflatableAsset,
    UniqueDigitalAsset,
};
use schemata::{
    GS_BRIDGE_LOCATION, GS_BURN_REASON, GS_BURNED_ASSET, GS_BURNED_INFLATION, GS_DETAILS,
    GS_ISSUED_SUPPLY, GS_LINKED_FROM_CONTRACT, GS_LINKED_TO_CONTRACT, GS_MAX_SUPPLY, GS_NAME,
    GS_NOMINAL, GS_PRECISION, GS_REJECT_LIST, GS_REJECT_LIST_URL, GS_TERMS, GS_TICKER, GS_TOKENS,
    MS_ALLOWED_INFLATION, MS_BEFORE_BLOCK, OS_ASSET, OS_INFLATION, OS_LINK, OS_MINT, TS_BURN,
    TS_INFLATION, TS_LINK, TS_MINT, TS_PROPAGATE, TS_TRANSFER, TS_TRANSFER_INFLATION,
    TS_TRANSFER_LINK,
};
#[cfg(feature = "wallet")]
use scrypt::{Params, phc::Salt, scrypt};
#[cfg(all(test, feature = "wallet"))]
use sea_orm::IntoActiveValue;
#[cfg(feature = "wallet")]
use sea_orm::{
    ActiveValue, ColumnTrait, ConnectOptions, Database, DatabaseConnection, DatabaseTransaction,
    DbErr, DeriveActiveEnum, EntityTrait, EnumIter, Iterable, JoinType, JsonValue, QueryFilter,
    QueryOrder, QueryResult, QuerySelect, TransactionTrait, TryGetError, TryGetable, TryIntoModel,
    sea_query::{Alias, Condition, Expr, ExprTrait, Func, OnConflict, SimpleExpr},
};
#[cfg(feature = "_online")]
use sea_orm::{PaginatorTrait, RelationTrait, Select};
#[cfg(feature = "wallet")]
use serde::Deserializer;
#[cfg(feature = "wallet")]
use serde::de::{self, Unexpected, Visitor};
use serde::{Deserialize, Serialize};
#[cfg(feature = "_online")]
use sha2::Sha512;
#[cfg(feature = "wallet")]
use sha2::{Digest, Sha256};
#[cfg(feature = "wallet")]
use slog::{Drain, Logger, debug, error, info, o, warn};
#[cfg(feature = "wallet")]
use slog_async::AsyncGuard;
#[cfg(feature = "wallet")]
use slog_term::{FullFormat, PlainDecorator};
#[cfg(all(test, feature = "wallet"))]
use strict_encoding::StrictDumb;
#[cfg(any(feature = "_online", feature = "rgb_fs_store_migration"))]
use strict_encoding::StrictSerialize;
use strict_encoding::{
    DeserializeError, StreamReader, StrictDecode, StrictDeserialize, StrictReader,
};
#[cfg(feature = "wallet")]
use strict_encoding::{FieldName, StrictEncode};
#[cfg(feature = "wallet")]
use strict_types::{TypeLib, TypeLibId};
#[cfg(feature = "wallet")]
use tempfile::{NamedTempFile, TempDir};
#[cfg(feature = "wallet")]
use time::OffsetDateTime;
#[cfg(feature = "_online")]
use url::Url;
#[cfg(feature = "wallet")]
use walkdir::WalkDir;
#[cfg(feature = "_online")]
use x25519_dalek::{PublicKey as X25519Public, StaticSecret as X25519Secret};
#[cfg(feature = "wallet")]
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

#[cfg(feature = "_online")]
use crate::api::evm::MintLockStatus;
#[cfg(feature = "_validation")]
use crate::api::{
    evm::{EvmClient, MintClaimResolver},
    reject_list::RejectListClient,
};
#[cfg(feature = "_validation")]
use crate::error::IndexerError;
#[cfg(any(feature = "_online", feature = "rgb_fs_store_migration"))]
use crate::no_wallet::FASCIA_MAX_LEN;
#[cfg(feature = "bitcoind")]
use crate::no_wallet::validation::checked_bitcoind_indexes;
#[cfg(feature = "electrum")]
use crate::no_wallet::validation::electrum_config;
#[cfg(feature = "esplora")]
use crate::no_wallet::validation::esplora_config;
#[cfg(feature = "waterfalls")]
use crate::no_wallet::validation::waterfalls_client;
#[cfg(feature = "_online")]
use crate::no_wallet::validation::{
    ChainResolver, OffchainResolver, PendingClaims, RejectList, RejectListSource,
    RemoteRejectListResolver, check_reject_list, genesis_reject_list_source_validated,
    get_resolver, pending_claims, rejected_opouts, resolve_claims, resolve_witnesses,
    unreachable_indexer_details, validate_deterministic, validate_with_claims,
};
#[cfg(feature = "wallet")]
use crate::no_wallet::validation::{ClaimResolution, validate_consignment_internal};
#[cfg(feature = "_validation")]
use crate::no_wallet::{EvmRejectList, EvmRejectListEntry};
#[cfg(feature = "wallet")]
use crate::no_wallet::{
    Outpoint, RgbBridgeLocationInfo, RgbRejectListInfo, beneficiary_from_script_buf, bundle_info,
    check_bundle_scripts, check_bundle_structure, fascia_from_file, fascia_inspection, read_fascia,
};
#[cfg(any(feature = "wallet", feature = "_validation"))]
use crate::utils::atomic_write_with;
#[cfg(feature = "wallet")]
use crate::utils::{atomic_tmp_path, atomic_write, create_dir_synced, sync_dir};
#[cfg(all(test, feature = "wallet"))]
use crate::wallet::test::RestorePermissions;
#[cfg(feature = "_online")]
#[cfg(test)]
use crate::wallet::test::{
    accept_multiple_allocations, count_received_consignment_validation, mock_broadcast_fail,
    mock_chain_tx, mock_clock_skew_margin, mock_confirmation_margin, mock_get_consignment_fail,
    mock_hub_accept_pending, mock_input_unspents, mock_local_version, mock_max_transport_endpoints,
    mock_max_utxo_asset_allocations, mock_min_retention_grace, mock_mint_kept_amount,
    mock_retention_grace, mock_send_end_crash, mock_spam_hidden_spends,
    mock_spam_recipient_assignments, mock_transfer_delete_fail, skip_build_dag,
    skip_check_fee_rate, spv_only,
};
#[cfg(feature = "electrum")]
use crate::wallet::utils::INDEXER_BATCH_SIZE;
#[cfg(any(feature = "esplora", feature = "waterfalls"))]
use crate::wallet::utils::INDEXER_PARALLEL_REQUESTS;
#[cfg(any(feature = "electrum", feature = "esplora", feature = "waterfalls"))]
use crate::wallet::utils::INDEXER_STOP_GAP;
#[cfg(feature = "wallet")]
use crate::wallet::utils::{check_psbt_parsable, strip_rgb_data};
#[cfg(feature = "_online")]
use crate::wallet::utils::{fascia_to_bytes, write_fascia};
#[cfg(feature = "_online")]
use crate::{
    api::{
        multisig_hub::{
            FileMetadata, FileSource, FileType, InfoResponse, MultisigHubClient,
            OPERATION_TYPES_REQUIRING_SEED, OperationResponse, OperationStatus, OperationType,
            UserRoleResponse,
        },
        proxy::{
            AckTransferData, GetAckResponse, GetConsignmentResponse, InvoiceStatus, JsonRpcError,
            JsonRpcResponse, PostAckResponse, PostConsignmentData, ProxyClient, ProxyTransferState,
            ServerInfoResponse, delete_transfer_message, get_ack_message, list_transfers_message,
            map_proxy_error, post_consignment_message, post_media_message, pow_difficulty_required,
            prepare_ack_auth_message, prepare_invoice_auth_message, transfer_retrieved_message,
        },
    },
    database::entities::{
        pending_witness_script::Model as DbPendingWitnessScript,
        reserved_txo::ActiveModel as DbReservedTxoActMod,
        wallet_transaction::ActiveModel as DbWalletTransactionActMod,
    },
    encryption::{
        decode_hash_hex, decrypt_blob, decrypt_stream, derive_shared, ed25519_from_seed,
        encrypt_blob, encrypt_to_tempfile, invoice_id, is_transfer_id, sign_ed25519, solve_pow,
        transfer_id, verify_ed25519, verifying_key_from_bytes,
    },
    no_wallet::script_buf_from_recipient_id,
    wallet::utils::{
        check_proxy, detect_indexer, get_indexer_and_resolver, is_hex_sha256, proxy_max_media,
        proxy_retention_grace,
    },
    wallet::{AssignmentsCollection, multisig::RespondToOperation},
};
#[cfg(feature = "wallet")]
use crate::{
    database::rgb::migrate_rgb_fs_to_db,
    database::{
        DbData, DbTxn, RgbLibDatabase, TransportEndpointsByTransfer,
        entities::{
            asset::{ActiveModel as DbAssetActMod, Model as DbAsset},
            asset_transfer::{ActiveModel as DbAssetTransferActMod, Model as DbAssetTransfer},
            backup_info::{ActiveModel as DbBackupInfoActMod, Model as DbBackupInfo},
            batch_transfer::{ActiveModel as DbBatchTransferActMod, Model as DbBatchTransfer},
            coloring::{ActiveModel as DbColoringActMod, Model as DbColoring},
            invoice::{ActiveModel as DbInvoiceActMod, Model as DbInvoice},
            media::{ActiveModel as DbMediaActMod, Model as DbMedia},
            pending_witness_script::ActiveModel as DbPendingWitnessScriptActMod,
            reserved_txo::Model as DbReservedTxo,
            rgb_aluvm_lib::ActiveModel as DbAluvmLibActMod,
            rgb_assignment::{ActiveModel as DbAssignmentActMod, Model as DbAssignment},
            rgb_bundle::ActiveModel as DbBundleActMod,
            rgb_bundle_contract::ActiveModel as DbBundleContractActMod,
            rgb_bundle_witness::ActiveModel as DbBundleWitnessActMod,
            rgb_genesis::{ActiveModel as DbGenesisActMod, Model as DbGenesis},
            rgb_global_state::{ActiveModel as DbGlobalStateActMod, Model as DbGlobalState},
            rgb_invalid_op::ActiveModel as DbInvalidOpActMod,
            rgb_op_bundle::ActiveModel as DbOpBundleActMod,
            rgb_op_input::{ActiveModel as DbOpInputActMod, Model as DbOpInput},
            rgb_outpoint_opout::ActiveModel as DbOutpointOpoutActMod,
            rgb_schema::{ActiveModel as DbSchemaActMod, Model as DbSchema},
            rgb_schema_type_lib::ActiveModel as DbSchemaTypeLibActMod,
            rgb_secret_seal::ActiveModel as DbSecretSealActMod,
            rgb_secret_seal_opout::ActiveModel as DbSecretSealOpoutActMod,
            rgb_type_lib::ActiveModel as DbTypeLibActMod,
            rgb_witness::{ActiveModel as DbWitnessActMod, Model as DbWitness},
            rgb_witness_ord::{ActiveModel as DbWitnessOrdActMod, Model as DbWitnessOrd},
            token::{ActiveModel as DbTokenActMod, Model as DbToken},
            token_media::{ActiveModel as DbTokenMediaActMod, Model as DbTokenMedia},
            transfer::{ActiveModel as DbTransferActMod, Model as DbTransfer},
            transfer_transport_endpoint::{
                ActiveModel as DbTransferTransportEndpointActMod,
                Model as DbTransferTransportEndpoint,
            },
            transport_endpoint::{
                ActiveModel as DbTransportEndpointActMod, Model as DbTransportEndpoint,
            },
            txo::{ActiveModel as DbTxoActMod, Model as DbTxo},
            wallet_transaction::Model as DbWalletTransaction,
        },
        enums::{ColoringType, RecipientTypeFull, TransportEndpointKind},
        group_colorings_by_asset_transfer,
    },
    encryption::{gen_ed25519, sha256_digest},
    error::InternalError,
    keys::{Keys, WitnessVersion},
    wallet::utils::{
        ACCOUNT, DumbResolver, KEYCHAIN_BTC, KEYCHAIN_RGB, LOG_FILE, PURPOSE,
        RGB_RUNTIME_DELETING_DIR, RgbStock, adjust_canonicalization, from_str_or_number_mandatory,
        from_str_or_number_optional, get_account_xpubs, get_coin_type, get_descriptors,
        get_descriptors_from_xpubs, hash_bytes, hash_bytes_hex, hash_file, now, parse_address_str,
        setup_logger, str_to_xpub,
    },
    wallet::{AssetFilter, Balance, LocalRgbAllocation, LocalUnspent, NUM_KNOWN_SCHEMAS},
};
// the genesis header and the mock electrum server of the validation tests, shared with the wallet
// ones
#[cfg(all(test, feature = "electrum"))]
use crate::no_wallet::validation::tests::{
    GENESIS_HEADER_HEX, start_single_connection_electrum_mock,
};
#[cfg(all(test, feature = "wallet"))]
use crate::{
    keys::generate_keys,
    wallet::test::{
        mock_asset_terms, mock_chain_net, mock_contract_details, mock_ifa_link_right,
        mock_token_data,
    },
};
// for the mock electrum server of the validation tests
#[cfg(all(test, feature = "electrum_validation"))]
use std::{
    io::{BufRead, BufReader},
    net::TcpListener,
};
// the wallet imports it already
#[cfg(all(test, feature = "electrum_validation", not(feature = "wallet")))]
use std::io::Write;

pub(crate) const RGB_GLOBAL_BURNED_ASSET: &str = "burnedAsset";
pub(crate) const RGB_GLOBAL_BURNED_INFLATION: &str = "burnedInflation";
pub(crate) const RGB_GLOBAL_BURN_REASON: &str = "burnReason";
pub(crate) const RGB_GLOBAL_ISSUED_SUPPLY: &str = "issuedSupply";
#[cfg(feature = "wallet")]
pub(crate) const RGB_GLOBAL_LINKED_FROM_CONTRACT: &str = "linkedFromContract";
pub(crate) const RGB_GLOBAL_LINKED_TO_CONTRACT: &str = "linkedToContract";
pub(crate) const RGB_STATE_ASSET_OWNER: &str = "assetOwner";
pub(crate) const RGB_STATE_INFLATION_ALLOWANCE: &str = "inflationAllowance";
pub(crate) const RGB_STATE_LINK_RIGHT: &str = "linkRight";
pub(crate) const RGB_STATE_MINT_RIGHT: &str = "mintRight";
pub(crate) const RGB_METADATA_BEFORE_BLOCK: &str = "beforeBlock";
pub(crate) const RGB_METADATA_ALLOWED_INFLATION: &str = "allowedInflation";
